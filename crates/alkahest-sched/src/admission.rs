//! Memory-aware admission (ALK-SP-0004.R3): what memory is free, what a model needs, how many
//! layers go to the GPU, and which idle model to evict.
//!
//! The pure parts ([`placement`], [`usable`], [`pick_victim`]) are separate from the probe so
//! they can be tested without hardware; the scheduler combines them under its load gate.

use std::fmt;
use std::sync::Arc;

use alkahest_engine::{ApiDialect, EngineId};
use alkahest_gguf::ModelKind;
use parking_lot::Mutex;
use serde::Serialize;

use crate::backend::ResolvedModel;
use crate::memory::{
    DRAFT_CONTEXT_BYTES, EstimateConfig, GgmlWorkload, GpuLayers, KvCacheType, MemoryEstimate,
    MoeCache, estimate, estimate_ggml,
};
use crate::scheduler::{SchedulerOptions, context_length};

/// Free and total memory at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct MemorySnapshot {
    /// Installed RAM.
    pub total_ram: u64,
    /// RAM available to new allocations.
    pub free_ram: u64,
    /// VRAM across GPUs (one pool).
    pub total_vram: u64,
    /// Free VRAM across GPUs.
    pub free_vram: u64,
    /// Discrete GPUs (or 1 for Apple unified memory); sizes the automatic model limit.
    pub gpu_count: u32,
}

/// Source of [`MemorySnapshot`]s and per-process GPU memory.
pub trait MemoryProbe: Send + Sync + fmt::Debug {
    /// Current free and total memory. Called before every load, so it should be quick.
    fn snapshot(&self) -> MemorySnapshot;

    /// VRAM used by process `pid`, when the driver reports it.
    fn process_vram(&self, _pid: u32) -> Option<u64> {
        None
    }
}

/// The real machine through `alkahest-sysinfo` (RAM from the OS, VRAM from NVML or sysfs).
///
/// Apple unified memory is reported as VRAM equal to the free RAM, so a model placed on the
/// GPU is limited by the same pool. It keeps an [`alkahest_sysinfo::MemoryMonitor`] (NVML
/// stays open between calls), so the snapshot taken before every load is a memory-only
/// refresh and not a full hardware detection, and [`MemoryProbe::process_vram`] reports what
/// the driver attributes to an engine process (NVML, or DRM `fdinfo` on AMD).
#[derive(Debug, Default, Clone)]
pub struct SystemMemoryProbe {
    monitor: Arc<alkahest_sysinfo::MemoryMonitor>,
}

impl SystemMemoryProbe {
    /// A probe over the real machine; opens NVML once.
    pub fn new() -> Self {
        Self::default()
    }
}

impl MemoryProbe for SystemMemoryProbe {
    fn snapshot(&self) -> MemorySnapshot {
        let m = self.monitor.snapshot();
        MemorySnapshot {
            total_ram: m.total_ram,
            free_ram: m.available_ram,
            total_vram: m.total_vram,
            free_vram: m.free_vram,
            gpu_count: m.gpu_count,
        }
    }

    fn process_vram(&self, pid: u32) -> Option<u64> {
        self.monitor.process_vram(pid)
    }
}

/// A probe that reports whatever it was last given; for tests and for embedding Alkahest
/// where memory is managed outside.
#[derive(Debug, Default)]
pub struct StaticMemoryProbe {
    snapshot: Mutex<MemorySnapshot>,
    process_vram: Mutex<Option<u64>>,
}

impl StaticMemoryProbe {
    /// A probe reporting `snapshot`.
    pub fn new(snapshot: MemorySnapshot) -> Self {
        Self {
            snapshot: Mutex::new(snapshot),
            process_vram: Mutex::new(None),
        }
    }

    /// Replaces the reported snapshot.
    pub fn set(&self, snapshot: MemorySnapshot) {
        *self.snapshot.lock() = snapshot;
    }

    /// Reports `bytes` of VRAM for every process.
    pub fn set_process_vram(&self, bytes: Option<u64>) {
        *self.process_vram.lock() = bytes;
    }
}

impl MemoryProbe for StaticMemoryProbe {
    fn snapshot(&self) -> MemorySnapshot {
        *self.snapshot.lock()
    }

    fn process_vram(&self, _pid: u32) -> Option<u64> {
        *self.process_vram.lock()
    }
}

/// Memory charged to a loaded model: the estimate, raised to what was measured after load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Accounted {
    /// The admission estimate.
    pub estimate: MemoryEstimate,
    /// Private resident memory sampled after load ([`alkahest_engine::ResourceUsage::private_bytes`]).
    pub measured_ram: Option<u64>,
    /// Process VRAM reported by the driver after load.
    pub measured_vram: Option<u64>,
}

impl Accounted {
    /// RAM charged: the larger of estimate and measurement.
    pub fn ram(&self) -> u64 {
        self.estimate.ram_bytes.max(self.measured_ram.unwrap_or(0))
    }

    /// VRAM charged: the larger of estimate and measurement.
    pub fn vram(&self) -> u64 {
        self.estimate
            .vram_bytes
            .max(self.measured_vram.unwrap_or(0))
    }
}

/// Memory a new model may use: what the OS reports free, but never more than the total minus
/// what loaded models are charged (engines map weights lazily, so free memory right after a
/// load overstates what is really available).
pub fn usable(snap: &MemorySnapshot, charged_ram: u64, charged_vram: u64) -> (u64, u64) {
    (
        snap.free_ram
            .min(snap.total_ram.saturating_sub(charged_ram)),
        snap.free_vram
            .min(snap.total_vram.saturating_sub(charged_vram)),
    )
}

/// The automatic model limit: 3 per GPU, 3 on CPU-only machines (Ollama's rule).
pub fn max_loaded(opts: &SchedulerOptions, snap: &MemorySnapshot) -> usize {
    if opts.max_loaded > 0 {
        opts.max_loaded as usize
    } else {
        3 * (snap.gpu_count.max(1) as usize)
    }
}

/// The GPU offload policy for a model from its `gpu_layers` setting and the accelerator.
pub fn gpu_policy(model: &ResolvedModel) -> GpuLayers {
    if !model.request.accelerator.is_gpu() {
        return GpuLayers::None;
    }
    match model.request.settings.gpu_layers {
        None => GpuLayers::Auto,
        Some(n) if n < 0 => GpuLayers::All,
        Some(0) => GpuLayers::None,
        Some(n) => GpuLayers::Count(n.unsigned_abs()),
    }
}

/// Estimates `model` under `opts` with `usable_vram` free for it.
///
/// GGUF models use the full estimator; LookAtMyQuant packs their manifest's resident size;
/// other models without a profile (safetensors) are charged their weights, on the GPU for vLLM
/// on a GPU machine and in RAM otherwise.
pub fn placement(
    model: &ResolvedModel,
    opts: &SchedulerOptions,
    usable_vram: u64,
) -> MemoryEstimate {
    let policy = gpu_policy(model);
    let s = &model.request.settings;
    let kv = |v: &Option<String>| {
        v.as_deref()
            .and_then(KvCacheType::parse)
            .unwrap_or_default()
    };
    if model.engine == EngineId::Strata
        && let Some(profile) = &model.profile
    {
        return strata_estimate(model, profile, opts, usable_vram);
    }
    match &model.profile {
        Some(profile) => {
            let cfg = EstimateConfig {
                context_length: context_length(model, opts),
                num_parallel: crate::scheduler::parallel_slots(model, opts),
                cache_type_k: kv(&s.kv_cache_type_k),
                cache_type_v: kv(&s.kv_cache_type_v),
                // Unset means llama.cpp's `-fa auto`, which turns flash attention on wherever
                // the backend supports it (CUDA, Metal, Vulkan and the CPU in current builds).
                flash_attention: s.flash_attention.unwrap_or(true),
                mmproj_bytes: model.projector_bytes,
                draft: has_drafter(model),
                moe_cache: s.moe_cache.as_deref().and_then(MoeCache::parse),
                gpu_layers: policy,
                free_vram_bytes: if policy == GpuLayers::None {
                    0
                } else {
                    usable_vram
                },
                vram_fraction: vram_fraction(model, opts, usable_vram),
                ..EstimateConfig::default()
            };
            estimate(profile, &cfg)
        }
        None => {
            // LookAtMyQuant packs: resident weights from manifest.json, streamed parts free.
            if model.dialect == ApiDialect::LamqOpenAi
                && let Some(p) = crate::lamq::LamqProfile::from_dir(&model.request.model_path)
            {
                return crate::lamq::estimate_lamq(
                    &p,
                    context_length(model, opts),
                    s.draft != Some(false),
                    policy != GpuLayers::None,
                );
            }
            // vLLM on a GPU: weights plus KV cache from the snapshot's config.json.
            if policy != GpuLayers::None
                && model.dialect == ApiDialect::VllmOpenAi
                && let Some(p) =
                    crate::safetensors::SafetensorsProfile::from_dir(&model.request.model_path)
            {
                return crate::safetensors::estimate_vllm(
                    &p,
                    context_length(model, opts),
                    crate::scheduler::parallel_slots(model, opts),
                );
            }
            // whisper.cpp and stable-diffusion.cpp: weights file plus a documented overhead.
            if let Some(w) = ggml_workload(model) {
                let on_gpu = policy != GpuLayers::None;
                return estimate_ggml(w, model.weights_bytes, on_gpu);
            }
            let mut bytes = model
                .weights_bytes
                .saturating_add(model.projector_bytes.unwrap_or(0));
            if model.engine == EngineId::PttsOpenAiServer {
                // Phonon runs on the CPU; the runtime, codec state and audio buffers add a
                // roughly fixed amount on top of the weights (276 MB peak RSS measured for
                // 99 MB of BF16 weights with ptts-openai-server v0.5.0).
                bytes = bytes.saturating_add(PTTS_OVERHEAD_BYTES);
            }
            let on_gpu = policy != GpuLayers::None && model.dialect == ApiDialect::VllmOpenAi;
            MemoryEstimate {
                weights_bytes: model.weights_bytes,
                kv_bytes: 0,
                compute_bytes: 0,
                mmproj_bytes: model.projector_bytes.unwrap_or(0),
                total_layers: 0,
                gpu_layers: 0,
                output_on_gpu: on_gpu,
                vram_bytes: if on_gpu { bytes } else { 0 },
                ram_bytes: if on_gpu { 0 } else { bytes },
                ..MemoryEstimate::default()
            }
        }
    }
}

/// The Strata engine's placement ([`crate::strata`]) as a [`MemoryEstimate`]: the expert cap
/// that fits `usable_vram * memory_fraction` (or the `moe_cache` setting in MiB, which then
/// is the explicit `--vram-experts-gb`), charged as trunk + experts + overhead in VRAM and the
/// host experts plus the host K/V cache in RAM. A forced DSpark drafter (`draft=on`) adds
/// [`crate::strata::DRAFT_VRAM_BYTES`] of VRAM, taken from the budget first; any drafter adds
/// its file size in RAM. `moe_cache_bytes` carries the expert bytes on the GPU, which the scheduler passes to
/// the engine.
fn strata_estimate(
    model: &ResolvedModel,
    profile: &crate::memory::ModelProfile,
    opts: &SchedulerOptions,
    usable_vram: u64,
) -> MemoryEstimate {
    let on_gpu = gpu_policy(model) != GpuLayers::None;
    let budget = (usable_vram as f64 * opts.memory_fraction.clamp(0.0, 1.0)) as u64;
    let cap_override = match model
        .request
        .settings
        .moe_cache
        .as_deref()
        .map(MoeCache::parse)
    {
        Some(Some(MoeCache::Bytes(b))) => Some(b),
        _ => None,
    };
    let context = context_length(model, opts);
    // A forced DSpark drafter (`draft=on`) takes its weights and state out of the budget
    // before the expert cap; with `draft` unset Strata loads it only when everything fits.
    let draft_vram = if on_gpu && has_drafter(model) && model.request.settings.draft == Some(true) {
        crate::strata::DRAFT_VRAM_BYTES
    } else {
        0
    };
    let mut p = crate::strata::placement(
        profile,
        budget.saturating_sub(draft_vram),
        context,
        cap_override,
        on_gpu,
    );
    p.vram_bytes = p.vram_bytes.saturating_add(draft_vram);
    p.ram_bytes = p.ram_bytes.saturating_add(if has_drafter(model) {
        model
            .request
            .draft_path
            .as_deref()
            .and_then(|f| std::fs::metadata(f).ok())
            .map_or(0, |m| m.len())
    } else {
        0
    });
    MemoryEstimate {
        weights_bytes: profile.weights_bytes(),
        kv_bytes: p.host_kv_bytes,
        compute_bytes: 0,
        mmproj_bytes: 0,
        total_layers: profile.block_count,
        gpu_layers: if on_gpu { profile.block_count } else { 0 },
        output_on_gpu: on_gpu,
        vram_bytes: p.vram_bytes,
        ram_bytes: p.ram_bytes,
        host_expert_blocks: 0,
        moe_cache_bytes: p.gpu_expert_bytes,
    }
}

/// The `--vram-experts-gb` bytes for a Strata estimate: the experts it placed on the GPU, or
/// every expert rounded up when all of them fit. `None` for other engines or without a GPU.
pub fn strata_experts_arg(model: &ResolvedModel, est: &MemoryEstimate) -> Option<u64> {
    if model.engine != EngineId::Strata || est.vram_bytes == 0 {
        return None;
    }
    let profile = model.profile.as_ref()?;
    let expert_bytes = profile
        .block_expert_bytes
        .iter()
        .fold(0u64, |a, &b| a.saturating_add(b));
    Some(crate::strata::experts_arg_bytes(
        est.moe_cache_bytes,
        expert_bytes,
    ))
}

/// Strata's `--vram-reserve-mib`: the VRAM free now minus what the estimate charges, so the
/// engine's K/V cache, which grows into free VRAM, stays inside the charge. `None` without a
/// GPU placement.
pub fn strata_reserve_mib(free_vram: u64, est: &MemoryEstimate) -> Option<u64> {
    (est.vram_bytes > 0).then(|| free_vram.saturating_sub(est.vram_bytes) / (1 << 20))
}

/// Memory `ptts-openai-server` uses besides the weights.
const PTTS_OVERHEAD_BYTES: u64 = 256 * 1024 * 1024;

/// The ggml workload class of a model run by whisper.cpp or stable-diffusion.cpp.
fn ggml_workload(model: &ResolvedModel) -> Option<GgmlWorkload> {
    match model.engine {
        EngineId::WhisperCpp => Some(GgmlWorkload::Whisper),
        EngineId::StableDiffusionCpp if model.request.kind == ModelKind::Video => {
            Some(GgmlWorkload::Video)
        }
        EngineId::StableDiffusionCpp => Some(GgmlWorkload::Image),
        _ => None,
    }
}

/// Whether llama.cpp's `--fit` places the model: an automatic offload of a GGUF model on a
/// GPU, served by the llama.cpp family (ALK-US-0156). Strata places itself from the expert cap
/// admission gives it, and whisper.cpp and stable-diffusion.cpp have no `--fit`, so they keep
/// the configured fraction.
fn fitted(model: &ResolvedModel) -> bool {
    matches!(model.engine, EngineId::LlamaCpp | EngineId::PrismLlamaCpp)
        && gpu_policy(model) == GpuLayers::Auto
        && model.profile.is_some()
}

/// VRAM always kept back from a fitted model: llama.cpp's own `--fit` margin.
pub const FIT_RESERVE_MIN_BYTES: u64 = 1 << 30;
/// Share of the usable VRAM kept back from a fitted model when that is more than
/// [`FIT_RESERVE_MIN_BYTES`].
pub const FIT_RESERVE_SHARE: f64 = 0.05;

/// Share of `usable_vram` the model may take. A fitted model leaves `max(1 GiB, 5%)`: llama.cpp
/// measures its real allocation, so the 20% headroom the estimate-only engines need would
/// leave a quarter of the card idle (ADR 0010, product owner decision 2026-12-05, #2897).
/// Every other model uses `memory_fraction`.
pub fn vram_fraction(model: &ResolvedModel, opts: &SchedulerOptions, usable_vram: u64) -> f64 {
    if !fitted(model) {
        return opts.memory_fraction;
    }
    fit_vram_fraction(usable_vram)
}

/// The share of `usable_vram` a model placed by `--fit` may take: all but
/// `max(1 GiB, 5%)`.
pub fn fit_vram_fraction(usable_vram: u64) -> f64 {
    if usable_vram == 0 {
        return 0.0;
    }
    let reserve = ((usable_vram as f64 * FIT_RESERVE_SHARE) as u64).max(FIT_RESERVE_MIN_BYTES);
    (usable_vram.saturating_sub(reserve) as f64 / usable_vram as f64).clamp(0.0, 1.0)
}

/// Whether a speculative drafter runs next to the model: a drafter file unless `draft` is
/// `false`, or the model's embedded MTP heads when `draft` is `true` (the llama.cpp adapter
/// then passes `--spec-type draft-mtp`, whose draft context runs on the target's weights).
fn has_drafter(model: &ResolvedModel) -> bool {
    let s = &model.request.settings;
    (model.request.draft_path.is_some() && s.draft != Some(false))
        || (s.draft == Some(true) && model.profile.as_ref().is_some_and(|p| p.mtp_layers > 0))
}

/// The `gpu_layers` value to launch with: the configured value. An automatic policy stays
/// `None` for GGUF models, so llama.cpp's `--fit` places them inside the margin of
/// [`fit_target_mib`] (ALK-US-0156): it measures the real allocation, where the estimate is
/// only an estimate, and it can keep MoE experts in RAM instead of whole blocks.
pub fn launch_gpu_layers(model: &ResolvedModel, _est: &MemoryEstimate) -> Option<i32> {
    model.request.settings.gpu_layers
}

/// The `--fit-target` margin for an automatic GGUF offload, in MiB: the device VRAM that is
/// free now minus the share of `usable_vram` the model may take, plus the drafter's context,
/// which llama.cpp cannot measure for block drafters and fits without. `None` when the policy
/// is not automatic or the model is not a GGUF.
pub fn fit_target_mib(
    model: &ResolvedModel,
    free_vram: u64,
    usable_vram: u64,
    fraction: f64,
) -> Option<u64> {
    if !fitted(model) {
        return None;
    }
    let budget = (usable_vram as f64 * fraction.clamp(0.0, 1.0)) as u64;
    let mut margin = free_vram.saturating_sub(budget);
    if has_drafter(model) {
        margin = margin.saturating_add(DRAFT_CONTEXT_BYTES);
    }
    Some(margin.div_ceil(1 << 20).max(FIT_TARGET_MIN_MIB))
}

/// Smallest `--fit-target`: llama.cpp's own default margin.
const FIT_TARGET_MIN_MIB: u64 = 1024;

/// A loaded model as eviction sees it.
#[derive(Debug, Clone, Copy)]
pub struct Candidate<'a, T> {
    /// Caller's identifier.
    pub id: &'a T,
    /// No lease and no waiting request.
    pub idle: bool,
    /// Ordering key: smaller is less recently used.
    pub last_used: tokio::time::Instant,
}

/// The least recently used idle model, if any; busy models are never chosen.
pub fn pick_victim<'a, T>(candidates: impl IntoIterator<Item = Candidate<'a, T>>) -> Option<&'a T> {
    candidates
        .into_iter()
        .filter(|c| c.idle)
        .min_by_key(|c| c.last_used)
        .map(|c| c.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usable_memory_never_exceeds_total_minus_charged() {
        let snap = MemorySnapshot {
            total_ram: 32,
            free_ram: 30,
            total_vram: 24,
            free_vram: 20,
            gpu_count: 1,
        };
        assert_eq!(usable(&snap, 0, 0), (30, 20));
        assert_eq!(usable(&snap, 10, 10), (22, 14));
        assert_eq!(usable(&snap, 40, 0), (0, 20));
    }

    #[test]
    fn automatic_model_limit() {
        let mut o = SchedulerOptions::default();
        let mut snap = MemorySnapshot::default();
        assert_eq!(max_loaded(&o, &snap), 3);
        snap.gpu_count = 2;
        assert_eq!(max_loaded(&o, &snap), 6);
        o.max_loaded = 1;
        assert_eq!(max_loaded(&o, &snap), 1);
    }

    #[test]
    fn victim_is_the_least_recently_used_idle_model() {
        let t0 = tokio::time::Instant::now();
        let later = t0 + std::time::Duration::from_secs(1);
        let ids = ["busy-old", "idle-new", "idle-old"];
        let c = vec![
            Candidate {
                id: &ids[0],
                idle: false,
                last_used: t0,
            },
            Candidate {
                id: &ids[1],
                idle: true,
                last_used: later,
            },
            Candidate {
                id: &ids[2],
                idle: true,
                last_used: t0,
            },
        ];
        assert_eq!(pick_victim(c), Some(&"idle-old"));
        let busy = vec![Candidate {
            id: &ids[0],
            idle: false,
            last_used: t0,
        }];
        assert_eq!(pick_victim(busy), None);
    }
}
