---
id: ALK-US-0161
type: story
title: Split GGUF catalog variants, Unsloth UD- selectors, and the unsloth/qwen4-35b-a3b catalog entry
status: in_review
priority: high
parent: ALK-EP-0005
milestone: ALK-M-0004
author: mcp
labels: [catalog, hf, qwen4]
estimate: 3
created: 2026-12-05T14:30:56Z
updated: 2026-12-05T15:28:38Z
started: 2026-12-05T14:30:56Z
---

## Description

`alkahest pull hf.co/unsloth/Qwen4-35B-A3B-GGUF:UD-Q4_K_XL` (the spelling Unsloth's docs and `llama-server -hf` use) failed: quant detection strips the `UD-` prefix. Catalog entries allowed exactly one weights file, so split models such as Qwen4 could not be curated.

## Acceptance Criteria

- HF selectors `UD-<quant>` (any case, `UD_` too) pick the Dynamic variant of that quant and store it as `:UD-<quant>`; `:<quant>` keeps working and keeps its tag; the "available" list shows `UD-` labels.
- A catalog variant may list several `kind = "model"` files when they are the shards of one split GGUF in order (`<name>-00001-of-0000N.gguf` ...); anything else is refused. The pull keeps them as model layers in order and the view directory holds every shard.
- `catalog/models/unsloth/qwen4-35b-a3b.toml` with UD-Q4_K_XL (default), UD-IQ4_XS, UD-Q3_K_XL, UD-Q2_K_XL and UD-Q5_K_XL pinned at commit 85a51187, F16 projector, thinking-mode sampling defaults; `catalog-check` passes.
