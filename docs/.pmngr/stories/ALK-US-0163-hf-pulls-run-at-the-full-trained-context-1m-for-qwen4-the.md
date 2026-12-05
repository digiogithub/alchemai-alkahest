---
id: ALK-US-0163
type: story
title: "HF pulls run at the full trained context (1M for Qwen4): the recommended layer takes the GGUF context_length"
status: triage
priority: high
author: mcp
labels: [hf, sched, qwen4]
created: 2026-12-05T15:24:07Z
updated: 2026-12-05T15:24:07Z
inbox:
  status: pending
  source: mcp
  received: 2026-12-05T15:24:07Z
---

## Report

`RecommendedParams::with_trained_context` (crates/alkahest-hf/src/recommended.rs) stores the GGUF / Hub trained context as the recommended `context_length` when the model card gives none. The recommended layer sits above the scheduler default, so `scheduler::context_length` never applies its default-capped-by-trained rule for HF pulls.

Measured 2026-12-05 on the RTX 4000 Ada (20 GiB): `hf.co/unsloth/Qwen4-35B-A3B-GGUF:UD-Q4_K_XL` launched with `-c 1048576` and generated 11.3-13.4 t/s, because the 1M-token KV cache pushed experts to RAM. The same weights through the catalog entry (`num_ctx = 32768`) generated 41-42 t/s.

## Proposal

Drop the metadata fallback from the recommended layer (keep only a context the model card actually recommends), so the scheduler default capped by the trained context applies. Product decision: it changes the default context of every HF pull whose trained context exceeds `default_context`.
