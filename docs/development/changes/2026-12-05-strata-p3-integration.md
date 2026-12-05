# 2026-12-05: Strata engine integrated in Alkahest, GPU end to end (ALK-US-0154 P3)

Plan [[development/plans/ALK-US-0154-strata-bridge-stage-2]], phase P3. Decision
[[0009-strata-class-moe-serving]]. Requirements [[ALK-SP-0003]] R2 and [[ALK-SP-0004]] R3,
whose texts gained the Strata rules. Builds on [[2026-12-05-strata-p2-http-bridge]] (P2b). The
reserve rule comes from [[0011-vram-reserve-for-fitted-placement]].

## What changed

Commits `b306582`, `5c1f3ed` and `1c4f305` were cherry-picked from the P3 subagent worktree, and
`9a7656f` was added after the GPU run.

- `alkahest-strata-bridge`:
  - server-side stop strings (`stop.rs`);
  - the tokenizer is exported once into `<cache>/strata/tokenizers/<digest>` (`--export-from`,
    `export.rs`), never beside the weights.
- `alkahest-engine`:
  - `EngineId::Strata` and `StrataEngine` (`strata.rs`). It launches
    `alkahest __strata-bridge ... -- --native <gguf> --max-context --parallel 1
    [--vram-experts-gb] [--vram-reserve-mib]`.
  - `LaunchRequest::{vram_experts_bytes, weights_digest}`.
  - Selection never picks Strata automatically.
- `alkahest-recipes`, `recipes/strata.toml`, `catalog/engines/strata.toml`: the pinned 0.1.73
  packages (cuda12, cuda13, metal). The bundled libgomp and its GPL texts are excluded, and the
  system libgomp is used (#2881). Licence text: `packaging/licenses/strata.txt`.
- Catalog: variant `ud-q4_k_xl-strata` of `unsloth/inkling-2-mini`, with `engine = "strata"`.
  It shares the GGUF blob with `ud-q4_k_xl`. The catalog schema gained `exclude`.
- `alkahest-sched`:
  - `strata.rs`: VRAM = trunk + 1.025 x cap + 2.71 GB; the cap is fitted to the budget;
  - RAM = every weight + 1 GiB + host K/V (fix `9a7656f`, see below);
  - `admission::{strata_estimate, strata_experts_arg, strata_reserve_mib}`.
- Merge fix: `admission::fitted()` is now limited to the llama.cpp family. Strata, whisper.cpp
  and stable-diffusion.cpp keep `memory_fraction` and get no `--fit` reserve. The test
  `strata_places_experts_within_the_budget` asserts it.
- Docs: guide `engines.md` (Strata section and its RAM need), `models.md`.

## GPU end to end (RTX 4000 SFF Ada, 20 GiB, isolated server on port 11535)

- `alkahest engines install strata` installed 0.1.73 (cuda13.0) without `libgomp.so.1`.
- `alkahest pull alkahest/unsloth/inkling-2-mini:ud-q4_k_xl-strata` finished at once, because
  the blob was shared.
- First request:
  - plan: `--vram-experts-gb 11.96 --vram-reserve-mib 4006`, context 131072;
  - the engine was ready in 37 s.
- Endpoints:
  - OpenAI `/v1/chat/completions` with `stop:["4"]` returned `"1 2 3 "` with `finish_reason`
    stop and `reasoning_content`;
  - streaming sent 29 content chunks, then `[DONE]`;
  - Anthropic `/v1/messages` returned a thinking block and the text `51`;
  - Ollama `/api/chat` returned `pong`, with `thinking`.
- Speed: 35.7 t/s (64 tokens) and 36.1 t/s (553 tokens). Prompt: 125 t/s.
- Memory:
  - VRAM about 16.0 GB, against 16.03 GB estimated;
  - RAM 20.4 GB measured: 15.9 GB `RssShmem` (pinned experts) plus 4.55 GB anonymous.
- The first run charged 7.1 GB of RAM, because the estimate counted only the experts that did
  not fit in VRAM. Strata pins all of them, so the RAM charge now covers every weight: 20.9 GB,
  confirmed by a second run.

## Verification

- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`,
  `cargo xtask check-deps` and the headless build pass.
- `cargo nextest run --workspace --locked`: 1673 passed, 1 skipped (before `9a7656f`). After
  it, `alkahest-sched`: 98 passed.
- `cargo deny check`: bans, licences and sources pass. Advisories fail with the same 6 known
  ones ([[ALK-US-0155]]).

## Open

- The DFlash 2 drafter through `STRATA_INK_DFLASH2` is not wired yet.
- engines-check cannot follow the signed Strata feed: [[ALK-US-0158]] (triage).
- Auto-selection stays off. The calibration threshold is open question 1 of the plan.
