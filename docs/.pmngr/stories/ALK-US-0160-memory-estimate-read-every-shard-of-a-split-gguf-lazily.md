---
id: ALK-US-0160
type: story
title: "Memory estimate: read every shard of a split GGUF; lazily read per-layer embeddings are not charged"
status: in_review
priority: high
parent: ALK-EP-0005
milestone: ALK-M-0004
author: mcp
labels: [sched, estimator, qwen4]
estimate: 3
created: 2026-12-05T14:30:56Z
updated: 2026-12-05T15:28:38Z
started: 2026-12-05T14:30:56Z
---

## Description

The memory profile of a split GGUF was built from its first shard only, so every split model was under-estimated. Qwen4's second shard is its 20B n-gram engram (`per_layer_token_embd.weight`, 11.5 GB at IQ4_NL), which llama.cpp's default `--lazy-mode auto` reads on demand from disk (tensors above 4 GiB) instead of keeping resident.

## Acceptance Criteria

- `Gguf::read_split_file` returns the first shard's metadata with every shard's tensor table; the scheduler and the settings-editor estimate use it.
- `per_layer_token_embd*` tensors above 4 GiB go to `ModelProfile::lazy_weight_bytes` and are charged to neither RAM nor VRAM; smaller ones count with the input embedding (RAM).
- `ModelProfile::mtp_layers` reflects `<arch>.nextn_predict_layers`.
- Verified on the GPU with Qwen4-35B-A3B UD-Q4_K_XL: the charge matches the measured use.
