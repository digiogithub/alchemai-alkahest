# Plan: Strata stage 2 bridge, phases P1 to P3 (ALK-US-0154)

Status: P1 to P3 done on 2026-12-05 (opt-in Strata engine, GPU end to end passed; see
[[2026-12-05-strata-p3-integration]]). Drafter done with DSpark: Strata 0.1.73 replaced DFlash 2
([[2026-12-05-strata-dspark-drafter-and-vram-recalibration]]). Still open: auto-selection.
Approved by the product owner on 2026-12-05, after ALK-US-0156 (agentd #2893).

Builds on:

- [[0009-strata-class-moe-serving]];
- [[research/strata-engine-protocol-and-bridge-design]], whose phase table in section 7.5 this
  plan follows;
- the measurements in [[research/strata-p0-spike]].

P0 met the threshold for VRAM-limited MoE: Strata generated 1.7 to 2.2 times faster than
llama.cpp with `moe_cache`, and processed prompts 4 times faster. When the model fits, llama.cpp
with the DSpark drafter stays ahead. The [[0010-gguf-placement-by-llama-cpp-fit]] addendum adds
a caveat: `--fit` closed part of the gap, with 35 t/s at about 16 GB.

Because of that caveat, auto-selection (P3) is gated on a re-measurement against `--fit` (see
P3).

## Goal

Alkahest serves Inkling 2 Mini through the Strata engine, without Python:

- `strata-inkling --serve` runs as a supervised subprocess, behind a Rust bridge that speaks
  llama-server-shaped OpenAI HTTP;
- the existing Anthropic and Ollama translators work through it unchanged.

## Phases

### P1: protocol crate (`crates/alkahest-strata`)

Delegated to a subagent in its own worktree.

- Typed `Command` and `Event` types for the line protocol (GEN, BGEN, STOP, BSTOP, QUIT,
  HELLO, STATS, BCO, and INFO, READY, RESUME, IMG, PP, T, DONE, BADM, BT, BDONE, BCOK, ERR).
- Capability gating from INFO and READY, because the engine answers `ERR unsupported key` to a
  key it does not know.
- An async engine client: spawn, readiness, a solo `generate`, cancel that drains to DONE, and
  shutdown with STOP and QUIT, then kill.
- A Rust mock engine binary.

Acceptance:

- unit tests for every verb, including DONE with 8, 9 and 16 fields plus `key=value`;
- the parser never panics;
- client tests against the mock: ready, generate, cancel, ERR, crash, shutdown.

### P2: bridge MVP (`alkahest-strata-bridge` binary)

- Tokenizer: the `tokenizers` crate (Apache-2.0) loading `tokenizer.hf.json`, which the
  engine writes once with `--export-tokenizer`.
- Chat template: `minijinja` (Apache-2.0), with the `{% generation %}` tags stripped and
  `tojson(ensure_ascii=False)`.
- Effort mapping and `finish_prompt`.
- A token-level dialect parser for thinking and text. Tools wait for P4.
- Endpoints:
  - OpenAI `/v1/chat/completions`, streaming and not, shaped like llama-server (with
    `reasoning_content` and `timings`);
  - `/health`, `/v1/models`, `/tokenize`, `/apply-template`.
- STOP on client disconnect, and QUIT on SIGTERM.

Acceptance:

- golden prompt-token tests against Strata's fixtures (`terminal/tests/data/inkling/`);
- HTTP tests against the mock engine;
- a real-engine smoke test behind `ALKAHEST_TEST_GPU=1`.

### P3: Alkahest integration

- `EngineId::Strata`, and an engine adapter that launches the bridge, which in turn launches
  `strata-inkling --serve --native <gguf>`.
- The DFlash 2 drafter goes through the `STRATA_INK_DFLASH2` environment variable, so the
  store layout does not change.
- A recipe: the prebuilt package, verified through the Ed25519 feed signature, the archive
  sha256, the manifest signature and the per-file sha256. libgomp is dropped and the system
  one is used, with a source build as fallback (#2881).
- Catalog: an `engine = "strata"` variant of `unsloth/inkling-2-mini` (UD-Q4_K_XL). Native
  `.strata` packs come later, as a new `ModelFormat`.
- Scheduler: the engine runs exclusively, one process per model. The memory charge is the
  engine's own placement (`--vram-experts-gb` from the budget).

Selection:

- opt-in through the per-model `engine` setting in P3;
- auto-selection only for a MoE model that does not fit in VRAM, and only after a benchmark
  against `--fit` at the same VRAM confirms the gain. That is open question 1 below.

Acceptance:

- `alkahest pull` then `alkahest run` of the Strata variant, end to end on the RTX 4000 Ada;
- the OpenAI, Anthropic and Ollama endpoints answer;
- the tokens per second are recorded against `--fit` and against `moe_cache`.

## Open questions

1. Auto-select Strata for MoE models that do not fit? Measured 2026-12-05 (research
   addendum):
   - at about 15 GB of VRAM, `--fit` is level with Strata (35.1 against 33.2 t/s);
   - at about 10 to 12 GB, Strata is 3x faster (29.0 against 9.5 t/s).

   Recommendation: auto-select Strata only when the estimator leaves more than about half of
   the expert bytes in RAM (`host_expert_blocks / total_layers > 0.5`), and calibrate that
   threshold in P3.

## P3 recipe pins (from the verified feed, sequence 144)

The feed's Ed25519 signature covers these sha256 values; the cuda13 archive was also checked
file by file in P0. The packages are hosted on release tag `v0.2.25`.

| Variant | Archive | Size | sha256 |
|---|---|---|---|
| linux x86_64 `cuda12.9` (driver >= 575.51) | `strata-inkling-0.1.73-linux-x86_64-cuda-cuda12.tar.gz` | 667,986,515 | `3253833b3302480619dea38feefcd236f2cfe2b1bbb3edbae242330b59e1df93` |
| linux x86_64 `cuda13.0` (driver >= 580.65) | `strata-inkling-0.1.73-linux-x86_64-cuda-cuda13.tar.gz` | 467,402,705 | `80ada2c5b61606b2e2d655181b4eabada15b63e38989e840ecd59ba26a1107f4` |
| macOS arm64 `metal` | `strata-inkling-0.1.73-macos-arm64-metal.tar.gz` | 1,073,824 | `7329a34219d9557ba54ea1342b647e29ae6179691ddd4fde2aeb57aba0ad9cd7` |

The archives have no wrapper directory (`strip_components = 0`). The Linux assets set
`exclude = ["libgomp.so.1", "licenses/GPL-3.txt", "licenses/libgomp.txt",
"licenses/libgomp-copyright.txt"]`. The recipe needs `base = "strata"`, which exists once
`EngineId::Strata` does.
