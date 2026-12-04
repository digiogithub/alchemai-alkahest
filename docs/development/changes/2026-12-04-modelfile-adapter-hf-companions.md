# Modelfile ADAPTER, and drafters and LoRAs in Hugging Face pulls

Date: 2026-12-04. Items: [[ALK-US-0152]], [[ALK-US-0151]].
Builds on [[development/changes/2026-12-04-inkling-2-mini-catalog]] and the engine change
a11d620, which passes adapters and drafters to llama-server.

## What changed

- **Store** (`crates/alkahest-store/src/create.rs`):
  - `CreateLayers.adapters` lists LoRA blob digests.
  - `AlkahestStore::push_adapter_layers` and `adapter_layer` write the adapter layers. They
    refuse any blob that is not a GGUF with `general.type = adapter`, so a mistaken file never
    reaches llama-server as `--lora`.
  - A non-empty `adapters` replaces the base's adapters; an empty one keeps them.
  - `write_imported_model` also writes the adapter layers.
- **HTTP create** (`crates/alkahest-api/src/ollama/create.rs`):
  - `POST /api/create` accepts the Ollama CLI's `adapters` map, and Modelfile `ADAPTER` lines
    that hold blob digests.
  - A client-side path is refused with the upload recipe.
  - `Modelfile.adapters` was added.
- **Local import** (`crates/alkahest-api/src/import.rs`):
  - `ADAPTER ./x.gguf` is resolved against the Modelfile folder (`adapters_of`).
  - The file is copied into the store under the shared lock (`import_adapters`), with or
    without `--link`. Adapters are small and have no link record.
- **Hugging Face pull** (`crates/alkahest-hf/src/gguf.rs`, `pull.rs`):
  - New helpers: `is_drafter`, `is_lora`, `drafter_files`, `lora_files`, `pick_drafter`.
  - `gguf_variants` now skips drafters and LoRAs. Before this, `pull hf.co/unsloth/Inkling-2-Mini-GGUF:Q8_0`
    could resolve to the DSpark drafter.
  - `Selection.draft` adds the drafter as a `DRAFT` layer. Root files come first; names
    containing `old` are avoided; Q8_0 is preferred.
  - A repository holding only adapters fails with `HfPullError::AdapterOnly` and the
    Modelfile recipe.
- **Docs**:
  - `docs/book/src/guide/models.md` has a new section, "LoRA adapters and speculative
    drafters", covering the `lora_scale`, `draft` and `draft_max` settings.
  - The API reference and the FAQ are updated.

## Not done yet

- vLLM runtime LoRA ([[ALK-US-0149]]).
- Desktop one-click toggles ([[ALK-US-0153]]).

## Verification

- `cargo fmt --all --check`: OK.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: OK.
- `cargo nextest run --workspace --locked`: 1521 passed, 1 skipped.
- `cargo xtask check-deps`: OK.
- Headless build: OK.
- New tests:
  - `create_adapter::{lora_blobs_become_adapter_layers_and_replace_the_base_ones, a_non_lora_adapter_is_refused}`
  - `ollama::create::tests::adapters_come_from_the_map_or_the_modelfile`
  - `gguf::tests::drafters_and_loras_are_companions_not_variants`
  - `pull::tests::{q8_0_is_the_model_and_the_drafter_comes_along, adapter_only_repository_explains_the_recipe}`
