# ADR 0009: Strata-class MoE serving, in two stages: llama.cpp expert cache, then a Rust bridge

Status: accepted by the product owner 2026-12-04, including the recommendations to open
questions 1 to 3 (agentd message #2881). Stage 1 is implemented. Stage 2 is gated by the P0
spike: [[research/strata-p0-spike]].

- Story: [[ALK-US-0154]].
- Research: [[research/strata-engine-protocol-and-bridge-design]] and
  [[research/inkling-2-mini-strata-harness-adapters]].
- Related: [[0007-fork-engines-and-cuda-native]] and [[0004-licence-policy-and-notices]].
- Plan: [[plan/alkahest-v1-plan]].

## Context

The product owner (2026-12-04) wants Alkahest to serve models the way Strata
(github.com/Niko1221/Strata, MIT) does, much faster than stock llama.cpp, and without Python.

Strata is a C++ engine (`strata-inkling --serve`) with a Python front. The engine speaks a
token-level stdin/stdout line protocol. The front does tokenization, the chat template,
reasoning effort, tool and thinking parsing, the thinking budget, and the OpenAI/Anthropic
shapes. More than 90% of the speed comes from the engine:

- expert tiers across VRAM, RAM and SSD, with hot-expert promotion;
- the CPU computing expert misses at the same time;
- DFlash 2 block drafting with a governor;
- continuous batching;
- prefix reuse and slot parking.

The front contributes cache friendliness, through byte-stable prompts and slot affinity.

Mainline llama.cpp has since absorbed the two cheapest of these techniques. At b12995, the
release Alkahest pins since 2026-12-04:

- `--moe-cache-mib N` keeps a VRAM cache for MoE experts that live in host memory;
- `--moe-cache-cpu-share F` lets the CPU compute a share of the cache misses instead of
  uploading each expert;
- `--spec-type draft-dspark` / `draft-dflash` / `draft-dflash2` run the block drafters,
  Inkling's DSpark among them.

The `llama-cpp-unsloth` fork adds `--moe-cache-mib auto`, which sizes the cache from the fit.

## Decision

**Stage 1 (done): the llama.cpp path.** Two new per-model settings expose the expert cache:

- `moe_cache`: a size in MiB, or `auto` (which needs `llama-cpp-unsloth`);
- `moe_cache_cpu_share`: 0 to 1.

On a GPU, `moe_cache` turns into `--cpu-moe --moe-cache-mib <v>`, plus
`[--moe-cache-cpu-share <f>]` when the share is set. It is ignored on CPU and on CPU-only
builds. Drafters are already applied automatically ([[ALK-US-0151]]).

This gets the Strata technique that matters most for running large MoE models on small GPUs,
without a new engine. The settings are opt-in until the scheduler estimates VRAM for this
layout. Today it counts the experts as GPU-resident, so it over-reserves.

**Stage 2 (proposed): option A of the research, an `alkahest-strata-bridge` Rust binary.**

- The binary supervises `strata-inkling --serve` over stdio and exposes a
  llama-server-compatible OpenAI HTTP endpoint.
- It is a new engine id, `strata`. It is opt-in and never auto-selected; it is reached
  through the per-model `engine` setting or a catalog entry.
- It ports Strata's Python front for Inkling only (tokenizer, template, effort, dialect
  parsing, thinking budget, prompt stability), with golden token tests against Strata's
  fixtures.
- It follows the eight phases of the research report. P0, the spike, measures tokens per
  second against stage 1 on the same card before any further phase starts.
- The engine is pinned to one exact version per Alkahest release (sha256 plus Ed25519
  signature) and is never auto-updated.

**Rejected: option B,** porting the kernels into a llama.cpp fork. It means several
engineer-months per GPU backend with no guarantee of matching Strata's numbers. Upstream is
already absorbing the cheap techniques, and stage 1 follows it.

## Consequences

- Strata-served models cannot back the decision API: the engine refuses `logprobs` and
  `logit_bias`. The engine capabilities must declare this.
- Bridge upgrades are gated by a protocol conformance test. The wire changed 13 times in 14
  days, always additively.
- A Strata model is GPU-exclusive with a long first load. Keep-alive stays with Alkahest
  (unload sends `QUIT`).

## Questions put to the product owner (answered 2026-12-04: recommendations accepted)

1. **libgomp.** Strata's prebuilt packages bundle libgomp, which is GPL-3.0 with the GCC
   runtime exception. Recommendation: install the prebuilt package without its libgomp and
   use the system one, or build from source with LLVM libomp. Either way, record an
   exception note in [[0004-licence-policy-and-notices]].
2. **Prebuilt or source build.** Recommendation: prebuilt, with pinned sha256 and Ed25519
   verification; source build as the recipe fallback.
3. **Stage 2 go/no-go.** Recommendation: run the P0 spike first, and continue only if Strata
   beats stage 1 by more than 1.5x tokens per second on the reference card.
