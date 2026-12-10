---
id: ALK-US-0166
type: story
title: Scheduler charges file-backed RSS (mmapped weights) as committed host RAM
status: triage
priority: medium
author: mcp
labels: [sched, bug]
created: 2026-12-10T23:34:41Z
updated: 2026-12-10T23:34:41Z
inbox:
  status: pending
  source: mcp
  received: 2026-12-10T23:34:41Z
---

## Report

Found during the ALK-US-0164 GPU end to end (2026-12-11). A lamq model fully on the GPU
(12 984 MiB VRAM) showed `27.7 GB  51%/49% CPU/GPU` in `alkahest ps`.

The engine process RSS was 13.6 GB: `RssFile` 11.8 GB (mmapped safetensors, reclaimable page
cache), `RssAnon` 1.7 GB, `RssShmem` 0.07 GB. `ResourceSampler::usage`
(`crates/alkahest-engine/src/supervisor/usage.rs`) sums `VmRSS` over the tree, and
`Accounted::ram()` charges `max(estimate, measured)`, so file-backed pages count as committed
host memory for every engine (lamq, vLLM, and likely llama.cpp with mmap and full offload).

## Effect

- Admission over-charges host RAM; on smaller machines it can evict or refuse models needlessly.
- `ps` / admin API / desktop show a wrong CPU/GPU split.

## Possible fix (needs a decision: it changes accounting for all engines)

Measure anonymous + shmem resident memory (`RssAnon + RssShmem` on Linux; `phys_footprint`
on macOS) instead of `VmRSS`; the estimate keeps charging CPU-resident weights.

Refs: [[ALK-US-0164]], docs/development/changes/2026-12-11-lamq-engine.md
