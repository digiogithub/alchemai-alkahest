---
id: ALK-US-0165
type: story
title: "Spike: native Rust LookAtMyQuant engine, phases 1-2 (format, codecs, CPU forward)"
status: backlog
priority: low
parent: ALK-EP-0011
milestone: ALK-M-0004
author: mcp
labels: [engine, lamq, rust, spike]
estimate: 8
created: 2026-12-10T22:05:46Z
updated: 2026-12-10T22:05:46Z
---

## Description

Go/no-go spike for a native Rust engine for LookAtMyQuant Qwen4 packs that speaks the Strata
stdio line protocol, so `alkahest-strata-front` and `alkahest-strata-bridge` give templates,
tokenizer and the OpenAI surface for free. Design in
[[research/lookatmyquant-qwen4-split-rust-engine]] section 4. PC only.

## Acceptance Criteria

- Phase 1: `lamq-format` reads manifest, config, layer meta, packed safetensors (mmap) and cold
  experts (`read_exact_at`, LRU); `lamq-codec` decodes rtr*, lm*, nvfp4r, signs and FWHT bit for
  bit against the upstream numpy reference on golden fixtures.
- Phase 2: CPU forward of the 11.4 GB pack; greedy tokens for a fixed prompt equal the upstream
  runtime's; per-layer hidden-state tolerance documented; t/s on CPU measured.
- Research note with go/no-go for phases 3-6 (Strata protocol, CUDA, MTP, Metal) and an effort
  estimate.

## Notes

Depends on the lamq baseline benchmark (2026-12-10). Upstream format churn: pin pack revisions,
reject unknown `format` / `split_tag`.
