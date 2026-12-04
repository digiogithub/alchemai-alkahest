---
id: ALK-US-0153
type: story
title: "Desktop: one-click LoRA adapters on a model (almost no configuration)"
status: in_progress
priority: high
parent: ALK-EP-0013
milestone: ALK-M-0005
author: mcp
labels: [desktop, lora]
estimate: 5
created: 2026-12-04T20:51:05Z
updated: 2026-12-04T21:27:17Z
started: 2026-12-04T21:27:17Z
---

## Description

Product owner (2026-12-04): LoRA models are multiplying; activating one in the desktop app must be easy and need almost no configuration. In Discover, a LoRA repo shows as an adapter with its base model; "Add" pulls only the adapter, pulls the base if missing (asking once), and creates the combined model. In Model settings, an "Adapters" section lists adapters with an on/off toggle and a scale slider.

## Acceptance Criteria

- Discover labels adapters (glyph + label + colour, per design rules) and shows the base model it needs.
- Adding an adapter whose base is installed is one click; the new model appears in the Library named `<base>+<adapter>`.
- Model settings: toggle and scale per adapter; changes restart the model on next load.
- Designed in the canvas first (ALK-US-0081 rule), tokens from `design/tokens.json`.
- `alkahest desktop --smoke-test` passes.

## Notes

Depends on the LoRA store/API story. Research: [[research/inkling-2-mini-strata-harness-adapters]].
