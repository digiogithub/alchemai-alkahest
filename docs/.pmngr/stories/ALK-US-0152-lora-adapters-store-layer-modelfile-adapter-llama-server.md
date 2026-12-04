---
id: ALK-US-0152
type: story
title: "LoRA adapters: store layer, Modelfile ADAPTER, llama-server --lora"
status: in_review
priority: high
parent: ALK-EP-0003
milestone: ALK-M-0004
author: mcp
labels: [store, api, engine, lora]
estimate: 5
created: 2026-12-04T20:51:05Z
updated: 2026-12-04T21:27:25Z
started: 2026-12-04T21:27:17Z
---

## Description

Many LoRA "harness" adapters are being published (e.g. `harness-hub/Inkling-2-Mini-pi-adapted`). Support them end to end: an `adapter` layer in the store (Ollama media type `application/vnd.ollama.image.adapter`), the Modelfile `ADAPTER` instruction (now refused with 400), pulling a LoRA GGUF from Hugging Face onto an existing base, and launching llama-server with `--lora <path>` (or `--lora-scaled`).

## Acceptance Criteria

- `alkahest create` with `FROM base` + `ADAPTER ./lora.gguf` and `/api/create` with adapters produce a model whose manifest carries the adapter layer.
- `alkahest pull hf.co/<repo-with-lora-gguf>` detects an adapter (`general.type = adapter`), finds or asks for its base, and creates `<base>+<adapter>` without copying the base.
- llama-server launch spec gets `--lora` for each adapter; a warning when the base quant is below Q8_0.
- Ollama store stays read-only (adapters from Ollama models are read in place).
- Tests: Modelfile parse, manifest, launch args, HF detection with synthetic GGUFs.

## Notes

Research: [[research/inkling-2-mini-strata-harness-adapters]].
