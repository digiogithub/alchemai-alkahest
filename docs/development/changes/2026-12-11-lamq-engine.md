# LookAtMyQuant packs on the lamq engine

Date: 2026-12-11 (work started 2026-12-10). Story: [[ALK-US-0164]]. Plan:
[[development/plans/ALK-US-0164-lamq-engine]]. Decision: [[development/decisions/0012-lookatmyquant-lamq-engine]].
Spec: [[ALK-SP-0003]] R2. Research and baseline: [[research/lookatmyquant-qwen4-split-rust-engine]].
Commits: `9b0fced` (feature), `935e3fc` (dependency security bump found on the way).

## Why

The product owner asked, after the 2026-12-10 baseline (lamq 40-42 t/s at 12.2 GiB vs llama.cpp
41-42 t/s at 19 GiB), to run LookAtMyQuant packs from Alkahest, on PCs only.

## What changed

- **Format.** `alkahest_gguf::ModelFormat::Lamq` (`lamq` / `LAMQ`); `ModelInfo::derive` maps
  `model_format = "lamq"`; `default_engine()` returns `lamq`.
- **Pull** (`crates/alkahest-hf/src/lamq.rs`): `is_lamq_repo`, `select_pack_files`,
  `supported_format`, `companions_of`, `lamq_config`, `pull_lamq`. Hooked first in
  `pull_hf_with`. New `HfPullError::UnsupportedLamq`, raised after reading only
  `manifest.json`. `safetensors::install_snapshot` takes `Companion`s (repository, pinned
  revision, prefix, files) and a new `Flavour::Lamq`.
- **Engine** (`crates/alkahest-engine/src/lamq.rs`): `LamqEngine`, `EngineId::Lamq`,
  `ApiDialect::LamqOpenAi`, chat only. Selection: `SelectionReason::Lamq`,
  `Platform::lamq_unsupported_reason` (Linux + CUDA, macOS aarch64 + Metal). Family table and
  aliases (`lamq`, `lookatmyquant`).
- **Recipe**: `recipes/lamq.toml` (= `catalog/engines/lamq.toml`), variants `cuda13.0` and
  `metal`, pinned to upstream commit `42cd33945fe88e9908b16f2dfe5f41d025f16cb0`.
  `recipe.rs::is_pinned_git_requirement` lets `check_venv` accept
  `name[extras] @ git+https://host/path@<40 hex>` only. Licence text
  `packaging/licenses/lamq.txt`, NOTICE, THIRD_PARTY_LICENSES. `xtask engines` treats such a
  package as a GitHub upstream, not PyPI.
- **CUDA runtime check** (`alkahest_recipes::check_cuda_runtime`): skipped when the install is
  a Python venv (`pyvenv.cfg`), whose PyTorch wheels ship the runtime. Without it the e2e
  install warned and every launch of a `cuda13.0` venv engine on a host without system CUDA 13
  libraries would have failed with `RuntimeMissing`. vLLM was only fine by luck (system CUDA 12).
- **Memory** (`crates/alkahest-sched/src/lamq.rs`): `LamqProfile`, `estimate_lamq`, used by
  `admission::placement` for the `LamqOpenAi` dialect.
- **Docs**: engines guide (`docs/book/src/guide/engines.md`, section "LookAtMyQuant packs").
- **Dependencies** (separate commit): `serde_json` 1.0.154 -> 1.0.157 (RUSTSEC-2026-0649,
  -0650, -0659, published 2026-12-06), `serde` 1.0.229 (yanked) -> 1.0.230. `cargo deny check`
  was failing on `main` because of them.

## Verification

- New tests: `crates/alkahest-engine/tests/lamq.rs` (7), `crates/alkahest-hf/tests/lamq.rs` (3),
  `alkahest-hf` lib `lamq::tests` (5), `alkahest-sched` lib `lamq::tests` (3),
  `crates/alkahest-recipes/tests/venv.rs` (`git_requirements_must_pin_a_full_commit`,
  `builtin_lamq_recipe_is_pinned_and_follows_the_hardware`),
  `crates/alkahest-recipes/tests/companions.rs`
  (`python_environments_bring_their_own_cuda_runtime`), `selection.rs` agreement test extended.
- Workspace: `cargo fmt --check`, clippy `-D warnings`, nextest 1707 passed / 1 skipped,
  `cargo deny check`, `xtask check-deps`, `catalog-check`, `notice --check`, headless build:
  all pass. `alkahest-strata-bridge::http concurrent_requests_run_one_at_a_time_in_order`
  failed once and passed on rerun (timing-sensitive, unrelated).
- GPU end to end: see the section below.

## GPU end to end (RTX 4000 Ada, isolated store, port 11535)

Run 2026-12-10/11 with the `9b0fced` binary plus the venv CUDA-check fix, in a throwaway
`ALKAHEST_HOME` deleted afterwards (approved by the product owner, agentd #3484).

| Step | Result |
|---|---|
| `alkahest engines install lamq` | `0.7.0-42cd339 (cuda13.0)` venv, 6 s (warm uv cache) |
| `alkahest pull hf.co/shinmegamiboson/Qwen4-35B-A3B-LookAtMyQuant-11.4GB` | 18.8 GB, revision `f9d2eeb9b959`, ~34 min at ~10 MB/s; `ls` shows format `lamq`, quant `stage4_distilled2bit`, `show` engine `lamq` |
| Launch | `lamq serve <snapshot> --device cuda --context 4096 --drafter <snapshot>/mtp ...`; ready after 63 s; scheduler charge ram=0, vram=13.53 GB |
| OpenAI streaming, 3 prompts | TTFT 64 s cold (load + Triton JIT), then 0.85 s; 35.9-55.7 t/s with MTP; `reasoning_content` separated |
| Ollama `/api/chat` | `done_reason: stop`, thinking separated |
| Anthropic `/v1/messages` | `end_turn`, `thinking` block plus text `Four` |
| `/v1/completions` | 400 (chat-only engine) |
| GPU memory while loaded | 12 984 MiB (estimate 12.6 GiB) |
| `alkahest stop` | GPU back to 383 MiB, no engine process left |

### Finding left open

`alkahest ps` showed `27.7 GB  51%/49% CPU/GPU` for a model fully on the GPU. The engine's RSS
is 13.6 GB, of which 11.8 GB is `RssFile` (the mmapped safetensors, reclaimable page cache) and
only 1.7 GB `RssAnon`. The scheduler charges `max(estimate, measured RSS)` as RAM for every
engine (`ResourceSampler::usage` sums `VmRSS`), so file-backed pages are counted as committed
host memory. That is engine-wide accounting, outside this story: recorded as an inbox item.
