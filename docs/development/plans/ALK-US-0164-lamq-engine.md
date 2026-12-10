# Plan: LookAtMyQuant engine (ALK-US-0164)

Status: in progress (started 2026-12-10). Story: [[ALK-US-0164]]. Research and baseline:
[[research/lookatmyquant-qwen4-split-rust-engine]]. Spec: [[ALK-SP-0003]] R2.

## Decisions taken while planning

- Product owner, 2026-12-10: PC only (CUDA on Linux, Metal on macOS); no mobile targets.
- New runtime format `ModelFormat::Lamq` (`alkahest-gguf`). The catalog enum is left alone:
  catalog entries for LAMQ packs are out of scope (catalog safetensors pulls are not supported
  either).
- HF detection: a repository whose root has `manifest.json` and `layer_00_packed.safetensors`,
  and whose `manifest.json` `format` is `qwen4-packed-1` or `qwen4-packed-1-split`. Other
  formats are refused with an error naming the format.
- Download the whole repository root at the pinned revision (minus `README.md`, dotfiles,
  sub-folders), LFS files verified as for safetensors snapshots.
- Companions declared by `manifest.json` are downloaded into the same snapshot so the engine
  never downloads anything: `mtp_repo` (or, for whole `qwen4-packed-1` packs, upstream's default
  MTP repository) into `mtp/`; `ple_table_repo` into `ple/`. Vision tiers are not downloaded and
  the model is not advertised as vision.
- Engine `lamq`: built-in engine id, venv recipe pinned to upstream commit `42cd339`
  (`lookatmyquant[cuda] @ git+https://github.com/ShinMegamiBoson/lookatmyquant.git@<40 hex>`).
  `check_venv` learns exactly this PEP 508 direct-reference form, pinned to a full commit hash.
- Selection: `format == Lamq` selects `lamq` automatically (a LAMQ pack has no other engine);
  platform rule as vLLM's: Linux + CUDA, macOS aarch64 + Metal.
- Settings mapped: `context_length` (`--context`), `draft` / `draft_max`
  (`--drafter <snapshot>/mtp`, `--no-mtp`, `--draft-block-size`), `reasoning_effort`,
  `temperature`, `top_p`, `top_k`, `seed`, `max_tokens`, `kv_cache_type_k` (`--global-kv`:
  `bf16`, `q8_0`, `q4_0`, `host_q8`). Router mode and other flags through `extra_args`.
- Child env: `HF_HUB_OFFLINE=1`, `TRANSFORMERS_OFFLINE=1`, `DO_NOT_TRACK=1`.
- Memory: from `manifest.json` (`ram_weights_gb`) + full-attention KV (bf16, layers with
  `full_attention` type) + 1.5 GiB runtime overhead, on the GPU when the accelerator is a GPU.
- Capabilities: chat only (the lamq server has no `/v1/completions`, embeddings or tokenize).

## Phases

1. Format and detection: `ModelFormat::Lamq`, store derive, default engine, HF pull with
   companions; tests with a mock Hub (`crates/alkahest-hf/tests/lamq.rs`).
2. Engine: `EngineId::Lamq`, family table, recipe `recipes/lamq.toml` + `check_venv`,
   adapter `crates/alkahest-engine/src/lamq.rs`, selection rule; unit tests on arguments and
   selection; spec R2 update and ADR 0012.
3. Memory: `LamqProfile` in `alkahest-sched`; tests.
4. Verification: full workspace checks; opt-in GPU end to end (pull, install, chat) on the
   reference host; change record; story to `in_review`.
