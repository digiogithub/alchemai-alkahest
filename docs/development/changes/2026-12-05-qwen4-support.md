# Qwen4-35B-A3B support: embedded MTP, split GGUF estimate, catalog entry, reasoning effort

Date: 2026-12-05. Items: [[ALK-US-0159]], [[ALK-US-0160]], [[ALK-US-0161]], [[ALK-US-0162]];
follow-up in triage: [[ALK-US-0163]]. Builds on [[2026-12-05-vram-reserve-and-memory-fraction]] and
[[2026-12-05-strata-dspark-drafter-and-vram-recalibration]].

## Why

Qwen4-35B-A3B was released on 2026-12-04, and Unsloth published GGUFs the same day
(`unsloth/Qwen4-35B-A3B-GGUF`, Apache-2.0). Mainline llama.cpp supports it from PR #33626
(`model: qwen4`, merged 2026-12-03). Our pin `b12995` is 26 commits after that PR, so no
engine recipe had to change. These things did not work:

- **UD selector.** `alkahest pull hf.co/unsloth/Qwen4-35B-A3B-GGUF:UD-Q4_K_XL`, the spelling
  that Unsloth's docs and `llama-server -hf` use, failed. Quant detection drops the `UD-` prefix.
- **MTP sidecar.** The repository's `MTP/mtp-*.gguf` sidecar was listed as a second `Q8_0` variant.
- **Split GGUF memory.** The memory profile of a split GGUF counted only the first shard's
  tensors. Every split model was under-estimated.
- **Engram shard.** Every Qwen4 quant is split into two shards: the weights, then the 20B n-gram
  "engram" table (`per_layer_token_embd.weight`, 11.5 GB at IQ4_NL). llama.cpp's default
  `--lazy-mode auto` reads tensors above 4 GiB from disk on demand. Counting the engram as
  resident weights, which a correct split profile would have done, would put 11.5 GB on the
  output head and onto the GPU.
- **Embedded MTP head.** Shard 1 embeds the MTP head (`qwen4exp.nextn_predict_layers = 1`,
  `blk.40.nextn.*`), and llama.cpp drafts with it through `--spec-type draft-mtp` without `-md`.
  The `draft` setting only worked with a drafter file.
- **Catalog entries.** Catalog entries allowed exactly one weights file, so split models could
  not be curated.
- **Reasoning effort.** Qwen4 has four reasoning efforts (xhigh, high = default, low, off).
  There was no per-model default, and Ollama `think` refused `xhigh`.
- **Reload fingerprint.** Found during the GPU test: the scheduler's load fingerprint left out
  the settings that become llama-server flags (`draft`, `draft_max`, `lora_scale`, `moe_cache`,
  `moe_cache_cpu_share`). Changing them did not reload an idle model.

## What changed

- **HF selection** (`crates/alkahest-hf/src/gguf.rs`, `pull.rs`):
  - `GgufVariant::is_dynamic` / `label` and `strip_dynamic` make `UD-<quant>` (any case, or
    `UD_`) pick the Dynamic variant and store it as `:UD-<quant>`. `:<quant>` keeps working and
    keeps its tag, and the "available" list shows `UD-` labels.
  - `mtp-*.gguf` is a drafter prefix (`is_mtp_sidecar`) and is never picked by `pick_drafter`.
- **GGUF reader** (`crates/alkahest-gguf/src/reader.rs`): `Gguf::read_split_file` reads a first
  shard (`<name>-00001-of-0000N.gguf`, `split.count > 1`) with the tensor tables of every shard.
  `CatalogBackend::resolve_blocking` and the settings-editor estimate use it.
- **Profile** (`crates/alkahest-sched/src/memory.rs`):
  - `ModelProfile::lazy_weight_bytes`: `per_layer_token_embd*` above `LAZY_TENSOR_MIN_BYTES`
    (4 GiB) is not charged. Smaller tables count with the input embedding.
  - `ModelProfile::mtp_layers` reads `<arch>.nextn_predict_layers`.
  - `admission::has_drafter` counts the drafter context for embedded MTP when `draft = true`.
- **llama.cpp adapter** (`crates/alkahest-engine/src/llama_cpp.rs`):
  - `draft_args` passes `--spec-type draft-mtp` (and `--spec-draft-n-max`) for `draft = true` on
    a model with embedded heads and no drafter file. It stays opt-in.
  - `spec_type_for_drafter` types a drafter file with a `blk.<last>.nextn.eh_proj.weight` tensor
    as `draft-mtp`, which is llama.cpp's own rule.
  - `embedded_mtp_layers` is exported.
  - `reasoning_effort` becomes `--reasoning-effort <level>` after `--chat-template-kwargs`, or
    `--reasoning off`.
- **Settings** (`crates/alkahest-store/src/overlay.rs`): `reasoning_effort` (alias `effort`),
  validated against `REASONING_EFFORTS`; `none` is accepted as `off`.
- **Scheduler**: `LoadFingerprint` includes the launch-flag settings (`draft`, `draft_max`,
  `lora_scale`, `moe_cache`, `moe_cache_cpu_share`, `reasoning_effort`).
- **API and desktop**:
  - `GET /alkahest/v1/models/{name}` reports `drafter_embedded`.
  - The desktop speed card shows the drafter switch for such models, with an "auto is off" hint.
  - The runtime card offers `reasoning_effort` chips.
  - Ollama `think` accepts minimal, xhigh and max.
- **Catalog** (`crates/alkahest-catalog/src/model.rs`):
  - Several `kind = "model"` files are allowed when they are the shards of one split GGUF in
    order (`check_shards`).
  - New entry `catalog/models/unsloth/qwen4-35b-a3b.toml` with UD-Q4_K_XL (default),
    UD-IQ4_XS, UD-Q3_K_XL, UD-Q2_K_XL and UD-Q5_K_XL, pinned at commit `85a51187`, with the F16
    projector and thinking-mode sampling.
- **Docs**: `guide/models.md` (UD pull, MTP, `reasoning_effort`) and `guide/catalogs.md` (split
  weights).

### Decisions

- **Embedded MTP drafting is opt-in** (`draft = on`). Its context takes VRAM that `--fit` would
  otherwise give to layers. The measured gain is real (below), so turning it on by default is
  left to the product owner.
- **The engram is not charged.** llama.cpp keeps it behind mmap and reads rows on demand, so it
  costs page cache, not committed memory. Measured: 1.2 GB anonymous RSS for the whole engine.

## Verification

- **Unit and integration tests**:
  - `split_models_read_every_shard_from_the_first`
  - `large_per_layer_embeddings_are_lazy_and_mtp_heads_are_counted`
  - `embedded_mtp_heads_draft_on_request`
  - `reasoning_effort_sets_the_template_default`
  - `unsloth_dynamic_spelling_selects_the_dynamic_quant`
  - `mtp_sidecars_are_drafters_never_shipped_by_default`
  - `split_weights_are_shards_in_order`
  - `split_weights_pull_as_shards_in_order`
  - `launch_flag_settings_reload`
  - extended `fit_target_leaves_the_reserve_and_the_drafter_context`, `think_values`, overlay keys
- **Checks**: `cargo fmt --check`, clippy `-D warnings`, nextest (workspace), `cargo deny`,
  `xtask check-deps`, `xtask tokens --check --contrast`, `catalog-check`, headless build.
- **GPU end to end** on the RTX 4000 Ada (20 GiB), isolated server, llama.cpp b12995 CUDA 12.8,
  three prompts, temperature 0:

  | Model / settings | Context | t/s | VRAM charged → measured |
  |---|---|---|---|
  | `hf.co/...:UD-Q4_K_XL` (recommended context = trained) | 1,048,576 | 11.3-13.4 | 18,670 MB → 17,968 MiB |
  | catalog `ud-q4_k_xl` | 32,768 | 41.0-42.4 | 18,879 MiB → 19,042 MiB |
  | catalog `ud-q4_k_xl`, `draft = on`, `draft_max = 2` | 32,768 | 45.9-52.0 (acceptance 0.59-0.77) | 18,509 MiB → 18,162 MiB |
  | the same with `reasoning_effort = low` | 32,768 | 42.8-50.1, reasoning 84-627 chars (default: 1,182-2,357) | |
  | the same with `reasoning_effort = off` | 32,768 | 42.5-51.6, no reasoning | |

  - The catalog entry pulled with no download, because it reuses the HF blobs.
  - Ollama `think: "xhigh"` overrode a model-level `off`.
  - Engine RSS was 25.6 GB, of which 24.2 GB were file-backed pages of the mapped GGUF and 1.2 GB
    anonymous memory.
- **Follow-up**: the 1M context of the HF pull comes from the recommended layer taking the
  trained context ([[ALK-US-0163]], in triage).
