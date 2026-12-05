---
id: ALK-US-0163
type: story
title: "HF pulls run at the full trained context (1M for Qwen4): the recommended layer takes the GGUF context_length"
status: in_progress
priority: high
parent: ALK-EP-0005
milestone: ALK-M-0004
author: mcp
labels: [hf, sched, qwen4]
created: 2026-12-05T15:24:07Z
updated: 2026-12-05T18:47:44Z
started: 2026-12-05T18:47:44Z
inbox:
  status: pending
  source: mcp
  received: 2026-12-05T15:24:07Z
---

## Description

`RecommendedParams::with_trained_context` (crates/alkahest-hf/src/recommended.rs) stored the GGUF / Hub trained context as the recommended `context_length` when the model card gave none. The recommended layer sits above the scheduler default, so HF pulls ran at the full trained context.

Measured 2026-12-05 on the RTX 4000 Ada (20 GiB): `hf.co/unsloth/Qwen4-35B-A3B-GGUF:UD-Q4_K_XL` launched with `-c 1048576` and generated 11.3-13.4 t/s, because the 1M-token KV cache pushed experts to RAM. The same weights through the catalog entry (`num_ctx = 32768`) generated 41-42 t/s.

Product owner decision (2026-12-05): cap the metadata fallback at 32k instead of dropping it. The scheduler default (4096) is too small for current models; 32k matches the curated catalog entries.

## Acceptance Criteria

- With no card recommendation, the recommended context is `min(trained, 32768)` (`METADATA_CONTEXT_CAP`).
- A context the model card recommends is kept as stated, even above 32k.
- A user `num_ctx` / `context_length` override still wins.
- ALK-SP-0010.R3 states the cap and carries a scenario for it.

## Notes

Implements ALK-SP-0010.R3 (capped trained context). Models pulled before the change keep their stored recommended layer until they are pulled again.
