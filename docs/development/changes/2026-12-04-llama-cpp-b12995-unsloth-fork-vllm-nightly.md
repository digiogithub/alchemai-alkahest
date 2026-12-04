# 2026-12-04 llama.cpp b12995, Unsloth llama.cpp fork, vLLM nightly fork, `engines-bump`

Implements [[ALK-US-0147]], [[ALK-US-0148]] and the recipe and parser part of [[ALK-US-0149]].
Research: [[research/inkling-2-mini-strata-harness-adapters]], [[research/strata-engine-protocol-and-bridge-design]].
Builds on [[2026-11-15-llama-cpp-b12387-engine-pin-and-models]] and [[0007-fork-engines-and-cuda-native]].

## What changed

- **`cargo xtask engines-bump <id> [<tag>]`** (`xtask/src/engines_bump.rs`, `bump_text`, `release_assets`):
  rewrites a GitHub-pinned recipe in `catalog/engines/` to a new tag; replaces the tag everywhere except in
  `sha256` lines (hex digests can contain the tag's characters) and sets `sha256` and `size` from the release's
  `digest` and `size`. A missing asset aborts without writing. Without `<tag>`, the newest release of the family.
- **`llama-cpp` b12387 -> b12995** (2026-12-04, commit e86f02bcd; the last upstream release on that day, as the
  product owner asked). Contains `inkling2_loop` (#32694), the NVFP4 looped-pass fix (#32704) and DSpark
  (#32218, merged as 33aeb17, ancestor of b12995). Every variant moved; no asset was renamed. The fixture
  catalog of the tests moved too (the newest version of an id wins, so the API test followed it).
- **New fork `llama-cpp-unsloth`** at `b12966-mix-e49c75f` (commit 1ab70f0): Unsloth's prebuilds with the earlier
  looped inkling2 layout, both DSpark drafter layouts, `--moe-cache-mib auto`, faster CUDA MoE prefill. Variants
  cpu, cuda12.8 and cuda13.3 (portable bundles with the CUDA runtime), vulkan, metal. ROCm bundles exist per GPU
  family and are left out until the variant picker can choose by GPU family. Licence MIT
  (`packaging/licenses/llama-cpp-unsloth.txt`).
- **New fork `vllm-nightly`** (`base = "vllm"`) at vLLM commit b976fff (wheel `0.34.0rc1.dev1141+gb976fff86` from
  `https://wheels.vllm.ai/<commit>`), the nightly of the Inkling pi-adapted evaluations. A fork, not a second
  `vllm.toml` version, because the catalog refuses two files with one id and the nightly has Linux wheels only:
  the default `vllm` 0.11.0 keeps its macOS variant. Recipe versions cannot contain `+`, so the version spells
  it `-gb976fff86`.
- **vLLM adapter**: `tool_call_parser` maps `inkling*` model types to `inkling`; new `reasoning_parser` adds
  `--reasoning-parser inkling` for them (`crates/alkahest-engine/src/vllm.rs`).

## Findings recorded here

- Mainline b12995 `llama-server` already has `--spec-type ... draft-dspark, draft-dflash2 ...`, `--lora`,
  `--lora-scaled`, `--moe-cache-mib N` and `--moe-cache-cpu-share F` (a VRAM cache for CPU-resident MoE experts,
  with the CPU computing part of the misses: the core of Strata's technique). The Unsloth fork adds
  `--moe-cache-mib auto`.

## Verification

- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`: clean.
- `cargo nextest run --workspace --locked`: 1513 passed, 1 skipped.
- `cargo xtask check-deps`, headless build, `cargo xtask catalog-check`, `cargo xtask notice --check`: OK.
- `cargo deny check`: licenses, bans, sources ok; advisories fails on RUSTSEC-2026-0543 (chrono), -0486
  (xattr), -0592 (url), present before this change (Cargo.lock untouched).
- Real download of `llama-b12995-bin-ubuntu-x64.tar.gz` and the Unsloth `linux-x64-cpu` bundle: SHA-256 matches
  the recipes, `llama-server --version` runs (build 12995 e86f02bcd; Unsloth build 12966 8c5da94e7).
