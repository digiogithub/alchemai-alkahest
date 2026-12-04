---
id: ALK-US-0150
type: story
title: Inkling 2 Mini in the catalog (Unsloth mainline GGUFs, pi-adapted harness)
status: in_review
priority: high
parent: ALK-EP-0015
milestone: ALK-M-0004
author: mcp
labels: [catalog, hf, inkling]
estimate: 3
created: 2026-12-04T20:51:05Z
updated: 2026-12-04T21:27:25Z
started: 2026-12-04T21:27:17Z
---

## Description

Add Thinking Machines' Inkling 2 Mini (Apache-2.0) to the model catalog: the Unsloth `Mainline_Support/*.gguf_file` quants (mainline `inkling2_loop` layout, stored as `.gguf`), `mmproj-F16.gguf`, the DSpark drafter, and the `harness-hub/Inkling-2-Mini-pi-adapted` LoRA / merged Q8_0. Model defaults: temperature 1.0, top_p 1.0, top_k 0, min_p 0; numeric thinking effort.

## Acceptance Criteria

- The Hugging Face picker prefers `Mainline_Support/*.gguf_file` in `unsloth/Inkling-2-Mini-GGUF`, renames to `.gguf`, keeps the projector; root (Unsloth layout) files are routed to the Unsloth fork engine.
- Catalog entries list Inkling 2 Mini quants with sizes, the drafter and the pi-adapted LoRA as companions.
- Tests with synthetic repo listings cover the file choice.

## Notes

Research: [[research/inkling-2-mini-strata-harness-adapters]].
