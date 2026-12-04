# Desktop: one-click LoRA, drafter switch and MoE cache in model settings

Date: 2026-12-04. Item: [[ALK-US-0153]]. Builds on
[[development/changes/2026-12-04-modelfile-adapter-hf-companions]] and
[[development/decisions/0009-strata-class-moe-serving]].

## What changed

- **API.** `GET /alkahest/v1/models/{name}` in `crates/alkahest-api/src/admin/models.rs#detail`
  now also returns `adapters`, the number of LoRA layers, and `drafter`, whether there is a
  drafter layer.
- **Form logic.** In `crates/alkahest-desktop/src/model_settings.rs`, `FIELDS` gains
  `lora_scale`, `draft`, `draft_max`, `moe_cache` and `moe_cache_cpu_share`. A new
  `FieldKind::MibOrAuto` covers `moe_cache`. The ranges match what the server enforces.
- **View.** `crates/alkahest-desktop/src/views/model_settings.rs` gains a new "Adapters and speed"
  card (`speed_card`) between Runtime and Sampling. It holds:
  - **LoRA adapter:** an on/off segmented switch (`adapter_row`). `on` clears `lora_scale`;
    `off` sets it to 0. A strength field sits next to it. Shown only when the model has
    adapters.
  - **Speculative drafter:** auto/on/off, plus "Draft tokens per step". Shown only when the
    model has a drafter.
  - **MoE expert cache:** two fields, the cache size (MiB or `auto`) and the CPU share of
    misses, with a one-line explanation.
  It reuses the existing widgets (`segmented`, `tri_state`, `text_field`) and tokens. No new
  colours or sizes.

## Design note

AGENTS.md asks for undesigned UI to be drawn in the canvas first (ALK-US-0081). This card was
built from the existing screen-12 patterns and still needs to be added to the canvas and
`design/`; that follow-up is listed in the report to the product owner.

## Verification

- `cargo clippy` on the desktop and API crates: OK.
- `cargo nextest run --workspace --locked`: 1523 passed, 1 skipped.
- `cargo xtask tokens --check --contrast`: OK.
- `alkahest desktop --smoke-test` under xvfb: first frame in 696 ms, exit 0.
- New test: `model_settings::tests::companion_settings_parse_like_the_server`.
- Not yet tried by hand against a server with an adapter model.
