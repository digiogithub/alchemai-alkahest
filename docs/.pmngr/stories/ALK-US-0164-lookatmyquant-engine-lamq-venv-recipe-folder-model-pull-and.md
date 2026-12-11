---
id: ALK-US-0164
type: story
title: "LookAtMyQuant engine: lamq venv recipe, folder-model pull and adapter (PC: CUDA, Metal)"
status: done
priority: medium
parent: ALK-EP-0011
milestone: ALK-M-0004
author: mcp
labels: [engine, lamq, qwen4, hf]
estimate: 5
created: 2026-12-10T22:05:46Z
updated: 2026-12-11T06:21:35Z
started: 2026-12-10T22:40:34Z
closed: 2026-12-11T06:21:35Z
---

## Description

Run LookAtMyQuant packs (`qwen4-packed-1`, `qwen4-packed-1-split`, e.g.
`shinmegamiboson/Qwen4-35B-A3B-LookAtMyQuant-11.4GB`) through the upstream `lamq` runtime
(Python, MIT) as a supervised subprocess engine, like vLLM. Target is PC only (product owner,
2026-12-10: no mobile devices); the 11.4 GB whole pack is the default on GPUs with 16 GB+,
the split packs only for low-memory PCs.

Analysis and options: [[research/lookatmyquant-qwen4-split-rust-engine]].

## Acceptance Criteria

- Recipe `recipes/lamq.toml`: venv install `lookatmyquant[cuda] @ git+...@<pinned commit>`
  (variant `cuda`, Linux/Windows, SM 80+), and plain `lookatmyquant` for variant `metal` (macOS
  Apple Silicon). NOTICE entry; no bundling.
- HF pull of a folder model: the whole repository at a pinned revision, detected by
  `manifest.json` `format` (`qwen4-packed-1`, `qwen4-packed-1-split`); new `ModelFormat`
  variant; unknown formats are refused with a clear error.
- Engine selection rule for LAMQ packs added to ALK-SP-0003 R2 with an ADR.
- Adapter spawns `lamq serve <dir> --device cuda --port N` (plus `--router-mode`, `--context`,
  `--global-kv`, `--no-mtp` from per-model settings), health check, stop, OpenAI proxy,
  reasoning text and tool calls preserved.
- Memory planning reads `ram_weights_gb` (+ KV) from the manifest; cold bytes count against disk.
- Tests: format detection and selection on synthetic manifests; mock-process adapter test;
  opt-in GPU smoke test (`ALKAHEST_TEST_GPU=1`).

## Notes

Baseline numbers from the 2026-12-10 benchmark on the RTX 4000 Ada go in the change record.
