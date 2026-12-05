# ADR 0011: a 1 GiB / 5% VRAM reserve for placement measured by `--fit`, configurable `memory_fraction`

Status: accepted 2026-12-05. The product owner approved it in agentd message #2897, the answer
to the open question in [[0010-gguf-placement-by-llama-cpp-fit]]. This supersedes the
"VRAM share stays at 80%" part of ADR 0010. The rest of ADR 0010 stands.

- Story: [[ALK-US-0156]].
- Requirement: [[ALK-SP-0004]] R3 (memory-aware admission), whose text changes with this ADR.
- Evidence: [[research/strata-p0-spike]] (2026-12-05 addendum): with llama.cpp's own 1 GiB
  margin, Inkling 2 Mini with the DSpark drafter reached 50.2 t/s on a 20 GiB card. Under the 80%
  share, about 4 GB of the card stayed unused and the model ran at 20.4 t/s.

## Context

The 80% share (`memory_fraction`) was a safety margin for estimates that nobody checks. When
llama.cpp places a GGUF model with `--fit`, a dry run measures the real allocation, so most of
that margin is waste. The fraction was also a constant, so an operator could not tune it.

## Decision

- **Fitted placement.** A GGUF model with automatic GPU placement (`gpu_layers` unset) that
  runs on llama.cpp keeps back `max(1 GiB, 5%)` of the VRAM usable for it, instead of 20%.
  Admission uses the same reserve: `fits_split` gets the RAM fraction and the VRAM fraction
  separately. `--fit-target` is the free VRAM minus the usable VRAM, plus the reserve, plus
  1 GiB for a block drafter, and at least 1024 MiB.
- **Everything else** keeps `memory_fraction` for VRAM: an explicit `gpu_layers`, `moe_cache`,
  safetensors on vLLM, and engines that place themselves.
- **RAM** keeps `memory_fraction` everywhere.
- **Configurable.** `[scheduler] memory_fraction` (0.8 by default, in (0, 1]), also settable
  as `ALKAHEST_MEMORY_FRACTION`. Out-of-range or non-numeric values fail when the configuration
  loads.

## Consequences

- On a 20 GiB card, a fitted model may now use about 19 GiB instead of 16 GiB. Experts that
  spilled into RAM come back to the GPU.
- A wrong `--fit` measurement now has less slack. llama.cpp's own default margin is the same
  1 GiB, so this matches upstream practice.
- The admin estimate endpoint uses the same reserve, so the Desktop's "fits" verdict matches
  admission.
- The Desktop Settings screen does not expose `memory_fraction` yet; it is set in the file or
  in the environment.
