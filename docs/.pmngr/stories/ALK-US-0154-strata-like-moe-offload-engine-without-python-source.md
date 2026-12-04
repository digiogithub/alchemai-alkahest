---
id: ALK-US-0154
type: story
title: "Strata-like MoE offload engine without Python: source analysis, design ADR, spike"
status: in_progress
priority: high
parent: ALK-EP-0011
milestone: ALK-M-0004
author: mcp
labels: [engine, strata, performance, spike]
estimate: 8
created: 2026-12-04T20:51:05Z
updated: 2026-12-04T21:27:17Z
started: 2026-12-04T21:27:17Z
---

## Description

Product owner (2026-12-04): Alkahest should run MoE models the way Strata (github.com/Niko1221/Strata, MIT) does, which is much faster than llama.cpp on consumer GPUs (expert cache in VRAM, CPU computes expert misses concurrently, DFlash 2 drafting, prompt lookup, large prefill chunks with expert streaming), built from Strata's source and without Python (Strata's own HTTP front is Python).

## Acceptance Criteria

- Research record of the engine's stdin/stdout `--serve` protocol, its build, licences and techniques.
- ADR choosing between a Rust bridge over the Strata C++ engine and porting techniques into a llama.cpp fork.
- Spike on the reference CUDA host serving Inkling 2 Mini through the chosen path, with throughput compared to mainline llama.cpp.
- Follow-up stories for the recipe, the adapter and the Rust front.

## Notes

Research: [[research/inkling-2-mini-strata-harness-adapters]].
