# ADR 0010: automatic GGUF placement by llama.cpp `--fit`, inside Alkahest's budget

Status: accepted 2026-12-05. The product owner approved ALK-US-0156 as the next block in
agentd message #2893. The VRAM reserve for fitted placement is superseded by
[[0011-vram-reserve-for-fitted-placement]] (`max(1 GiB, 5%)`, configurable `memory_fraction`).

- Story: [[ALK-US-0156]].
- Requirement: [[ALK-SP-0004]] R3 (memory-aware admission). The behaviour is unchanged: the
  estimate still decides admission and eviction.
- Evidence: [[research/strata-p0-spike]], including the 2026-12-05 addendum.
- Related: [[0009-strata-class-moe-serving]].

## Context

For an automatic offload, Alkahest computed `-ngl N` from its own estimator. On Inkling 2 Mini
UD-Q4_K_XL this went wrong in three ways:

1. The experts are stored as NVFP4 (ggml type 40), which the GGUF type table did not know.
   Those tensors counted as 0 bytes, so 17.6 GB of weights looked like 6.2 GB.
2. The estimator assumed flash attention was off, while llama.cpp defaults to `-fa auto`.
   It also gave sliding-window blocks a full-context KV cache, and it ignored the drafter's
   context. At 65k context it planned 20.9 GB where llama.cpp uses about 18 GB.
3. Even with a correct estimate, a fixed `-ngl N` is the wrong shape for a MoE model that does
   not fit. Dropping whole blocks to the CPU ran at 4.9 t/s. Keeping only some experts in RAM
   ran at 35 t/s at a similar VRAM use.

llama.cpp (all installed builds, including the PrismML pin and the MTP fork) has `--fit`. It
measures the real allocation with a dry run. When the whole model does not fit, it keeps the
experts of the first layers in RAM first, and only then whole layers. `--fit-target` sets the
margin it leaves free. It cannot measure a block drafter's context, so it fits without it.

## Decision

- **Placement.** For an automatic offload of a GGUF model on a GPU (`gpu_layers` unset),
  Alkahest passes no `-ngl`. It passes `--fit on --fit-target M` instead, where M is:
  - the device VRAM free now, minus `memory_fraction` (0.8) of the VRAM usable for this model;
  - plus `DRAFT_CONTEXT_BYTES` (1 GiB) when a drafter is loaded;
  - and never less than llama.cpp's own 1024 MiB.

  An explicit `gpu_layers` is passed through as before, without `--fit`. `moe_cache` passes
  `-ngl 999`, because it already decides where the experts go.
- **Estimate.** The estimator still decides admission and eviction, and the charge is raised
  to the measured VRAM after load, as before. It now mirrors `--fit`:
  - unknown tensor types are sized from tensor offsets, and NVFP4 is in the type table;
  - an unset `flash_attention` counts as on;
  - sliding-window blocks keep `window * slots + ubatch` cells;
  - a drafter adds its context;
  - in automatic placement, a MoE model that does not fit keeps the experts of its first
    blocks in RAM before any block leaves the GPU;
  - `moe_cache` keeps every expert in RAM, and its cache is charged in VRAM.
- `moe_cache` (stage 1 of ADR 0009) stays an explicit setting. It is the better choice when
  most of the experts do not fit (12.9 against 9.5 t/s at about 12 GB).

## Consequences

- Inkling with its adapter and drafter at 65k context loads on a 20 GiB card and generates
  20.4 t/s. Before, it was planned at 4.9 t/s and then failed to load.
- Placement now depends on llama.cpp's fit logic, which is upstream code. A build without
  `--fit` would ignore the flag, and current builds all have it.
- `memory_fraction` (0.8, not configurable) leaves about 4 GB of a 20 GiB card unused. With
  llama.cpp's own 1 GiB margin, Inkling reaches 50 t/s on the same card. Lowering the VRAM
  reserve now that `--fit` measures real allocations is an open question for the product
  owner. If it changes, R3's "configured fraction" changes with it.
- The admin estimate endpoint and the Desktop settings cost display use the same rules.
