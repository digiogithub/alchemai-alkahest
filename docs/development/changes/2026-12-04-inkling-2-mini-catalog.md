# Inkling 2 Mini and the pi harness LoRA in the catalog

Date: 2026-12-04. Items: [[ALK-US-0150]], [[ALK-US-0151]], [[ALK-US-0152]].
Research: [[research/inkling-2-mini-strata-harness-adapters]].

## What changed

- `catalog/models/unsloth/inkling-2-mini.toml`: six Unsloth Dynamic quants
  (`ud-q4_k_xl` is the default, plus `ud-iq4_xs`, `ud-q3_k_xl`, `ud-iq3_xxs`, `ud-q2_k_xl`,
  `ud-q8_k_xl`). They are pinned to unsloth/Inkling-2-Mini-GGUF at commit `8078d14`, and the
  sha256 and size come from the LFS values of the Hugging Face API. Each variant carries:
  - the F16 vision projector;
  - the DSpark drafter (`kind = "draft"`), which llama.cpp b12995 runs as
    `--spec-type draft-dspark`.
  The root GGUFs of that commit are byte-identical to `Mainline_Support/`, so the mainline
  engine reads them.
- `catalog/models/harness-hub/inkling-2-mini-pi-adapted.toml` has two kinds of variant:
  - Base plus adapter: `ud-q8_k_xl` and `ud-q4_k_xl` (the Unsloth base blobs, shared with the
    model above through the content-addressed store) with the 27 MB F16 LoRA
    (`kind = "adapter"`), passed as `--lora` or `--lora-scaled`.
  - Merged: `merged-q8_0`, the authors' merge, with no LoRA at run time.
- `catalog/index.toml` was regenerated.

Sampling follows the model card: temperature 1.0, top_p 1.0, top_k 0 and min_p 0.
The reasoning effort is the template default (0.9, high), which is what the pi adapter was
evaluated with. Other efforts go per request through `chat_template_kwargs.reasoning_effort`.

## Verification

- `cargo xtask catalog-check`: OK (11 engine files, 8 model files).
- `cargo nextest run --workspace --locked`: 1515 passed, 1 skipped.
- No real pull: the base quants are 8–23 GB.
