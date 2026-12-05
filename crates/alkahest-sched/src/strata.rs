//! Memory charge and expert placement for the Strata engine (ALK-US-0154, ADR 0009).
//!
//! Strata places a MoE model itself: the *trunk* (every non-expert weight: attention, norms,
//! shared experts, the input embedding and the output head) always goes to the GPU, and
//! `--vram-experts-gb` caps how many expert bytes join it; the rest of the experts stay in
//! host RAM. Alkahest therefore does not pick layers for Strata; it picks the expert cap so
//! the whole process fits the VRAM budget it grants the model (`usable VRAM * memory
//! fraction`, as for llama.cpp), and charges what that placement uses.
//!
//! # Model, from two measured points
//!
//! Inkling 2 Mini UD-Q4_K_XL on an RTX 4000 SFF Ada at 8k context with Strata's automatic fp8
//! K/V cache (docs/research/strata-p0-spike.md, addendum of 2026-12-05), the process peaks at
//! about 14.2 GB with `--vram-experts-gb 8` and about 10.1 GB with `--vram-experts-gb 4`. The
//! trunk *in the file* is 1.82 GB (17.62 GB of weights, 15.80 GB of experts); the engine widens
//! it to 3.29 GB on the card. A straight line through both points, in file bytes, gives
//!
//! ```text
//! VRAM = file trunk + 1.025 * expert cap + 4.18 GB
//! ```
//!
//! The first calibration used the engine's 3.29 GB trunk with the file's 1.82 GB and charged
//! about 1.5 GB too little; re-measured end to end on 2026-12-05 (cap 10.68 at 131,072 context:
//! 16,286 MiB used against 16,165 MiB charged).
//!
//! The slope ([`EXPERT_VRAM_NUM`] / [`EXPERT_VRAM_DEN`]) is a little above 1 because the cap
//! counts whole experts per layer and each resident expert carries some bookkeeping. The
//! intercept ([`VRAM_OVERHEAD_BYTES`]) is the trunk widening, the CUDA context, cuBLAS
//! workspace, the runner and the GPU share of the K/V cache. The expert cap is then
//!
//! ```text
//! cap = clamp((budget - file trunk - 4.18 GB) / 1.025, 0, all expert bytes)
//! ```
//!
//! passed in decimal GB with two decimals, rounded down (0 keeps every expert in RAM). Strata
//! grows its K/V cache into whatever VRAM is free and maps the rest into host RAM, so the
//! scheduler also passes `--vram-reserve-mib` (free VRAM minus the charge) to keep it inside the
//! charge.
//!
//! RAM is charged for every weight, whatever the cap: the engine keeps the whole expert set in
//! pinned (shared, unswappable) host memory and uploads the capped part from there. Measured
//! end to end on 2026-12-05 with `--vram-experts-gb 11.96` at 131,072 context: 15.9 GB of
//! `RssShmem` (14.34 GB of experts plus staging) and 4.55 GB anonymous, 20.4 GB in all, against
//! 20.9 GB charged. On top of the weights come a fixed host overhead ([`HOST_OVERHEAD_BYTES`]:
//! the engine process and the bridge in front of it) and the K/V cache of the whole context in
//! host RAM ([`HOST_KV_BYTES_PER_TOKEN`], measured: 1,802.6 MiB for 111,872 host tokens), an
//! upper bound since part of it stays on the GPU.
//!
//! The constants are Inkling's, the only model `strata-inkling` serves; a future Strata model
//! family gets its own calibration.

use crate::memory::ModelProfile;

/// VRAM a forced DSpark drafter takes on top of the placement (ALK-US-0154): measured
/// 2026-12-05 on Inkling 2 Mini with the 0.4 GB `_Old` Q8_0 drafter at 131,072 context, the
/// process grew about 1.3 GB (weights, about 440 MiB of state and wider work buffers).
pub const DRAFT_VRAM_BYTES: u64 = 1_300_000_000;
/// Numerator of the VRAM used per expert byte placed on the GPU (1.025).
pub const EXPERT_VRAM_NUM: u64 = 1025;
/// Denominator of the VRAM used per expert byte placed on the GPU.
pub const EXPERT_VRAM_DEN: u64 = 1000;
/// VRAM besides the file's trunk and the experts: the engine's wider copy of the trunk
/// (1.47 GB more), runtime, runner and the GPU K/V share (2.71 GB): 4.18 GB.
pub const VRAM_OVERHEAD_BYTES: u64 = 4_180_000_000;
/// Host RAM of the engine process besides the experts and the K/V cache.
pub const HOST_OVERHEAD_BYTES: u64 = 1 << 30;
/// Host RAM of one token of K/V cache (fp8), measured on Inkling 2 Mini.
pub const HOST_KV_BYTES_PER_TOKEN: u64 = 16_896;
/// Granularity of `--vram-experts-gb` (two decimals of a decimal GB).
const CENTI_GB: u64 = 10_000_000;

/// Where Strata will put a model and what it costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrataPlacement {
    /// Non-expert weight bytes (always on the GPU when there is one).
    pub trunk_bytes: u64,
    /// Every expert weight byte.
    pub expert_bytes: u64,
    /// Expert bytes placed on the GPU.
    pub gpu_expert_bytes: u64,
    /// VRAM charged.
    pub vram_bytes: u64,
    /// RAM charged.
    pub ram_bytes: u64,
    /// Host K/V cache bytes charged (part of `ram_bytes`).
    pub host_kv_bytes: u64,
}

impl StrataPlacement {
    /// The `--vram-experts-gb` value in bytes; see [`experts_arg_bytes`].
    pub fn experts_arg_bytes(&self) -> u64 {
        experts_arg_bytes(self.gpu_expert_bytes, self.expert_bytes)
    }
}

/// The `--vram-experts-gb` value in bytes for `gpu_expert_bytes` placed out of
/// `expert_bytes`: the placed experts, or every expert rounded up to the flag's granularity
/// when all of them fit, so rounding never leaves one behind.
pub fn experts_arg_bytes(gpu_expert_bytes: u64, expert_bytes: u64) -> u64 {
    if gpu_expert_bytes >= expert_bytes {
        expert_bytes.div_ceil(CENTI_GB) * CENTI_GB
    } else {
        gpu_expert_bytes
    }
}

/// Places `profile` for Strata within `budget` bytes of VRAM at `context` tokens.
///
/// `cap_override` (the `moe_cache` setting in bytes) replaces the computed cap, still clamped
/// to the model's experts. Without a GPU (`on_gpu` false) everything is charged to RAM.
pub fn placement(
    profile: &ModelProfile,
    budget: u64,
    context: u64,
    cap_override: Option<u64>,
    on_gpu: bool,
) -> StrataPlacement {
    let expert_bytes = profile
        .block_expert_bytes
        .iter()
        .fold(0u64, |a, &b| a.saturating_add(b));
    let trunk_bytes = profile.weights_bytes().saturating_sub(expert_bytes);
    let host_kv_bytes = context.saturating_mul(HOST_KV_BYTES_PER_TOKEN);
    let host_fixed = HOST_OVERHEAD_BYTES.saturating_add(host_kv_bytes);
    // Every weight stays in pinned host memory, on a GPU too (see the module docs).
    let ram_bytes = profile.weights_bytes().saturating_add(host_fixed);
    if !on_gpu {
        return StrataPlacement {
            trunk_bytes,
            expert_bytes,
            gpu_expert_bytes: 0,
            vram_bytes: 0,
            ram_bytes,
            host_kv_bytes,
        };
    }
    let fixed = trunk_bytes.saturating_add(VRAM_OVERHEAD_BYTES);
    let gpu_expert_bytes = cap_override
        .unwrap_or_else(|| {
            let room = u128::from(budget.saturating_sub(fixed));
            let cap = room * u128::from(EXPERT_VRAM_DEN) / u128::from(EXPERT_VRAM_NUM);
            // Whole centi-GB, the flag's resolution, so the charge matches what is passed.
            u64::try_from(cap).unwrap_or(u64::MAX) / CENTI_GB * CENTI_GB
        })
        .min(expert_bytes);
    let expert_vram =
        u128::from(gpu_expert_bytes) * u128::from(EXPERT_VRAM_NUM) / u128::from(EXPERT_VRAM_DEN);
    StrataPlacement {
        trunk_bytes,
        expert_bytes,
        gpu_expert_bytes,
        vram_bytes: fixed.saturating_add(u64::try_from(expert_vram).unwrap_or(u64::MAX)),
        ram_bytes,
        host_kv_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inkling 2 Mini UD-Q4_K_XL as Strata sees it: 3.29 GB of trunk and 14.34 GB of experts
    /// (17.63 GB file), 24 blocks.
    fn inkling() -> ModelProfile {
        // The UD-Q4_K_XL file: 15.80 GB of experts, 1.82 GB of trunk.
        let experts = 15_800_000_016u64 / 24;
        let trunk_blocks = 1_530_000_000u64 / 24;
        ModelProfile {
            block_count: 24,
            head_count: 32,
            head_count_kv: 4,
            embedding_length: 2048,
            key_length: 128,
            value_length: 128,
            vocab_size: 200_058,
            context_train: Some(1 << 20),
            block_weight_bytes: vec![experts + trunk_blocks; 24],
            input_weight_bytes: 200_000_000,
            output_weight_bytes: 90_000_000,
            output_tied_bytes: 0,
            attention_blocks: Vec::new(),
            causal: true,
            recurrent_state_bytes: 0,
            block_expert_bytes: vec![experts; 24],
            swa_window: 0,
            swa_blocks: Vec::new(),
            lazy_weight_bytes: 0,
            mtp_layers: 0,
        }
    }

    const GB: u64 = 1_000_000_000;

    #[test]
    fn measured_points_give_the_measured_caps_and_totals() {
        let p = inkling();
        // ~14.2 GB budget -> cap 8 GB; ~10.1 GB -> cap 4 GB.
        let a = placement(&p, 14_200_000_000, 8192, None, true);
        assert_eq!(a.trunk_bytes, 1_820_000_000);
        assert_eq!(a.gpu_expert_bytes, 8 * GB);
        assert_eq!(a.vram_bytes, 14_200_000_000);
        let b = placement(&p, 10_100_000_000, 8192, None, true);
        assert_eq!(b.gpu_expert_bytes, 4 * GB);
        assert_eq!(b.vram_bytes, 10_100_000_000);
        // RAM: every weight (pinned on the host whatever the cap), the host overhead and the
        // context's K/V.
        assert_eq!(
            b.ram_bytes,
            p.weights_bytes() + HOST_OVERHEAD_BYTES + 8192 * HOST_KV_BYTES_PER_TOKEN
        );
        assert_eq!(a.ram_bytes, b.ram_bytes);
        assert_eq!(b.experts_arg_bytes(), 4 * GB);
    }

    #[test]
    fn cap_is_rounded_down_and_never_exceeds_the_budget() {
        let p = inkling();
        for budget in [7 * GB, 9_876_543_210, 12 * GB, 15_555_555_555] {
            let pl = placement(&p, budget, 8192, None, true);
            assert!(pl.vram_bytes <= budget, "{budget}: {pl:?}");
            assert_eq!(pl.gpu_expert_bytes % CENTI_GB, 0);
        }
    }

    #[test]
    fn small_budget_keeps_every_expert_in_ram() {
        let p = inkling();
        let pl = placement(&p, 5 * GB, 8192, None, true);
        assert_eq!(pl.gpu_expert_bytes, 0);
        assert_eq!(pl.experts_arg_bytes(), 0);
        // Trunk and overhead are charged anyway; admission refuses when they do not fit.
        assert_eq!(pl.vram_bytes, 1_820_000_000 + VRAM_OVERHEAD_BYTES);
        assert!(pl.vram_bytes > 5 * GB);
    }

    #[test]
    fn big_budget_places_every_expert_and_rounds_the_flag_up() {
        let p = inkling();
        let pl = placement(&p, 40 * GB, 8192, None, true);
        assert_eq!(pl.gpu_expert_bytes, pl.expert_bytes);
        assert_eq!(
            pl.ram_bytes,
            p.weights_bytes() + HOST_OVERHEAD_BYTES + 8192 * HOST_KV_BYTES_PER_TOKEN
        );
        assert!(pl.experts_arg_bytes() >= pl.expert_bytes);
        assert_eq!(pl.experts_arg_bytes() % CENTI_GB, 0);
    }

    #[test]
    fn override_and_cpu() {
        let p = inkling();
        let pl = placement(&p, 40 * GB, 4096, Some(2 * GB), true);
        assert_eq!(pl.gpu_expert_bytes, 2 * GB);
        let pl = placement(&p, 40 * GB, 4096, Some(100 * GB), true);
        assert_eq!(pl.gpu_expert_bytes, pl.expert_bytes);
        let cpu = placement(&p, 40 * GB, 4096, None, false);
        assert_eq!(cpu.vram_bytes, 0);
        assert_eq!(cpu.gpu_expert_bytes, 0);
        assert!(cpu.ram_bytes > p.weights_bytes());
    }
}
