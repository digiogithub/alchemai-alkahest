---
id: ALK-US-0156
type: story
title: Scheduler plans -ngl 23 for Inkling 2 Mini at 65k ctx; drafter compute buffers then OOM and the load fails
status: in_review
priority: high
author: mcp
labels: [sched, estimator, inkling, drafter]
created: 2026-12-04T22:41:51Z
updated: 2026-12-05T07:17:25Z
started: 2026-12-05T07:17:07Z
inbox:
  status: pending
  source: mcp
  received: 2026-12-04T22:41:51Z
---

Found 2026-12-04 in the end-to-end run of `alkahest/harness-hub/inkling-2-mini-pi-adapted:ud-q4_k_xl` on an RTX 4000 Ada (20 GiB).

- Alkahest launched `-ngl 23 -c 65536` with `-md <dspark> --spec-type draft-dspark -ngld 999`. llama-server failed: `cudaMalloc` of 788 MiB for the drafter context's compute buffers ("failed to create MTP context").
- Measured by hand: `-ngl 999` fits at 8k (17.3 GB) and at 32k (18.1 GB), and gives 42.9 t/s against 4.9 t/s for `-ngl 23`. With the drafter: 18.7 GB at 8k, 50.1 t/s.
- Likely causes:
  1. The estimator overestimates the K/V of `inkling2_loop`: looped layers 6-17 share K/V, plus sliding-window attention.
  2. The estimator does not reserve the drafter's compute buffers; only the file bytes are counted.
- Also: when partial offload is unavoidable on a MoE model, `--cpu-moe --moe-cache-mib` beats `-ngl N` (19.2 against 4.9 t/s).

Evidence: docs/research/strata-p0-spike.md. Related: ALK-US-0151, ALK-US-0154.
