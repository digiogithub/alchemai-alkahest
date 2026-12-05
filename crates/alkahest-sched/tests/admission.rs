//! Memory-aware admission and eviction (ALK-SP-0004.R3) with a static memory probe, fake
//! engines and synthetic model profiles on tokio's paused clock.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use alkahest_sched::{
    MemorySnapshot, ModelProfile, SchedError, Scheduler, SchedulerOptions, StaticMemoryProbe,
};
use alkahest_store::ModelSettings;
use common::{FakeBackend, FakeModel, settle};

const GIB: u64 = 1 << 30;

/// A model of `blocks` blocks of `block_mib` MiB each (KV and compute add ~0.35 GiB at 4096).
fn profile(blocks: u32, block_mib: u64) -> ModelProfile {
    ModelProfile {
        block_count: blocks,
        head_count: 8,
        head_count_kv: 8,
        embedding_length: 512,
        key_length: 64,
        value_length: 64,
        vocab_size: 1000,
        context_train: Some(32768),
        block_weight_bytes: vec![block_mib << 20; blocks as usize],
        input_weight_bytes: 0,
        output_weight_bytes: 0,
        output_tied_bytes: 0,
        attention_blocks: Vec::new(),
        causal: true,
        recurrent_state_bytes: 0,
        block_expert_bytes: Vec::new(),
        swa_window: 0,
        swa_blocks: Vec::new(),
        lazy_weight_bytes: 0,
        mtp_layers: 0,
    }
}

/// A ~4.3 GiB model.
fn four_gib(gpu: bool) -> FakeModel {
    FakeModel {
        profile: Some(profile(32, 128)),
        weights_bytes: 4 * GIB,
        gpu,
        ..FakeModel::default()
    }
}

fn cpu_machine(ram_gib: u64) -> MemorySnapshot {
    MemorySnapshot {
        total_ram: ram_gib * GIB,
        free_ram: ram_gib * GIB,
        total_vram: 0,
        free_vram: 0,
        gpu_count: 0,
    }
}

fn setup(
    models: &[(&str, FakeModel)],
    snap: MemorySnapshot,
    opts: SchedulerOptions,
) -> (Arc<FakeBackend>, Arc<StaticMemoryProbe>, Scheduler) {
    let b = FakeBackend::with_models(&[]);
    for (n, m) in models {
        b.set_model(n, m.clone());
    }
    let probe = Arc::new(StaticMemoryProbe::new(snap));
    let s = Scheduler::with_probe(b.clone(), probe.clone(), opts).unwrap();
    (b, probe, s)
}

fn none() -> ModelSettings {
    ModelSettings::default()
}

#[tokio::test(start_paused = true)]
async fn eviction() {
    // Scenario ALK-SP-0004.R3 "eviction": a new model does not fit while an idle model is
    // loaded, so the idle model is unloaded first.
    let (b, _, s) = setup(
        &[("a", four_gib(false)), ("b", four_gib(false))],
        cpu_machine(8),
        SchedulerOptions::default(),
    );
    drop(s.acquire("a", &none(), None).await.unwrap());
    let lease = s.acquire("b", &none(), None).await.unwrap();
    assert!(b.engine(0).exited(), "the idle model was not evicted");
    assert_eq!(s.loaded(), vec!["b".to_string()]);
    assert_eq!(b.launches(), 2);
    drop(lease);
}

#[tokio::test(start_paused = true)]
async fn both_fit_without_eviction() {
    let (b, _, s) = setup(
        &[("a", four_gib(false)), ("b", four_gib(false))],
        cpu_machine(32),
        SchedulerOptions::default(),
    );
    drop(s.acquire("a", &none(), None).await.unwrap());
    drop(s.acquire("b", &none(), None).await.unwrap());
    assert_eq!(s.loaded(), vec!["a".to_string(), "b".to_string()]);
    assert_eq!(b.running(), 2);
}

#[tokio::test(start_paused = true)]
async fn busy_models_are_never_evicted_and_the_load_waits() {
    let (b, _, s) = setup(
        &[("a", four_gib(false)), ("b", four_gib(false))],
        cpu_machine(8),
        SchedulerOptions::default(),
    );
    let a = s.acquire("a", &none(), None).await.unwrap();
    let s2 = s.clone();
    let waiting = tokio::spawn(async move { s2.acquire("b", &none(), None).await });
    tokio::time::advance(Duration::from_secs(30)).await;
    settle().await;
    assert!(!waiting.is_finished());
    assert!(!b.engine(0).exited());
    drop(a);
    let lease = waiting.await.unwrap().unwrap();
    assert_eq!(lease.model(), "b");
    assert!(b.engine(0).exited());
}

#[tokio::test(start_paused = true)]
async fn busy_models_until_the_timeout_give_503_with_the_estimate() {
    let opts = SchedulerOptions {
        load_timeout: Duration::from_secs(10),
        ..SchedulerOptions::default()
    };
    let (b, _, s) = setup(
        &[("a", four_gib(false)), ("b", four_gib(false))],
        cpu_machine(8),
        opts,
    );
    let _a = s.acquire("a", &none(), None).await.unwrap();
    let err = s.acquire("b", &none(), None).await.unwrap_err();
    assert_eq!(err.status_code(), 503);
    match err.root() {
        SchedError::InsufficientMemory {
            need_ram, reason, ..
        } => {
            assert!(*need_ram > 4 * GIB);
            assert!(reason.contains("busy"), "{reason}");
        }
        other => panic!("unexpected {other}"),
    }
    assert!(err.to_string().contains("GiB"));
    assert_eq!(b.launches(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_model_larger_than_memory_fails_at_once() {
    let huge = FakeModel {
        profile: Some(profile(80, 256)),
        weights_bytes: 20 * GIB,
        ..FakeModel::default()
    };
    let (b, _, s) = setup(
        &[("a", four_gib(false)), ("huge", huge)],
        cpu_machine(16),
        SchedulerOptions::default(),
    );
    let _a = s.acquire("a", &none(), None).await.unwrap();
    let err = s.acquire("huge", &none(), None).await.unwrap_err();
    assert_eq!(err.status_code(), 503);
    assert!(
        err.to_string().contains("every other model unloaded"),
        "{err}"
    );
    // The busy model was not touched and nothing was launched for the huge one.
    assert_eq!(b.launches(), 1);
    assert_eq!(s.loaded(), vec!["a".to_string()]);
}

#[tokio::test(start_paused = true)]
async fn the_fraction_of_free_memory_is_honoured() {
    // 5 GiB free: the ~4.3 GiB model needs more than 80% of it.
    let (b, probe, s) = setup(
        &[("a", four_gib(false))],
        cpu_machine(5),
        SchedulerOptions::default(),
    );
    assert_eq!(
        s.acquire("a", &none(), None)
            .await
            .unwrap_err()
            .status_code(),
        503
    );
    assert_eq!(b.launches(), 0);
    probe.set(cpu_machine(6));
    s.acquire("a", &none(), None).await.unwrap();
    assert_eq!(b.launches(), 1);
}

#[tokio::test(start_paused = true)]
async fn max_loaded_evicts_least_recently_used_idle_model() {
    let opts = SchedulerOptions {
        max_loaded: 2,
        ..SchedulerOptions::default()
    };
    let (b, _, s) = setup(
        &[
            ("a", FakeModel::default()),
            ("b", FakeModel::default()),
            ("c", FakeModel::default()),
        ],
        cpu_machine(64),
        opts,
    );
    drop(s.acquire("a", &none(), None).await.unwrap());
    tokio::time::advance(Duration::from_secs(1)).await;
    drop(s.acquire("b", &none(), None).await.unwrap());
    tokio::time::advance(Duration::from_secs(1)).await;
    // Touch a again: b is now the least recently used.
    drop(s.acquire("a", &none(), None).await.unwrap());
    tokio::time::advance(Duration::from_secs(1)).await;
    drop(s.acquire("c", &none(), None).await.unwrap());
    assert_eq!(s.loaded(), vec!["a".to_string(), "c".to_string()]);
    assert!(b.engine(1).exited());
    assert!(!b.engine(0).exited());
}

#[tokio::test(start_paused = true)]
async fn max_loaded_with_every_model_busy_is_too_many_models() {
    let opts = SchedulerOptions {
        max_loaded: 1,
        load_timeout: Duration::from_secs(5),
        ..SchedulerOptions::default()
    };
    let (_, _, s) = setup(
        &[("a", FakeModel::default()), ("b", FakeModel::default())],
        cpu_machine(64),
        opts,
    );
    let _a = s.acquire("a", &none(), None).await.unwrap();
    let err = s.acquire("b", &none(), None).await.unwrap_err();
    assert!(
        matches!(err.root(), SchedError::TooManyModels { max: 1, .. }),
        "{err}"
    );
    assert_eq!(err.status_code(), 503);
}

#[tokio::test(start_paused = true)]
async fn automatic_model_limit_is_three_per_gpu_or_three_on_cpu() {
    let models: Vec<(String, FakeModel)> = (0..4)
        .map(|i| (format!("m{i}"), FakeModel::default()))
        .collect();
    let refs: Vec<(&str, FakeModel)> = models
        .iter()
        .map(|(n, m)| (n.as_str(), m.clone()))
        .collect();
    let (b, _, s) = setup(&refs, cpu_machine(64), SchedulerOptions::default());
    for (n, _) in &refs {
        drop(s.acquire(n, &none(), None).await.unwrap());
        tokio::time::advance(Duration::from_millis(10)).await;
    }
    assert_eq!(s.loaded().len(), 3);
    assert!(b.engine(0).exited());
}

#[tokio::test(start_paused = true)]
async fn automatic_gpu_layers_offload_what_fits() {
    let gpu = |free_vram_gib: u64| MemorySnapshot {
        total_ram: 64 * GIB,
        free_ram: 64 * GIB,
        total_vram: 24 * GIB,
        free_vram: free_vram_gib * GIB,
        gpu_count: 1,
    };
    // Plenty of VRAM: llama.cpp's `--fit` places the model and leaves what Alkahest keeps
    // back: max(1 GiB, 5%) of the 24 GiB free, 1228.8 MiB rounded up (ALK-US-0156).
    let (b, probe, s) = setup(
        &[("a", four_gib(true))],
        gpu(24),
        SchedulerOptions::default(),
    );
    drop(s.acquire("a", &none(), None).await.unwrap());
    let req = b.last_request();
    assert_eq!(req.settings.gpu_layers, None);
    assert_eq!(req.fit_target_mib, Some(1229));
    s.unload("a").await.unwrap();

    // 2 GiB free: still fitted, never with less than llama.cpp's own 1 GiB margin; the
    // estimate charges a partial offload of the last blocks.
    probe.set(gpu(2));
    let lease = s.acquire("a", &none(), None).await.unwrap();
    assert_eq!(b.last_request().settings.gpu_layers, None);
    assert_eq!(lease.launch_request().fit_target_mib, Some(1024));
    drop(lease);
    s.unload("a").await.unwrap();

    // An explicit setting is passed through (and must fit: 10 blocks do not fit in 2 GiB).
    probe.set(gpu(24));
    let ten = ModelSettings {
        gpu_layers: Some(10),
        ..ModelSettings::default()
    };
    drop(s.acquire("a", &ten, None).await.unwrap());
    assert_eq!(b.last_request().settings.gpu_layers, Some(10));
    assert_eq!(b.last_request().fit_target_mib, None);
}

#[tokio::test(start_paused = true)]
async fn measured_usage_above_the_estimate_is_charged() {
    let small = FakeModel {
        profile: Some(profile(8, 64)),
        weights_bytes: GIB / 2,
        ..FakeModel::default()
    };
    let (b, _, s) = setup(
        &[("a", small.clone()), ("b", small)],
        cpu_machine(8),
        SchedulerOptions::default(),
    );
    // The first engine turns out to use 7.5 GiB, far above its ~0.6 GiB estimate.
    *b.rss.lock() = Some(15 * GIB / 2);
    drop(s.acquire("a", &none(), None).await.unwrap());
    *b.rss.lock() = None;
    drop(s.acquire("b", &none(), None).await.unwrap());
    assert!(b.engine(0).exited(), "measured usage was ignored");
    assert_eq!(s.loaded(), vec!["b".to_string()]);
}

/// The `--fit-target` margin: free VRAM minus the model's share of what is usable, plus the
/// drafter context llama.cpp cannot measure, never below llama.cpp's 1 GiB (ALK-US-0156).
#[test]
fn fit_target_leaves_the_reserve_and_the_drafter_context() {
    use alkahest_engine::{ApiDialect, Capabilities, EngineId, LaunchRequest};
    use alkahest_gguf::{ModelFormat, ModelKind};
    use alkahest_sched::ResolvedModel;
    use alkahest_sched::admission::fit_target_mib;
    let mut req = LaunchRequest::new("m", "/models/m.gguf", ModelFormat::Gguf, ModelKind::Chat);
    req.accelerator = alkahest_sysinfo::Accelerator::Cuda {
        major: 12,
        minor: 4,
    };
    let mut model = ResolvedModel {
        key: "alkahest:m".into(),
        name: "m".into(),
        digest: "sha256:0".into(),
        request: req,
        engine: EngineId::LlamaCpp,
        dialect: ApiDialect::LlamaServer,
        capabilities: Capabilities::default(),
        profile: Some(profile(32, 128)),
        weights_bytes: 4 * GIB,
        projector_bytes: None,
        plan: None,
    };
    // 20 GiB free, 16 usable (another model is charged 4), 80%: 12.8 GiB for this one.
    let margin = fit_target_mib(&model, 20 * GIB, 16 * GIB, 0.8).unwrap();
    assert_eq!(margin, 7373, "20480 MiB - 13107.2 MiB, rounded up");
    model.request.draft_path = Some("/models/d.gguf".into());
    assert_eq!(
        fit_target_mib(&model, 20 * GIB, 16 * GIB, 0.8),
        Some(margin + 1024)
    );
    model.request.settings.draft = Some(false);
    assert_eq!(
        fit_target_mib(&model, 20 * GIB, 16 * GIB, 0.8),
        Some(margin)
    );
    // Embedded MTP heads (Qwen4) are a drafter only when asked for with `draft = true`.
    model.request.draft_path = None;
    model.request.settings.draft = None;
    model.profile.as_mut().unwrap().mtp_layers = 1;
    assert_eq!(
        fit_target_mib(&model, 20 * GIB, 16 * GIB, 0.8),
        Some(margin)
    );
    model.request.settings.draft = Some(true);
    assert_eq!(
        fit_target_mib(&model, 20 * GIB, 16 * GIB, 0.8),
        Some(margin + 1024)
    );
    model.profile.as_mut().unwrap().mtp_layers = 0;
    model.request.settings.draft = Some(false);
    // Never below llama.cpp's own margin.
    assert_eq!(fit_target_mib(&model, GIB, GIB, 1.0), Some(1024));
    // An explicit layer count is not fitted.
    model.request.settings.gpu_layers = Some(10);
    assert_eq!(fit_target_mib(&model, 20 * GIB, 16 * GIB, 0.8), None);
}

/// A model placed by `--fit` keeps back `max(1 GiB, 5%)` of the usable VRAM; the fraction
/// for estimate-only placements stays `memory_fraction` (product owner, 2026-12-05).
#[test]
fn fitted_models_keep_back_one_gib_or_five_percent() {
    use alkahest_sched::admission::fit_vram_fraction;
    // 8 GiB: 1 GiB is more than 5%.
    assert!((fit_vram_fraction(8 * GIB) - 0.875).abs() < 1e-9);
    // 40 GiB: 5% (2 GiB) is more than 1 GiB.
    assert!((fit_vram_fraction(40 * GIB) - 0.95).abs() < 1e-9);
    // Less than the reserve: nothing.
    assert_eq!(fit_vram_fraction(GIB / 2), 0.0);
    assert_eq!(fit_vram_fraction(0), 0.0);
}

/// Strata (ALK-US-0154): the expert cap fits the budget (usable VRAM * fraction), the charge
/// is trunk + experts + overhead in VRAM and host experts + host K/V in RAM, and the reserve
/// keeps the engine inside the charge. Inkling UD-Q4_K_XL-like: 1.82 GB trunk, 15.80 GB experts
/// in the file.
#[test]
fn strata_places_experts_within_the_budget() {
    use alkahest_engine::{ApiDialect, Capabilities, EngineId, LaunchRequest};
    use alkahest_gguf::{ModelFormat, ModelKind};
    use alkahest_sched::ResolvedModel;
    use alkahest_sched::admission::{placement, strata_experts_arg, strata_reserve_mib};
    use alkahest_sched::strata::{HOST_KV_BYTES_PER_TOKEN, HOST_OVERHEAD_BYTES};
    const GB: u64 = 1_000_000_000;
    let experts = 15_800_000_016u64 / 24;
    let mut p = profile(24, 0);
    p.block_weight_bytes = vec![experts + 63_750_000; 24];
    p.block_expert_bytes = vec![experts; 24];
    p.input_weight_bytes = 200_000_000;
    p.output_weight_bytes = 90_000_000;
    p.context_train = Some(1 << 20);
    let mut req = LaunchRequest::new("m", "/models/m.gguf", ModelFormat::Gguf, ModelKind::Chat);
    req.accelerator = alkahest_sysinfo::Accelerator::Cuda {
        major: 13,
        minor: 0,
    };
    let mut model = ResolvedModel {
        key: "alkahest:m".into(),
        name: "m".into(),
        digest: "sha256:0".into(),
        request: req,
        engine: EngineId::Strata,
        dialect: ApiDialect::LlamaServer,
        capabilities: Capabilities::default(),
        profile: Some(p),
        weights_bytes: 17_630_000_000,
        projector_bytes: None,
        plan: None,
    };
    let opts = SchedulerOptions::default();
    // Strata's default context (131072, under the 1M trained context) when none is set.
    assert_eq!(alkahest_sched::context_length(&model, &opts), 131_072);
    model.request.settings.context_length = Some(8192);
    // 80% of 12.625 GB usable = 10.1 GB: the measured `--vram-experts-gb 4` point.
    let est = placement(&model, &opts, 12_625_000_000);
    assert_eq!(est.moe_cache_bytes, 4 * GB);
    assert_eq!(est.vram_bytes, 10_100_000_000);
    assert_eq!(
        est.ram_bytes,
        // Every weight stays pinned on the host whatever the cap (measured 2026-12-05).
        model.profile.as_ref().unwrap().weights_bytes()
            + HOST_OVERHEAD_BYTES
            + 8192 * HOST_KV_BYTES_PER_TOKEN
    );
    assert!(est.fits(64 * GB, 12_625_000_000, 0.8));
    // Strata places itself: no `--fit` reserve and no fit target, the configured fraction holds.
    assert_eq!(
        alkahest_sched::admission::vram_fraction(&model, &opts, 12_625_000_000),
        opts.memory_fraction
    );
    assert_eq!(
        alkahest_sched::admission::fit_target_mib(&model, 16 * GB, 12_625_000_000, 0.8),
        None
    );
    assert_eq!(strata_experts_arg(&model, &est), Some(4 * GB));
    // 16 GB free on the card: keep 5.9 GB free so the K/V cache stops at the charge.
    assert_eq!(
        strata_reserve_mib(16 * GB, &est),
        Some((16 * GB - 10_100_000_000) >> 20)
    );
    // 17.75 GB usable -> 14.2 GB budget: the `--vram-experts-gb 8` point.
    let est = placement(&model, &opts, 17_750_000_000);
    assert_eq!(est.moe_cache_bytes, 8 * GB);
    // A drafter left to Strata (`draft` unset) costs no VRAM; a forced one (`draft=on`)
    // takes its VRAM out of the budget before the expert cap, so the total charge stays
    // inside the same budget.
    model.request.draft_path = Some("/models/dspark.gguf".into());
    assert_eq!(
        placement(&model, &opts, 17_750_000_000).moe_cache_bytes,
        8 * GB
    );
    model.request.settings.draft = Some(true);
    let drafted = placement(&model, &opts, 17_750_000_000);
    let draft = alkahest_sched::strata::DRAFT_VRAM_BYTES;
    assert!(drafted.moe_cache_bytes < est.moe_cache_bytes);
    assert!(drafted.vram_bytes <= est.vram_bytes);
    assert!(drafted.vram_bytes + draft > est.vram_bytes);
    model.request.settings.draft = Some(false);
    assert_eq!(
        placement(&model, &opts, 17_750_000_000).moe_cache_bytes,
        8 * GB
    );
    model.request.settings.draft = None;
    model.request.draft_path = None;
    // `moe_cache` (MiB) is an explicit cap.
    model.request.settings.moe_cache = Some("2048".into());
    let est = placement(&model, &opts, 17_750_000_000);
    assert_eq!(est.moe_cache_bytes, 2048 << 20);
    // Not for other engines.
    model.engine = EngineId::LlamaCpp;
    assert_eq!(strata_experts_arg(&model, &est), None);
}
