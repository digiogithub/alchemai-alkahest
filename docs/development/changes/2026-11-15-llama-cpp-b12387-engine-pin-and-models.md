# 2026-11-15 llama.cpp b12387, per-version engine choice in the desktop, two new catalog models

Related: [[2026-10-28-llama-cpp-b11970]], [[ADR-0007|0007-fork-engines-and-cuda-native]], [[ALK-SP-0003]], [[ALK-SP-0011]].

## What changed

- **Recipe pin** `catalog/engines/llama-cpp.toml` (and the `recipes/` copy): b11970 to b12387. Every URL,
  sha256 and size comes from the GitHub release assets. Upstream renamed the CUDA 13 build, so the variant
  `cuda13.4` became `cuda13.5`. With several versions installed, the newest is still the default.
- **Desktop model editor**: the Engine chips were a fixed list (`llama-cpp`, `prism-llama-cpp`, `vllm`), so an
  installed build could never be chosen. `engine_choices` (`crates/alkahest-desktop/src/model_settings.rs`) now
  adds one `<id>@<version>` chip per installed build (read from `GET /alkahest/v1/engines` in
  `ModelSettingsView::fetch`), and the new `FieldKind::Engine` accepts `<id>` or `<id>@<version>`. The server
  already resolved that syntax (ADR 0007, `parse_engine_setting`); only the UI refused it.
- **Catalog models**: `mradermacher/deepseek-v4-pro-qwen3.5-9b-heretic` (Q4_K_M, Q5_K_M, Q6_K, Q8_0 + Q8_0 mmproj)
  and `unsloth/qwen3.8-27b` (UD-Q2/Q3/Q4/Q5/Q6/Q8 K_XL + F16 mmproj). Pinned to the HF commits; hashes are the LFS values.
- **Unsloth UD quants** are standard GGUF files with mixed per-tensor types, so no separate engine is needed:
  mainline b12387 reads them. No fork recipe was added.

## Verification

`cargo xtask catalog-check`, `catalog-index --sync-recipes`, fmt, clippy, workspace tests, `cargo deny`,
`cargo xtask check-deps` (output in the session).
