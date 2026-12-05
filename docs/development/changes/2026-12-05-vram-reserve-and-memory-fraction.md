# 2026-12-05: 1 GiB / 5% VRAM reserve for `--fit` placement, configurable `memory_fraction` (ALK-US-0156)

The decision is [[0011-vram-reserve-for-fitted-placement]], approved in agentd #2897. It
supersedes the reserve part of [[0010-gguf-placement-by-llama-cpp-fit]]. Story [[ALK-US-0156]],
requirement [[ALK-SP-0004]] R3 (text and trace updated in gintrack).

## What changed

- `alkahest-core::config`:
  - `SchedulerConfig::memory_fraction: MemoryFraction`, 0.8 by default;
  - `MemoryFraction` validates (0, 1] when it is parsed from TOML (serde `try_from` f64) and from
    `ALKAHEST_MEMORY_FRACTION`.
- `alkahest-sched::memory`: `MemoryEstimate::fits_split(free_ram, free_vram, ram_fraction,
  vram_fraction)`; `fits` delegates to it with one fraction.
- `alkahest-sched::admission`:
  - `FIT_RESERVE_MIN_BYTES` (1 GiB), `FIT_RESERVE_SHARE` (5%), `fit_vram_fraction(usable)`;
  - `vram_fraction(model, opts, usable)`: the fit fraction for an automatic GGUF offload with a
    profile, `memory_fraction` otherwise;
  - `placement` and `fit_target_mib` use it.
- `alkahest-sched::scheduler`: `memory_fraction` comes from the configuration; `admit` and the
  empty-machine check use `fits_split`.
- `alkahest-api::admin::models`: the estimate endpoint's "fits" verdict uses the same reserve.
- Docs:
  - ADR 0011, and a status line in ADR 0010;
  - guide `models.md` "Automatic GPU placement";
  - the generated configuration reference (`cargo xtask docs-cli`).

## Why

`--fit` measures the real allocation, so the 20% share left about 4 GB of a 20 GiB card unused.
With llama.cpp's own 1 GiB margin, Inkling 2 Mini with its drafter ran at 50.2 t/s, against
20.4 t/s under 80% ([[research/strata-p0-spike]]).

## Verification

- New tests: `admission::fitted_models_keep_back_one_gib_or_five_percent` and
  `config::tests::memory_fraction_is_configurable_and_validated`.
- Updated: `admission::automatic_gpu_layers_offload_what_fits` now expects
  `--fit-target 1229` with 24 GiB free.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`,
  `cargo xtask check-deps` and the headless build pass.
- `cargo nextest run --workspace --locked`: 1642 passed, 1 skipped.
- `cargo deny check` was not rerun: no dependency changed. The known advisories are
  [[ALK-US-0155]].
