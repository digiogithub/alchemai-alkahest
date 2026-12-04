---
id: ALK-US-0151
type: story
title: Drafter companion models for speculative decoding (DSpark, draft GGUF)
status: in_review
priority: high
parent: ALK-EP-0005
milestone: ALK-M-0004
author: mcp
labels: [engine, speculative, drafter]
estimate: 5
created: 2026-12-04T20:51:05Z
updated: 2026-12-04T21:27:25Z
started: 2026-12-04T21:27:17Z
---

## Description

A model may carry a drafter (a small GGUF used for speculative decoding), stored like the vision projector. The llama-server adapter passes `-md <drafter>` plus the speculation type and draft length: `--spec-type draft-dspark` for DSpark drafters (`general.architecture = dflash` or DSpark tensors), plain draft models otherwise. Per-model setting `draft = auto | on | off` and `draft_max`.

## Acceptance Criteria

- Drafter files are pulled from Hugging Face with the model when present (`dspark-*.gguf`, `*-draft*.gguf`), or attached later.
- `auto` enables the drafter only when the estimated VRAM fits both models; `off` never passes `-md`.
- Launch-spec tests cover DSpark and generic drafters; the Ollama `draft_num_predict` option maps to `--spec-draft-n-max`.
- Desktop model settings show the drafter and the toggle.

## Notes

Research: [[research/inkling-2-mini-strata-harness-adapters]].
