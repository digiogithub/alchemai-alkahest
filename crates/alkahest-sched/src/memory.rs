//! Memory estimator: RAM and VRAM a model needs for a given configuration.
//!
//! Pure functions over a [`ModelProfile`] (read from GGUF metadata) and an
//! [`EstimateConfig`]; no I/O, no engine. The formulas follow llama.cpp's allocation scheme and
//! are the same ones the scheduler uses for admission ([`MemoryEstimate::fits`], ALK-SP-0004.R3)
//! and the settings editor uses to show the cost of a setting (ALK-SP-0010.R5).
//!
//! # Model
//!
//! * weights: sum of tensor bytes, split into per-block bytes (`blk.N.*`), the input embedding
//!   (`token_embd*`, a lookup that stays in RAM) and the output head (everything else); a
//!   per-layer embedding table above 4 GiB is read lazily from disk and not charged
//!   ([`ModelProfile::lazy_weight_bytes`]);
//! * KV cache: `cells * n_head_kv * (key_len * bits_k + value_len * bits_v) / 8` per block,
//!   where `cells = ctx * num_parallel` and block `i` of the cache lives where block `i` runs;
//! * hybrid and recurrent architectures (`qwen35`, Mamba): only the blocks with full attention
//!   have a KV cache; the others keep a fixed recurrent state per sequence, which is sized from
//!   the `ssm.*` metadata and counted with the KV cache ([`MemoryEstimate::kv_bytes`]);
//! * encoder-only models (`attention.causal = false`, BERT-like embedders) have no KV cache;
//! * compute buffer: activations plus logits, from batch size and vocabulary, and (without flash
//!   attention) the attention score matrix, which makes it an upper bound for non-FA builds;
//! * mmproj: projector weights plus a fixed encoder graph, always on the GPU when one exists;
//! * sliding-window attention: a block that attends to a window keeps `window * slots +
//!   ubatch` cells instead of the whole context (llama.cpp's SWA cache, without `--swa-full`);
//! * speculative drafter: its file counts with the projector, and its context (KV, compute
//!   graph and the block drafter's buffers) adds [`DRAFT_CONTEXT_BYTES`] plus one more
//!   compute graph on the GPU;
//! * placement: llama.cpp offloads the *last* blocks first; the output head goes with them.
//!   The offload budget is `free_vram * vram_fraction` (Ollama-style 80% rule). A MoE model
//!   that does not fit whole keeps the experts of its *first* blocks in RAM and everything
//!   else on the GPU before any block leaves the GPU, which is what llama.cpp's `--fit`
//!   does (ALK-US-0156); with `moe_cache` every expert stays in RAM and a cache of the hot
//!   ones takes the VRAM left over (ADR 0009).
//!
//! The calibration harness against real `llama-server` measurements (ALK-T-0030) tunes the
//! heuristic constants below; the structure is exact.

use alkahest_gguf::{Gguf, Value};

/// Default share of free VRAM the scheduler is willing to use (Ollama-like 80% rule).
pub const DEFAULT_VRAM_FRACTION: f64 = 0.8;
/// Fixed per-process GPU cost: CUDA/Vulkan context, cuBLAS workspace, scratch (heuristic).
pub const GPU_RUNTIME_OVERHEAD_BYTES: u64 = 300 << 20;
/// Fixed encoder graph cost added to the mmproj weights (heuristic).
pub const MMPROJ_GRAPH_BYTES: u64 = 128 << 20;
/// GPU memory of a speculative drafter's context besides its weights: its KV cache, its
/// compute graph and the block drafter's hidden-state buffers. Measured with llama.cpp b12995
/// on Inkling 2 Mini and its DSpark drafter at 8k context: 1.39 GiB more VRAM than without
/// the drafter, for a 0.47 GiB drafter file (docs/research/strata-p0-spike.md).
pub const DRAFT_CONTEXT_BYTES: u64 = 1024 << 20;
/// KV cache cells are allocated in multiples of this many per sequence (llama.cpp b11669).
const KV_CELL_PAD: u64 = 256;
/// Smallest tensor llama.cpp's `--lazy-mode auto` reads on demand (b12995: "on, but only for
/// tensors larger than 4 GiB").
pub const LAZY_TENSOR_MIN_BYTES: u64 = 4 << 30;
const MIB: u64 = 1 << 20;

/// Errors building a [`ModelProfile`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EstimateError {
    /// A metadata key needed for the estimate is missing from the GGUF.
    #[error("GGUF metadata is missing `{0}`")]
    MissingMetadata(&'static str),
}

/// Storage type of the KV cache (`--cache-type-k` / `--cache-type-v`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KvCacheType {
    /// 32-bit float.
    F32,
    /// 16-bit float (llama.cpp default).
    #[default]
    F16,
    /// bfloat16.
    Bf16,
    /// 8-bit block quantisation (`q8_0`, 8.5 bits per element).
    Q8_0,
    /// 5-bit block quantisation with a scale and a minimum (`q5_1`, 6 bits per element).
    Q5_1,
    /// 5-bit block quantisation (`q5_0`, 5.5 bits per element).
    Q5_0,
    /// 4-bit block quantisation with a scale and a minimum (`q4_1`, 5 bits per element).
    Q4_1,
    /// 4-bit block quantisation (`q4_0`, 4.5 bits per element).
    Q4_0,
    /// 4-bit non-linear quantisation (`iq4_nl`, 4.5 bits per element).
    Iq4Nl,
}

impl KvCacheType {
    /// Every type, in the order llama-server lists `--cache-type-k` values.
    pub const ALL: [KvCacheType; 9] = [
        KvCacheType::F32,
        KvCacheType::F16,
        KvCacheType::Bf16,
        KvCacheType::Q8_0,
        KvCacheType::Q4_0,
        KvCacheType::Q4_1,
        KvCacheType::Iq4Nl,
        KvCacheType::Q5_0,
        KvCacheType::Q5_1,
    ];

    /// Bits per cached element including block scales (ggml block sizes: 32 elements per
    /// block, plus an f16 scale and, for `_1` types, an f16 minimum).
    pub fn bits_per_element(self) -> f64 {
        match self {
            KvCacheType::F32 => 32.0,
            KvCacheType::F16 | KvCacheType::Bf16 => 16.0,
            KvCacheType::Q8_0 => 8.5,
            KvCacheType::Q5_1 => 6.0,
            KvCacheType::Q5_0 => 5.5,
            KvCacheType::Q4_1 => 5.0,
            KvCacheType::Q4_0 | KvCacheType::Iq4Nl => 4.5,
        }
    }

    /// The llama.cpp flag spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            KvCacheType::F32 => "f32",
            KvCacheType::F16 => "f16",
            KvCacheType::Bf16 => "bf16",
            KvCacheType::Q8_0 => "q8_0",
            KvCacheType::Q5_1 => "q5_1",
            KvCacheType::Q5_0 => "q5_0",
            KvCacheType::Q4_1 => "q4_1",
            KvCacheType::Q4_0 => "q4_0",
            KvCacheType::Iq4Nl => "iq4_nl",
        }
    }

    /// Parses the llama.cpp flag spelling (the values `--cache-type-k` accepts: `f32`,
    /// `f16`, `bf16`, `q8_0`, `q4_0`, `q4_1`, `iq4_nl`, `q5_0`, `q5_1`).
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.to_ascii_lowercase();
        Self::ALL.into_iter().find(|t| t.as_str() == s)
    }
}

/// How many transformer blocks run on the GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpuLayers {
    /// As many as fit the VRAM budget.
    #[default]
    Auto,
    /// All blocks (and the output head), whether or not they fit.
    All,
    /// Exactly this many, counted from the last block (the output head goes along with any
    /// non-zero count, as in llama.cpp).
    Count(u32),
    /// CPU only.
    None,
}

/// Architecture facts and weight sizes an estimate needs, extracted from a GGUF header.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelProfile {
    /// Transformer block count.
    pub block_count: u32,
    /// Attention heads.
    pub head_count: u64,
    /// Key/value heads (grouped-query attention); equals `head_count` for MHA.
    pub head_count_kv: u64,
    /// Embedding width.
    pub embedding_length: u64,
    /// Per-head key width.
    pub key_length: u64,
    /// Per-head value width.
    pub value_length: u64,
    /// Vocabulary size (0 when unknown); sizes the logits buffer.
    pub vocab_size: u64,
    /// Trained context length, when declared.
    pub context_train: Option<u64>,
    /// Weight bytes of each block `0..block_count`.
    pub block_weight_bytes: Vec<u64>,
    /// Input embedding bytes (stays in RAM).
    pub input_weight_bytes: u64,
    /// Output head bytes (final norm and `output.weight`; follows the last blocks onto the GPU).
    pub output_weight_bytes: u64,
    /// Bytes of the input embedding that the output head reuses (tied embeddings: no
    /// `output.weight` tensor). The same file bytes, so they are not part of
    /// [`Self::weights_bytes`], but the output head runs where the last blocks run and
    /// llama.cpp then holds a GPU copy next to the CPU-mapped input embedding (measured:
    /// tev1:0.8b has 257.66 MiB `CPU_Mapped` and 763.78 MiB `CUDA0` for a 763.78 MiB file).
    pub output_tied_bytes: u64,
    /// Which blocks have a KV cache (full attention). Empty means every block has one (plain
    /// decoder models); otherwise one entry per block, `false` for recurrent blocks of hybrid
    /// architectures.
    pub attention_blocks: Vec<bool>,
    /// Causal attention. `false` for encoder-only models (BERT, nomic-bert, ...), which run
    /// without any KV cache.
    pub causal: bool,
    /// Recurrent state of one recurrent block for one sequence (`conv` plus `ssm` state, F32);
    /// 0 for models without recurrent blocks.
    pub recurrent_state_bytes: u64,
    /// Mixture-of-experts weight bytes of each block (`blk.N.*_exps*` tensors, the ones
    /// llama.cpp's `--cpu-moe` keeps in RAM), part of [`Self::block_weight_bytes`]. Empty for
    /// dense models.
    pub block_expert_bytes: Vec<u64>,
    /// Sliding attention window in tokens; 0 when no block uses one.
    pub swa_window: u64,
    /// Which blocks attend through the sliding window (one entry per block); empty when none
    /// does.
    pub swa_blocks: Vec<bool>,
    /// Bytes llama.cpp reads from disk on demand instead of keeping resident: per-layer
    /// token embedding tables larger than [`LAZY_TENSOR_MIN_BYTES`] (`per_layer_token_embd`,
    /// the engram table of Qwen4, 11.5 GB at IQ4_NL), which `--lazy-mode auto` (the default)
    /// leaves on the SSD behind mmap. Not part of [`Self::weights_bytes`]: they take page
    /// cache, never committed RAM or VRAM.
    pub lazy_weight_bytes: u64,
    /// Multi-token-prediction heads embedded in the model (`<arch>.nextn_predict_layers`);
    /// with one or more, `draft = true` drafts with them (`--spec-type draft-mtp`) without a
    /// drafter file.
    pub mtp_layers: u32,
}

impl ModelProfile {
    /// Extracts a profile from a parsed GGUF header.
    ///
    /// Weight bytes use the dominant per-tensor sizes from the tensor table, so no tensor data
    /// is read. A missing `head_count_kv` falls back to `head_count`; missing key/value
    /// lengths fall back to `embedding_length / head_count`.
    pub fn from_gguf(g: &Gguf) -> Result<Self, EstimateError> {
        let block_count = g
            .block_count()
            .ok_or(EstimateError::MissingMetadata("block_count"))?;
        let head_count = g
            .head_count()
            .ok_or(EstimateError::MissingMetadata("attention.head_count"))?;
        let embedding_length = g
            .embedding_length()
            .ok_or(EstimateError::MissingMetadata("embedding_length"))?;
        let arch = g.architecture().unwrap_or_default();
        let causal = g
            .get(&format!("{arch}.attention.causal"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let attention_blocks = attention_blocks(g, arch, block_count as usize);
        // Hybrid models list 0 kv heads for their recurrent blocks, so take the first block
        // that attends rather than the first block.
        let head_count_kv = per_block_u64(g, arch, "attention.head_count_kv")
            .and_then(|v| v.into_iter().find(|&h| h > 0))
            .or_else(|| g.head_count_kv())
            .unwrap_or(head_count);
        let recurrent_state_bytes = if attention_blocks.contains(&false) {
            recurrent_state_bytes(g, arch)
        } else {
            0
        };
        let swa_window = g.arch_u64("attention.sliding_window").unwrap_or(0);
        let swa_blocks = if swa_window > 0 {
            swa_blocks(g, arch, block_count as usize)
        } else {
            Vec::new()
        };
        let swa_window = if swa_blocks.is_empty() { 0 } else { swa_window };
        let default_len = embedding_length / head_count.max(1);
        let key_length = g.arch_u64("attention.key_length").unwrap_or(default_len);
        let value_length = g.arch_u64("attention.value_length").unwrap_or(default_len);

        let mut blocks = vec![0u64; block_count as usize];
        let mut experts = vec![0u64; block_count as usize];
        let (mut input, mut output, mut lazy) = (0u64, 0u64, 0u64);
        let has_output_weight = g.tensors.iter().any(|t| t.name == "output.weight");
        for (t, bytes) in g.tensors.iter().zip(g.tensor_sizes()) {
            if let Some(idx) = t
                .name
                .strip_prefix("blk.")
                .and_then(|r| r.split('.').next())
                .and_then(|n| n.parse::<usize>().ok())
            {
                if let Some(slot) = blocks.get_mut(idx) {
                    *slot = slot.saturating_add(bytes);
                    if t.name.contains("_exps") {
                        experts[idx] = experts[idx].saturating_add(bytes);
                    }
                    continue;
                }
                // Extra block (e.g. multi-token-prediction head): counts with the output.
                output = output.saturating_add(bytes);
            } else if t.name.starts_with("token_embd") {
                input = input.saturating_add(bytes);
            } else if t.name.starts_with("per_layer_token_embd") {
                // A lookup like the input embedding; a large one stays on the disk.
                if bytes > LAZY_TENSOR_MIN_BYTES {
                    lazy = lazy.saturating_add(bytes);
                } else {
                    input = input.saturating_add(bytes);
                }
            } else {
                output = output.saturating_add(bytes);
            }
        }
        Ok(Self {
            block_count: u32::try_from(block_count).unwrap_or(u32::MAX),
            head_count,
            head_count_kv,
            embedding_length,
            key_length,
            value_length,
            vocab_size: g.vocab_size().unwrap_or(0),
            context_train: g.context_length(),
            block_weight_bytes: blocks,
            input_weight_bytes: input,
            output_weight_bytes: output,
            output_tied_bytes: if has_output_weight { 0 } else { input },
            attention_blocks,
            causal,
            recurrent_state_bytes,
            block_expert_bytes: if experts.iter().any(|&b| b > 0) {
                experts
            } else {
                Vec::new()
            },
            swa_window,
            swa_blocks,
            lazy_weight_bytes: lazy,
            mtp_layers: g
                .arch_u64("nextn_predict_layers")
                .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)),
        })
    }

    /// Expert bytes of block `i` (0 for dense models).
    pub fn expert_bytes(&self, i: usize) -> u64 {
        self.block_expert_bytes.get(i).copied().unwrap_or(0)
    }

    /// Whether the model has mixture-of-experts blocks.
    pub fn is_moe(&self) -> bool {
        !self.block_expert_bytes.is_empty()
    }

    /// Whether block `i` attends through the sliding window.
    pub fn is_swa(&self, i: usize) -> bool {
        self.swa_window > 0 && self.swa_blocks.get(i).copied().unwrap_or(false)
    }

    /// Whether block `i` keeps a KV cache.
    pub fn has_kv(&self, i: usize) -> bool {
        self.causal && self.attention_blocks.get(i).copied().unwrap_or(true)
    }

    /// Whether block `i` keeps a recurrent state (a block of a hybrid model without attention).
    pub fn has_recurrent_state(&self, i: usize) -> bool {
        self.recurrent_state_bytes > 0
            && self.causal
            && !self.attention_blocks.get(i).copied().unwrap_or(true)
    }

    /// Total weight bytes.
    pub fn weights_bytes(&self) -> u64 {
        self.block_weight_bytes
            .iter()
            .fold(0u64, |a, &b| a.saturating_add(b))
            .saturating_add(self.input_weight_bytes)
            .saturating_add(self.output_weight_bytes)
    }
}

/// An array metadata value as one number per block; `None` when the key is missing, is a
/// scalar, or the array was too large to keep.
fn per_block_u64(g: &Gguf, arch: &str, suffix: &str) -> Option<Vec<u64>> {
    match g.get(&format!("{arch}.{suffix}"))? {
        Value::Array { items, .. } if !items.is_empty() => {
            items.iter().map(Value::as_u64).collect()
        }
        _ => None,
    }
}

/// Which of `n` blocks have full attention, or empty when all of them do.
///
/// Sources, in order: an explicit `attention.recurrent_layers` flag per block; a per-block
/// `attention.head_count_kv` with zeros for the blocks without attention; and
/// `full_attention_interval` (llama.cpp's qwen3next / qwen35: block `i` attends when
/// `(i + 1) % interval == 0`).
fn attention_blocks(g: &Gguf, arch: &str, n: usize) -> Vec<bool> {
    if let Some(Value::Array { items, .. }) = g.get(&format!("{arch}.attention.recurrent_layers"))
        && items.len() == n
    {
        let flags: Vec<bool> = items
            .iter()
            .map(|v| {
                !(v.as_bool()
                    .unwrap_or_else(|| v.as_u64().is_some_and(|x| x != 0)))
            })
            .collect();
        return normalise_mask(flags);
    }
    if let Some(heads) = per_block_u64(g, arch, "attention.head_count_kv")
        && heads.len() == n
    {
        return normalise_mask(heads.iter().map(|&h| h > 0).collect());
    }
    match g.arch_u64("full_attention_interval") {
        Some(k) if k > 1 => normalise_mask((0..n as u64).map(|i| (i + 1) % k == 0).collect()),
        _ => Vec::new(),
    }
}

/// Which of `n` blocks use the sliding window, from `attention.sliding_window_pattern`: a
/// per-block array of flags (`true` = sliding), or a period `k` meaning every `k`-th block
/// attends globally and the others slide (llama.cpp's `set_swa_pattern`). Empty when the key
/// is missing or no block slides.
fn swa_blocks(g: &Gguf, arch: &str, n: usize) -> Vec<bool> {
    let mask: Vec<bool> = match g.get(&format!("{arch}.attention.sliding_window_pattern")) {
        Some(Value::Array { items, .. }) if items.len() == n => items
            .iter()
            .map(|v| {
                v.as_bool()
                    .unwrap_or_else(|| v.as_u64().is_some_and(|x| x != 0))
            })
            .collect(),
        Some(v) => match v.as_u64() {
            Some(k) if k > 1 => (0..n as u64).map(|i| i % k < k - 1).collect(),
            _ => return Vec::new(),
        },
        None => return Vec::new(),
    };
    if mask.contains(&true) {
        mask
    } else {
        Vec::new()
    }
}

/// An all-true mask carries no information; represent it as empty.
fn normalise_mask(mask: Vec<bool>) -> Vec<bool> {
    if mask.iter().all(|&b| b) {
        Vec::new()
    } else {
        mask
    }
}

/// Recurrent state of one block for one sequence, from the `ssm.*` metadata, in bytes.
///
/// llama.cpp keeps a convolution state of `(conv_kernel - 1) * (inner + 2 * groups * state)`
/// and a scan state of `state * inner` elements per recurrent block, both F32. Missing
/// metadata gives 0 (nothing is added).
fn recurrent_state_bytes(g: &Gguf, arch: &str) -> u64 {
    let get = |k: &str| g.get_u64(&format!("{arch}.ssm.{k}"));
    let (Some(kernel), Some(inner), Some(state)) =
        (get("conv_kernel"), get("inner_size"), get("state_size"))
    else {
        return 0;
    };
    let groups = get("group_count").unwrap_or(0);
    let conv = kernel.saturating_sub(1) * (inner + 2 * groups * state);
    let scan = state * inner;
    (conv + scan) * 4
}

/// The configuration an estimate is made for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EstimateConfig {
    /// Context length per slot (`num_ctx`).
    pub context_length: u64,
    /// Parallel slots; the cache holds `context_length * num_parallel` cells.
    pub num_parallel: u32,
    /// Key cache type.
    pub cache_type_k: KvCacheType,
    /// Value cache type.
    pub cache_type_v: KvCacheType,
    /// Flash attention: removes the quadratic attention score buffer.
    pub flash_attention: bool,
    /// Physical micro-batch size (`--ubatch-size`); llama.cpp default 512.
    pub batch_size: u32,
    /// Multimodal projector file size, when one is loaded.
    pub mmproj_bytes: Option<u64>,
    /// Offload policy.
    pub gpu_layers: GpuLayers,
    /// Free VRAM across the target GPUs (treated as one pool); 0 for CPU-only machines.
    pub free_vram_bytes: u64,
    /// Share of `free_vram_bytes` the placement may use.
    pub vram_fraction: f64,
    /// A speculative drafter runs next to the model (its file is counted in `mmproj_bytes`).
    pub draft: bool,
    /// `moe_cache`: every expert stays in RAM and a GPU cache holds the hot ones.
    pub moe_cache: Option<MoeCache>,
}

/// Size of the GPU expert cache (`moe_cache`, ADR 0009).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoeCache {
    /// This many bytes.
    Bytes(u64),
    /// Whatever the VRAM budget leaves after the rest of the model.
    Auto,
}

impl MoeCache {
    /// Parses the `moe_cache` setting: MiB, or `auto`.
    pub fn parse(s: &str) -> Option<Self> {
        if s.trim().eq_ignore_ascii_case("auto") {
            return Some(Self::Auto);
        }
        s.trim()
            .parse::<u64>()
            .ok()
            .filter(|&m| m > 0)
            .map(|m| Self::Bytes(m.saturating_mul(MIB)))
    }
}

impl Default for EstimateConfig {
    fn default() -> Self {
        Self {
            context_length: 4096,
            num_parallel: 1,
            cache_type_k: KvCacheType::F16,
            cache_type_v: KvCacheType::F16,
            flash_attention: false,
            batch_size: 512,
            mmproj_bytes: None,
            gpu_layers: GpuLayers::Auto,
            free_vram_bytes: 0,
            vram_fraction: DEFAULT_VRAM_FRACTION,
            draft: false,
            moe_cache: None,
        }
    }
}

/// Result of [`estimate`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct MemoryEstimate {
    /// All weights.
    pub weights_bytes: u64,
    /// KV cache for all blocks (both devices).
    pub kv_bytes: u64,
    /// Compute graph and logits buffers (on the GPU when any block is offloaded).
    pub compute_bytes: u64,
    /// Multimodal projector weights plus graph, 0 without one.
    pub mmproj_bytes: u64,
    /// Blocks in the model.
    pub total_layers: u32,
    /// Blocks placed on the GPU.
    pub gpu_layers: u32,
    /// Output head placed on the GPU.
    pub output_on_gpu: bool,
    /// Bytes resident in VRAM, runtime overhead included.
    pub vram_bytes: u64,
    /// Bytes resident in system RAM.
    pub ram_bytes: u64,
    /// Blocks (counted from the first) whose experts stay in RAM while the rest of the block
    /// runs on the GPU: llama.cpp's `--fit` overflow, or every block with `moe_cache`.
    pub host_expert_blocks: u32,
    /// GPU expert cache bytes (`moe_cache`), or the expert bytes the Strata engine keeps on
    /// the GPU (`--vram-experts-gb`); 0 without either.
    pub moe_cache_bytes: u64,
}

impl MemoryEstimate {
    /// Whether every block runs on the GPU.
    pub fn fully_offloaded(&self) -> bool {
        self.gpu_layers == self.total_layers && self.output_on_gpu
    }

    /// Admission check (ALK-SP-0004.R3): both pools must fit the given fraction of what is free.
    pub fn fits(&self, free_ram_bytes: u64, free_vram_bytes: u64, fraction: f64) -> bool {
        self.fits_split(free_ram_bytes, free_vram_bytes, fraction, fraction)
    }

    /// [`Self::fits`] with separate shares for RAM and VRAM.
    pub fn fits_split(
        &self,
        free_ram_bytes: u64,
        free_vram_bytes: u64,
        ram_fraction: f64,
        vram_fraction: f64,
    ) -> bool {
        let cap = |free: u64, f: f64| (free as f64 * f) as u64;
        self.ram_bytes <= cap(free_ram_bytes, ram_fraction)
            && self.vram_bytes <= cap(free_vram_bytes, vram_fraction)
    }
}

/// KV cache bytes of one block that has a cache, for `cfg`. Blocks without one (recurrent
/// blocks, encoder-only models) are skipped by [`ModelProfile::has_kv`] in [`estimate`].
pub fn kv_bytes_per_layer(p: &ModelProfile, cfg: &EstimateConfig) -> u64 {
    // llama.cpp rounds each sequence's cache up to a multiple of 256 cells (measured on
    // b11669, docs/research/memory-estimator-calibration.md).
    let cells = cfg
        .context_length
        .div_ceil(KV_CELL_PAD)
        .saturating_mul(KV_CELL_PAD)
        .saturating_mul(u64::from(cfg.num_parallel.max(1)));
    let per_cell_bits = p.head_count_kv as f64
        * (p.key_length as f64 * cfg.cache_type_k.bits_per_element()
            + p.value_length as f64 * cfg.cache_type_v.bits_per_element());
    (cells as f64 * per_cell_bits / 8.0).ceil() as u64
}

/// Cache bytes of block `i`: its KV cache, or the recurrent state of a block without
/// attention, or 0.
fn state_bytes(p: &ModelProfile, cfg: &EstimateConfig, i: usize, kv_layer: u64) -> u64 {
    if p.has_kv(i) && p.is_swa(i) {
        swa_kv_bytes(p, cfg, kv_layer)
    } else if p.has_kv(i) {
        kv_layer
    } else if p.has_recurrent_state(i) {
        p.recurrent_state_bytes
            .saturating_mul(u64::from(cfg.num_parallel.max(1)))
    } else {
        0
    }
}

/// KV bytes of one sliding-window block: `window * slots + ubatch` cells (padded), never more
/// than a full block's cache.
fn swa_kv_bytes(p: &ModelProfile, cfg: &EstimateConfig, kv_layer: u64) -> u64 {
    let slots = u64::from(cfg.num_parallel.max(1));
    let full = cfg
        .context_length
        .div_ceil(KV_CELL_PAD)
        .saturating_mul(KV_CELL_PAD)
        .saturating_mul(slots);
    let swa = (p.swa_window.saturating_mul(slots) + u64::from(cfg.batch_size.max(1)))
        .div_ceil(KV_CELL_PAD)
        .saturating_mul(KV_CELL_PAD);
    if full == 0 || swa >= full {
        return kv_layer;
    }
    (kv_layer as f64 * swa as f64 / full as f64).ceil() as u64
}

/// Compute graph bytes: activations, logits, and the attention scores without flash attention.
pub fn compute_buffer_bytes(p: &ModelProfile, cfg: &EstimateConfig) -> u64 {
    let mut ub = u64::from(cfg.batch_size.max(1));
    let cells = cfg
        .context_length
        .saturating_mul(u64::from(cfg.num_parallel.max(1)));
    // F32 activations: a few embedding-wide tensors per token, plus one logits row per slot
    // (llama-server only materialises logits for the sampled positions).
    // Encoder-only models see a whole sequence in one micro-batch (llama-server raises the
    // batch to the context length for embeddings) and keep every layer's intermediate
    // tensors of the full sequence alive: measured on nomic-bert as 76 bytes per token and
    // embedding column (19 F32), against 16 for decoders.
    let width_factor = if p.causal {
        4
    } else {
        ub = ub.max(cfg.context_length);
        19
    };
    let activations = 4 * ub * width_factor * p.embedding_length
        + 4 * p.vocab_size * u64::from(cfg.num_parallel.max(1));
    let scores = if cfg.flash_attention {
        0
    } else {
        4 * ub * cells * p.head_count
    };
    (activations + scores).max(32 * MIB)
}

/// Estimates RAM and VRAM for `profile` under `cfg`.
pub fn estimate(p: &ModelProfile, cfg: &EstimateConfig) -> MemoryEstimate {
    let n = p.block_count as usize;
    let kv_layer = kv_bytes_per_layer(p, cfg);
    let state: Vec<u64> = (0..n).map(|i| state_bytes(p, cfg, i, kv_layer)).collect();
    let compute = compute_buffer_bytes(p, cfg);
    let mmproj = cfg
        .mmproj_bytes
        .map_or(0, |b| b.saturating_add(MMPROJ_GRAPH_BYTES));
    let budget = (cfg.free_vram_bytes as f64 * cfg.vram_fraction.clamp(0.0, 1.0)) as u64;
    // The drafter's context runs where the model runs: its own graph and buffers.
    let draft = if cfg.draft {
        DRAFT_CONTEXT_BYTES.saturating_add(compute)
    } else {
        0
    };
    // `moe_cache` keeps every expert in RAM; it means nothing for a dense model.
    let moe_cache = cfg.moe_cache.filter(|_| p.is_moe());
    let all_host = if moe_cache.is_some() { n } else { 0 };

    // Fixed GPU cost once anything runs there; a mmproj lives on the GPU when one exists.
    let fixed_gpu = GPU_RUNTIME_OVERHEAD_BYTES
        .saturating_add(compute)
        .saturating_add(mmproj)
        .saturating_add(draft);
    let out_cost = p.output_weight_bytes.saturating_add(p.output_tied_bytes);

    let (gpu_blocks, output_on_gpu, host_experts) = match cfg.gpu_layers {
        GpuLayers::None => (0usize, false, 0usize),
        GpuLayers::All => (n, true, all_host),
        GpuLayers::Count(c) => {
            let c = (c as usize).min(n);
            (c, c > 0, all_host)
        }
        GpuLayers::Auto => {
            if budget < fixed_gpu.saturating_add(out_cost) || n == 0 {
                (0, false, 0)
            } else {
                auto_placement(p, &state, budget - fixed_gpu - out_cost, all_host)
            }
        }
    };

    let first_gpu = n - gpu_blocks;
    let (mut gpu_weights, mut cpu_block_weights) = (0u64, 0u64);
    for i in 0..n {
        let w = p.block_weight_bytes[i];
        if i < first_gpu {
            cpu_block_weights = cpu_block_weights.saturating_add(w);
        } else if i < host_experts {
            let e = p.expert_bytes(i).min(w);
            cpu_block_weights = cpu_block_weights.saturating_add(e);
            gpu_weights = gpu_weights.saturating_add(w - e);
        } else {
            gpu_weights = gpu_weights.saturating_add(w);
        }
    }
    let output_gpu = if output_on_gpu { out_cost } else { 0 };
    let output_cpu = if output_on_gpu {
        0
    } else {
        p.output_weight_bytes
    };

    let on_gpu = gpu_blocks > 0 || output_on_gpu;
    let gpu_kv = state[first_gpu..]
        .iter()
        .fold(0u64, |a, &b| a.saturating_add(b));
    let cpu_kv = state[..first_gpu]
        .iter()
        .fold(0u64, |a, &b| a.saturating_add(b));

    let mut vram = if on_gpu {
        gpu_weights
            .saturating_add(output_gpu)
            .saturating_add(gpu_kv)
            .saturating_add(fixed_gpu)
    } else {
        0
    };
    let moe_cache_bytes = match moe_cache {
        Some(_) if !on_gpu => 0,
        Some(MoeCache::Bytes(b)) => b,
        Some(MoeCache::Auto) => budget.saturating_sub(vram),
        None => 0,
    };
    vram = vram.saturating_add(moe_cache_bytes);
    // The input embedding is always CPU resident; with no GPU the compute graph is too.
    let mut ram = p
        .input_weight_bytes
        .saturating_add(cpu_block_weights)
        .saturating_add(output_cpu)
        .saturating_add(cpu_kv);
    if !on_gpu {
        ram = ram.saturating_add(compute).saturating_add(mmproj);
    } else if gpu_blocks < n || host_experts > 0 {
        // Partial offload keeps a (smaller) host-side graph for what runs on the CPU.
        ram = ram.saturating_add(compute / 2);
    }

    MemoryEstimate {
        weights_bytes: p.weights_bytes(),
        kv_bytes: gpu_kv.saturating_add(cpu_kv),
        compute_bytes: compute,
        mmproj_bytes: mmproj,
        total_layers: p.block_count,
        gpu_layers: gpu_blocks as u32,
        output_on_gpu,
        vram_bytes: vram,
        ram_bytes: ram,
        host_expert_blocks: if on_gpu {
            host_experts.min(n) as u32
        } else {
            0
        },
        moe_cache_bytes,
    }
}

/// Automatic placement in `left` bytes of VRAM (budget after the fixed cost and the output
/// head): `(gpu blocks, output on GPU, blocks whose experts stay in RAM)`.
///
/// Order of preference, as llama.cpp's `--fit`: the whole model; then, for a MoE model, every
/// block on the GPU with the experts of the first blocks in RAM (as few as needed; all of
/// them when `host_experts` already says so, the `moe_cache` case); then whole blocks from
/// the last one.
fn auto_placement(
    p: &ModelProfile,
    state: &[u64],
    left: u64,
    host_experts: usize,
) -> (usize, bool, usize) {
    let n = state.len();
    let gpu_cost = |i: usize, host: usize| {
        let w = p.block_weight_bytes[i];
        let w = if i < host {
            w - p.expert_bytes(i).min(w)
        } else {
            w
        };
        w.saturating_add(state[i])
    };
    let total = |host: usize| (0..n).fold(0u64, |a, i| a.saturating_add(gpu_cost(i, host)));
    if total(host_experts) <= left {
        return (n, true, host_experts);
    }
    if p.is_moe() && host_experts < n && total(n) <= left {
        // The smallest prefix of blocks whose experts must leave the GPU.
        let mut need = total(host_experts);
        for k in host_experts..n {
            need = need.saturating_sub(p.expert_bytes(k).min(p.block_weight_bytes[k]));
            if need <= left {
                return (n, true, k + 1);
            }
        }
        return (n, true, n);
    }
    let mut left = left;
    let mut count = 0usize;
    for i in (0..n).rev() {
        let cost = gpu_cost(i, host_experts);
        if cost > left {
            break;
        }
        left -= cost;
        count += 1;
    }
    (count, count > 0, host_experts)
}

/// ggml engines that carry no GGUF architecture metadata the estimator can read: the memory
/// of a model is its weights file plus a documented overhead (ALK-US-0100).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GgmlWorkload {
    /// whisper.cpp speech to text.
    Whisper,
    /// stable-diffusion.cpp image generation at the default 512 x 512 / 1024 x 1024 sizes.
    Image,
    /// stable-diffusion.cpp video generation (frames multiply the latent and the compute graph).
    Video,
}

impl GgmlWorkload {
    /// `(numerator, denominator, fixed bytes)` of `extra = weights * n / d + fixed`.
    ///
    /// * whisper: `1.3 * weights + 200 MiB`, fitted to the memory table of the whisper.cpp
    ///   README (tiny 273 MB, base 388, small 852, medium 2.1 GB, large 3.9 GB for models of
    ///   75, 142, 466, 1500 and 2900 MB: within 12% everywhere);
    /// * image: `1.15 * weights + 1 GiB` for the graph and latents at the default size;
    /// * video: `1.15 * weights + 3 GiB`.
    ///
    /// Resolution and frame count change the diffusion graph a lot; these are floors for the
    /// defaults, and the measured process VRAM raises the charge after load.
    const fn overhead(self) -> (u64, u64, u64) {
        match self {
            Self::Whisper => (3, 10, 200 * MIB),
            Self::Image => (15, 100, 1024 * MIB),
            Self::Video => (15, 100, 3 * 1024 * MIB),
        }
    }
}

/// Host-side memory of a GPU-resident ggml engine process (staging buffers, runtime).
const GGML_HOST_BYTES_ON_GPU: u64 = 256 * MIB;

/// Estimates a ggml engine model from its weights file size: `weights + overhead` in VRAM
/// when the engine runs on a GPU build (plus the fixed CUDA/Vulkan context cost and a small
/// host footprint), the same total in RAM otherwise.
pub fn estimate_ggml(workload: GgmlWorkload, weights_bytes: u64, on_gpu: bool) -> MemoryEstimate {
    let (n, d, fixed) = workload.overhead();
    let extra = weights_bytes.saturating_mul(n) / d + fixed;
    let total = weights_bytes.saturating_add(extra);
    let (vram, ram) = if on_gpu {
        (
            total.saturating_add(GPU_RUNTIME_OVERHEAD_BYTES),
            GGML_HOST_BYTES_ON_GPU,
        )
    } else {
        (0, total)
    };
    MemoryEstimate {
        weights_bytes,
        kv_bytes: 0,
        compute_bytes: extra,
        mmproj_bytes: 0,
        total_layers: 0,
        gpu_layers: 0,
        output_on_gpu: on_gpu,
        vram_bytes: vram,
        ram_bytes: ram,
        ..MemoryEstimate::default()
    }
}

/// Convenience: [`ModelProfile::from_gguf`] then [`estimate`].
pub fn estimate_gguf(g: &Gguf, cfg: &EstimateConfig) -> Result<MemoryEstimate, EstimateError> {
    Ok(estimate(&ModelProfile::from_gguf(g)?, cfg))
}
