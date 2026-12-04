# MoE expert cache settings (Strata stage 1) and ADR 0009

Date: 2026-12-04. Item: [[ALK-US-0154]]. Decision: [[development/decisions/0009-strata-class-moe-serving]].

## What changed

- `crates/alkahest-store/src/overlay.rs`: `ModelSettings` has two new fields:
  - `moe_cache`, a size in MiB or `auto`, also accepted as `moe_cache_mib`;
  - `moe_cache_cpu_share`, from 0 to 1.
  Both are validated in `set_key` and cleared in `unset_key`.
- `crates/alkahest-engine/src/llama_cpp.rs`: `moe_cache_args` passes
  `--cpu-moe --moe-cache-mib <v> [--moe-cache-cpu-share <f>]`, on GPU accelerators only.
  CPU-only builds already rewrite the accelerator to CPU, so they get none of these flags.
- `docs/book/src/guide/models.md`: both settings are now in the settings table.
- `docs/development/decisions/0009-strata-class-moe-serving.md`: the decision is staged. The
  llama.cpp expert cache is stage 1; the `alkahest-strata-bridge` Rust binary over the
  `--serve` stdio protocol is stage 2. Porting the kernels to a llama.cpp fork is rejected.
  Three questions remain open for the product owner.

## Known limit

The scheduler still counts experts as GPU-resident. With `moe_cache` it therefore reserves
more VRAM than the model uses. The settings stay opt-in until the estimator learns this layout.

## Verification

- `cargo fmt --all --check`: OK.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: OK.
- `cargo nextest run --workspace --locked`: 1522 passed, 1 skipped.
- Headless build: OK.
- New test: `llama_cpp::moe_cache_keeps_experts_on_the_host_with_a_gpu_cache`. Overlay
  assertions were added to the settings unit test.
- Not measured on a real GPU yet.
