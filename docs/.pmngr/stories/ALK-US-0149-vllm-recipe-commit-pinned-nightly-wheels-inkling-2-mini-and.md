---
id: ALK-US-0149
type: story
title: "vLLM recipe: commit-pinned nightly wheels (Inkling 2 Mini and runtime LoRA)"
status: in_progress
priority: medium
parent: ALK-EP-0010
milestone: ALK-M-0004
author: mcp
labels: [recipes, vllm, inkling, lora]
estimate: 3
created: 2026-12-04T20:51:05Z
updated: 2026-12-04T21:27:17Z
started: 2026-12-04T21:27:17Z
---

## Description

vLLM 0.11.0 cannot serve Inkling 2 Mini. Product owner (2026-12-04): follow a nightly or a specific commit that supports the harness models. Pin the venv install to the per-commit wheel index of vLLM (`https://wheels.vllm.ai/<commit>`), starting with `b976fff86af82c559b19aa676f52ea193eb0c188`, the nightly the `harness-hub/Inkling-2-Mini-pi-adapted` evaluations used (tool parser `inkling`, reasoning parser `inkling`, runtime LoRA).

## Acceptance Criteria

- The recipe venv format accepts an extra index URL and pre-releases; the vLLM recipe uses them with a commit pin.
- The vLLM adapter can pass `--enable-lora --max-lora-rank N --lora-modules name=path` for a model with an adapter.
- Recipe tests pass; real install stays opt-in (`ALKAHEST_TEST_VLLM`).

## Notes

Research: [[research/inkling-2-mini-strata-harness-adapters]].
