---
id: ALK-US-0159
type: story
title: "Embedded MTP drafting: draft=on drafts with the model's own MTP heads (Qwen4)"
status: in_review
priority: high
parent: ALK-EP-0005
milestone: ALK-M-0004
author: mcp
labels: [engine, speculative, qwen4]
estimate: 3
created: 2026-12-05T14:30:56Z
updated: 2026-12-05T15:28:38Z
started: 2026-12-05T14:30:56Z
---

## Description

Qwen4-35B-A3B GGUFs (unsloth/Qwen4-35B-A3B-GGUF) embed a multi-token-prediction head in their first shard (`qwen4exp.nextn_predict_layers = 1`, `blk.40.nextn.*`). llama.cpp b12995 drafts with it via `--spec-type draft-mtp` without `-md`. Alkahest's `draft` setting only worked with a separate drafter file, and the repository's `MTP/mtp-*.gguf` sidecar was listed as a model variant.

## Acceptance Criteria

- `draft = true` on a model without a drafter file whose GGUF declares `<arch>.nextn_predict_layers > 0` passes `--spec-type draft-mtp` (plus `--spec-draft-n-max` when `draft_max` is set) and no `-md`; unset or `false` passes nothing.
- A drafter file with a `blk.<last>.nextn.eh_proj.weight` tensor is typed `draft-mtp` (llama.cpp's own rule).
- `mtp-*.gguf` files are drafter companions, never model variants, and are not shipped by default.
- Admission counts the drafter context when embedded MTP drafting is on.
- The model detail API reports `drafter_embedded`; the desktop shows the drafter switch for such models.

## Notes

Opt-in on purpose: the MTP context costs VRAM the automatic placement would otherwise give to layers; measured on the RTX 4000 Ada before deciding a default.
