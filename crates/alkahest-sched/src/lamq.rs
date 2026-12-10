//! Memory estimate for LookAtMyQuant packs served by `lamq` (ALK-US-0164).
//!
//! A pack's `manifest.json` states the bytes that stay resident (`ram_weights_gb`: dense
//! layers, hot experts, routers, head and embedding); everything else (cold experts of split
//! packs, the n-gram tables) is streamed from disk and is not charged. On a GPU the resident
//! weights, the K/V cache of the full-attention layers and the runtime's own workspace live in
//! VRAM; a split pack adds its cold-expert LRU cache in host RAM.
//!
//! Calibration, 2026-12-10, RTX 4000 Ada, 11.4 GB Qwen4 pack (11.354 GB resident), 32k
//! context: 12.2 GiB of VRAM measured, 13.0 GiB with the MTP drafter; this estimate gives
//! 12.8 GiB and 13.2 GiB, a few percent above.

use std::path::Path;

use crate::memory::MemoryEstimate;

const MIB: u64 = 1 << 20;
/// CUDA context, Triton kernels, CUDA graphs and activation buffers next to the weights.
pub const RUNTIME_OVERHEAD_BYTES: u64 = 1024 * MIB;
/// Cold-expert LRU cache of split packs (upstream's default, 256 MB), in host RAM.
pub const COLD_CACHE_BYTES: u64 = 256 * MIB;
/// Headroom on top of the estimate.
pub const HEADROOM: f64 = 1.05;

/// What the scheduler needs to know about a pack.
#[derive(Debug, Clone, PartialEq)]
pub struct LamqProfile {
    /// Resident weight bytes (`manifest.json` `ram_weights_gb`).
    pub resident_bytes: u64,
    /// Bytes of the MTP drafter companion (`mtp/`), 0 without one.
    pub drafter_bytes: u64,
    /// Whether the pack streams cold experts from disk (`*-split` formats).
    pub split: bool,
    /// Layers with full attention, the only ones with a K/V cache that grows with context.
    pub full_attention_layers: u64,
    /// Key/value heads.
    pub num_kv_heads: u64,
    /// Width of one head.
    pub head_dim: u64,
}

impl LamqProfile {
    /// Reads the profile of the snapshot directory `dir`; `None` without a usable
    /// `manifest.json`.
    pub fn from_dir(dir: &Path) -> Option<Self> {
        let read = |name: &str| -> Option<serde_json::Value> {
            serde_json::from_slice(&std::fs::read(dir.join(name)).ok()?).ok()
        };
        let manifest = read("manifest.json")?;
        let config = read("config.json").unwrap_or_default();
        let drafter_bytes = std::fs::read_dir(dir.join("mtp"))
            .map(|entries| {
                entries
                    .flatten()
                    // `metadata` follows the symlinks into the blob store.
                    .filter_map(|e| std::fs::metadata(e.path()).ok())
                    .map(|m| m.len())
                    .sum()
            })
            .unwrap_or(0);
        Self::from_json(&manifest, &config, drafter_bytes)
    }

    /// Builds a profile from a parsed `manifest.json` and `config.json`.
    pub fn from_json(
        manifest: &serde_json::Value,
        config: &serde_json::Value,
        drafter_bytes: u64,
    ) -> Option<Self> {
        let gb = manifest
            .get("ram_weights_gb")
            .and_then(serde_json::Value::as_f64)
            .filter(|g| *g > 0.0)?;
        let split = manifest
            .get("format")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|f| f.ends_with("-split"));
        let text = config.get("text_config").unwrap_or(config);
        let uint = |k: &str| text.get(k).and_then(serde_json::Value::as_u64);
        let full_attention_layers = text
            .get("layer_types")
            .and_then(serde_json::Value::as_array)
            .map(|t| {
                t.iter()
                    .filter(|l| l.as_str() == Some("full_attention"))
                    .count() as u64
            })
            .or_else(|| uint("num_hidden_layers"))
            .unwrap_or(0);
        let heads = uint("num_attention_heads").unwrap_or(0);
        Some(Self {
            resident_bytes: (gb * 1e9) as u64,
            drafter_bytes,
            split,
            full_attention_layers,
            num_kv_heads: uint("num_key_value_heads").unwrap_or(heads),
            head_dim: uint("head_dim").unwrap_or(0),
        })
    }

    /// K/V cache bytes for `tokens` cached tokens (keys and values, 16-bit).
    pub fn kv_bytes(&self, tokens: u64) -> u64 {
        2u64.saturating_mul(self.full_attention_layers)
            .saturating_mul(self.num_kv_heads)
            .saturating_mul(self.head_dim)
            .saturating_mul(2)
            .saturating_mul(tokens)
    }
}

/// Estimate of a `lamq` launch with `context_length` tokens and the drafter when `draft`.
/// `on_gpu` false charges everything to RAM (only reachable through an explicit
/// `gpu_layers = 0`; the engine itself needs a GPU).
pub fn estimate_lamq(
    p: &LamqProfile,
    context_length: u64,
    draft: bool,
    on_gpu: bool,
) -> MemoryEstimate {
    let kv = p.kv_bytes(context_length);
    let weights = p.resident_bytes + if draft { p.drafter_bytes } else { 0 };
    let device = ((weights + kv + RUNTIME_OVERHEAD_BYTES) as f64 * HEADROOM) as u64;
    let host = if p.split { COLD_CACHE_BYTES } else { 0 };
    MemoryEstimate {
        weights_bytes: weights,
        kv_bytes: kv,
        compute_bytes: RUNTIME_OVERHEAD_BYTES,
        mmproj_bytes: 0,
        total_layers: 0,
        gpu_layers: 0,
        output_on_gpu: on_gpu,
        vram_bytes: if on_gpu { device } else { 0 },
        ram_bytes: if on_gpu { host } else { device + host },
        ..MemoryEstimate::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn qwen4() -> (serde_json::Value, serde_json::Value) {
        let mut types = Vec::new();
        for i in 0..40 {
            types.push(if i % 4 == 3 {
                "full_attention"
            } else {
                "linear_attention"
            });
        }
        (
            serde_json::json!({"format": "qwen4-packed-1", "ram_weights_gb": 11.354}),
            serde_json::json!({"text_config": {
                "layer_types": types, "num_key_value_heads": 2, "head_dim": 256,
                "num_attention_heads": 16, "num_hidden_layers": 40
            }}),
        )
    }

    #[test]
    fn whole_pack_matches_the_measured_footprint() {
        let (m, c) = qwen4();
        let p = LamqProfile::from_json(&m, &c, 374_000_000).unwrap();
        assert_eq!(p.full_attention_layers, 10);
        assert!(!p.split);
        // 10 layers x 2 heads x 256 x K+V x 2 bytes = 20 KiB per token.
        assert_eq!(p.kv_bytes(1), 20_480);
        let gib = |b: u64| b as f64 / (1u64 << 30) as f64;
        let plain = estimate_lamq(&p, 32_768, false, true);
        let mtp = estimate_lamq(&p, 32_768, true, true);
        // Measured 12.2 GiB and 13.0 GiB: the estimate stays above and within 15 percent.
        assert!(
            (12.2..12.2 * 1.15).contains(&gib(plain.vram_bytes)),
            "{}",
            gib(plain.vram_bytes)
        );
        assert!(
            (13.0..13.0 * 1.15).contains(&gib(mtp.vram_bytes)),
            "{}",
            gib(mtp.vram_bytes)
        );
        assert_eq!(plain.ram_bytes, 0);
    }

    #[test]
    fn split_packs_keep_their_cold_cache_in_ram() {
        let m = serde_json::json!({"format": "qwen4-packed-1-split", "ram_weights_gb": 2.8977});
        let p = LamqProfile::from_json(&m, &qwen4().1, 0).unwrap();
        assert!(p.split);
        let e = estimate_lamq(&p, 8192, true, true);
        assert_eq!(e.ram_bytes, COLD_CACHE_BYTES);
        assert!(e.vram_bytes < 5 * (1u64 << 30));
    }

    #[test]
    fn manifests_without_resident_size_have_no_profile() {
        assert!(
            LamqProfile::from_json(&serde_json::json!({"format": "x"}), &qwen4().1, 0).is_none()
        );
    }
}
