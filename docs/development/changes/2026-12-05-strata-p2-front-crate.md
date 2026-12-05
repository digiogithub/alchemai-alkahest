# 2026-12-05: Strata stage 2 P2 front, Inkling tokenizer, template, prompt and dialect (ALK-US-0154)

Plan: [[ALK-US-0154-strata-bridge-stage-2]]. ADR: [[0009-strata-class-moe-serving]]. Research:
[[research/strata-engine-protocol-and-bridge-design]], section 2.

## What

There is a new crate, `crates/alkahest-strata-front`. It does no I/O beyond reading files and
ports the behaviour of Strata's Python front for Inkling 2 Mini (MIT, Strata commit f73230dbd).

- `special`:
  - ids for BOS 200028, EOS 200006, PAD 199999 and the image pad 200054, and a vocabulary of
    200,058;
  - `ChannelTag` for the channel tokens.
- `json::Json`: a JSON value that keeps key order, as Python does. The workspace's
  `serde_json` stays without `preserve_order`, so nothing else changes order.
- `template::ChatTemplate`, on `minijinja` with `preserve_order`:
  - `tojson` follows Python's `json.dumps` (default separators `", "` and `": "`,
    `sort_keys`, no HTML escaping);
  - floats, `None`, `True` and `False` print the Python way;
  - `{% generation %}` is rewritten as an always-true `if`;
  - `raise_exception` becomes `FrontError::TemplateRejected`, which is a 400.
- `prompt`: effort mapping, `prepare_messages`, `mark_forced_thinking`, `finish_prompt`, and
  `render_prompt`. Special-token text inside messages is encoded as plain BPE, as Strata's
  `encode_prompt` does.
- `tokenizer::InklingTokenizer`:
  - built on `tokenizers` (`fancy-regex` only, no C or C++), loading `tokenizer.hf.json`
    exported with `strata-inkling --export-tokenizer`;
  - checks every known id;
  - `Detokenizer` and `Utf8Stream` emit text only at UTF-8 boundaries.
- `dialect`: `InklingDialect` and `InklingStream` turn token ids into reasoning, text,
  tool-call, message-end and end-of-sampling events. `parse_tool_body` is lenient.

## Intentional differences from Python

- A NaN effort is refused.
- A UTF-8 character cut by a channel token is flushed as U+FFFD before the tag, so the tag is
  still recognised.
- Tool calls come out as typed events.
- The opt-in mode `effort_position: "end"` is not ported.

The subagent's report lists all of them.

## Dependencies

- `tokenizers =0.23.2` (Apache-2.0) and `minijinja =3.1.0` (Apache-2.0).
- 18 transitive crates, all MIT, Apache-2.0 or Zlib. `cargo deny check licenses bans` passes.
- Cargo's own resolution moved `tempfile` to `getrandom 0.4.3`; both versions were already in
  the lock. `THIRD_PARTY_LICENSES` was regenerated: four crates are now dev-only.

## Verification

- 29 golden cases. The rendered text and the token ids come from a Jinja2 3.1.6 reference set
  up like Strata's `ChatTemplate`, plus the Python `tokenizers` package (script
  `tests/data/gen_goldens.py`).
- With `ALKAHEST_STRATA_TOKENIZER` set to the exported file, the id goldens pass 29 of 29.
- Also covered:
  - Strata's prefix-chain property;
  - the dialect regression cases #6620, #6675 and #6682;
  - an end-to-end stream from real ids.
- On main after integration:
  - `fmt` and `clippy -D warnings` are clean;
  - the workspace `nextest`, with the tokenizer set: 1610 passed;
  - `check-deps`, the headless build and `xtask notice --check` pass.
- The token-id tests skip when the 9.3 MB tokenizer file is absent. The file is not committed.
