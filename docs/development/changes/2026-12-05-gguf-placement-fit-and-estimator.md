# 2026-12-05: GGUF placement through llama.cpp `--fit`, estimator fixes (ALK-US-0156)

The decision is [[0010-gguf-placement-by-llama-cpp-fit]]. Story [[ALK-US-0156]], requirement
[[ALK-SP-0004]] R3. Evidence is in [[research/strata-p0-spike]] (2026-12-05 addendum).

## What changed

- `alkahest-gguf`:
  - `GgmlType::NVFP4` (id 40, 64 elements in 36 bytes).
  - `Gguf::tensor_sizes`: a tensor of an unknown type is sized by the gap to the next tensor.
    `tensor_bytes` and `bytes_by_type` use it.
- `alkahest-sched::memory`:
  - `ModelProfile` gains `block_expert_bytes` (the `*_exps*` tensors), `swa_window` and
    `swa_blocks` (from `attention.sliding_window_pattern`, given as flags or as a period).
  - `EstimateConfig` gains `draft` and `moe_cache` (`MoeCache::{Bytes, Auto}`).
  - `MemoryEstimate` gains `host_expert_blocks` and `moe_cache_bytes`, and derives `Default`.
  - In automatic placement, `auto_placement` tries in this order: the whole model; then, for
    MoE, every block on the GPU with the fewest leading blocks' experts in RAM; then whole
    blocks from the last one.
  - Sliding-window KV: `swa_kv_bytes`.
  - `DRAFT_CONTEXT_BYTES`: 1 GiB plus one compute graph is charged on the GPU for a drafter.
- `alkahest-sched::admission`:
  - `placement` treats an unset flash attention as on, and passes `draft` and `moe_cache`.
  - `launch_gpu_layers` returns the configured value; an automatic policy stays `None`.
  - New `fit_target_mib` computes the margin.
- `alkahest-sched::scheduler`: `admit` returns `(estimate, fit target)`. `load` sets
  `LaunchRequest::fit_target_mib`, and the "loading model" log line reports
  `host_expert_blocks` and `fit_target_mib`.
- `alkahest-engine`:
  - `LaunchRequest::fit_target_mib`.
  - In `LlamaCppEngine::model_args`, an automatic offload on a GPU passes
    `--fit on [--fit-target M]` instead of `-ngl 999`. `moe_cache` passes `-ngl 999`.
- `alkahest-api::admin::models::estimate_document`:
  - takes a `draft` flag, and counts the drafter and the adapters with the projector, as the
    scheduler does;
  - same flash-attention and `moe_cache` rules.
- Docs:
  - Guide `models.md`: the "Automatic GPU placement" section, and a fix for the settings table
    that a blank line had split.
  - Research addendum and ADR 0010.

## Why

Alkahest planned `-ngl 23` for Inkling 2 Mini at 65k context, and the drafter's context then
ran out of memory. The root cause was the NVFP4 experts, which counted as 0 bytes; the other
causes are in the ADR. Delegating the shape of the placement to `--fit` also gives MoE models
expert overflow instead of a layer split: 35 t/s against about 5 t/s.

## Verification

- `cargo fmt --all --check` passes, and so does
  `cargo clippy --workspace --all-targets --locked -- -D warnings`.
- `cargo nextest run --workspace --locked`: 1532 passed, 1 skipped. New tests:
  - `gguf_reader::{nvfp4_has_a_size, unknown_tensor_types_are_sized_by_their_offsets}`;
  - `memory::{expert_tensors_are_counted_per_block, moe_overflow_keeps_the_first_experts_in_ram,
    moe_cache_keeps_every_expert_in_ram_and_caches_the_rest,
    sliding_window_blocks_keep_a_window_of_kv, drafter_context_is_charged_on_the_gpu}`;
  - `admission::fit_target_leaves_the_reserve_and_the_drafter_context`;
  - `llama_cpp::moe_cache_offloads_everything_else`.

  Updated: `automatic_gpu_layers_offload_what_fits`, `cpu_defaults_pass_nothing_optional`,
  `cpu_only_build_never_offloads`, `llama_server_spec_from_request`.
- `cargo xtask check-deps` passes, and so does the headless build.
- `cargo deny check` fails on advisories only. These are the same 6 advisories as without this
  change, already filed as [[ALK-US-0155]].
- Real header: the Inkling UD-Q4_K_XL estimate is 16.9 GB at 8k context, against 16.3 GB
  measured; at 65k context it is 17.8 GB, against about 18 GB measured.
- End to end, through an isolated server with the release binary on an RTX 4000 Ada (20 GiB):
  - model `harness-hub/inkling-2-mini-pi-adapted:ud-q4_k_xl`, with `--lora`, `--mmproj`,
    `-md --spec-type draft-dspark` and `-c 65536`;
  - the plan was `--fit on --fit-target 4954`, with `host_expert_blocks=9` in the estimate;
  - it loaded and generated 256 tokens at 20.4 t/s.
