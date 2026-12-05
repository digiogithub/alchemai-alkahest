# HF context cap and embedded MTP on by default for Qwen4

Date: 2026-12-05. Items: [[ALK-US-0163]], follow-up of [[ALK-US-0159]] and [[ALK-US-0161]].
Spec: [[ALK-SP-0010]] (R3). Builds on [[2026-12-05-qwen4-support]].

## Why

The product owner made two decisions on the open questions of the Qwen4 work:

- **Embedded MTP on by default in the Qwen4 catalog entry.** With the drafter on, the entry
  generated 46-52 t/s against 41-42 t/s without it.
- **Cap the context taken from the trained length at 32k.** HF pulls ran at the full trained
  context (1M tokens for Qwen4), which cut generation from 41-42 t/s to 11-13 t/s. The scheduler
  default (4096) is too small for current models, so dropping the fallback was rejected.

## What changed

- **HF context cap.** `crates/alkahest-hf/src/recommended.rs`: new constant
  `METADATA_CONTEXT_CAP = 32_768` (exported). `RecommendedParams::with_trained_context` stores
  `min(trained, cap)`. A context the model card recommends is still kept as stated, and a user
  `num_ctx` override still wins.
- **Catalog `draft` and `draft_max`.**
  - `RecommendedLayer` (`crates/alkahest-store/src/overlay.rs`) gains `draft` and `draft_max`,
    and `to_settings` passes them on.
  - `alkahest_catalog::pull::recommended` reads them from a variant's `params`.
  - `params_json` keeps them out of the Ollama `params` layer (`ALKAHEST_ONLY_PARAMS`), because
    they are Alkahest settings, not Ollama options.
- **Qwen4 entry.** Every variant of `catalog/models/unsloth/qwen4-35b-a3b.toml` recommends
  `draft = true, draft_max = 2`, the measured configuration. `catalog/index.toml` is regenerated.
- **Docs.** `guide/models.md` describes the 32k cap. `guide/catalogs.md` describes the
  `draft` / `draft_max` params.
- **Spec.** ALK-SP-0010.R3 states the cap and has a new scenario, "trained context capped".

Models pulled before this change keep their stored recommended layer until they are pulled
again.

## Verification

- **New and updated tests:**
  - `trained_context_is_capped_but_card_advice_is_kept`
  - `draft_is_a_recommended_setting_not_an_ollama_option`
  - `llama31_generation_config_only` and `tests/recommended.rs` (40,960 trained → 32,768)
- **Checks:**
  - `cargo fmt --all --check` and clippy `-D warnings` pass.
  - `cargo nextest run --workspace --locked`: 1686 passed, 1 skipped.
  - `cargo deny check`, `cargo xtask check-deps`, `cargo xtask catalog-check` and the headless
    build pass.
