---
id: ALK-US-0166
type: story
title: Scheduler charges file-backed RSS (mmapped weights) as committed host RAM
status: done
priority: medium
parent: ALK-EP-0006
milestone: ALK-M-0003
author: mcp
labels: [sched, bug]
estimate: 3
created: 2026-12-10T23:34:41Z
updated: 2026-12-11T10:30:51Z
started: 2026-12-11T08:14:24Z
closed: 2026-12-11T10:30:51Z
inbox:
  status: accepted
  source: mcp
  received: 2026-12-10T23:34:41Z
---

## Description

The scheduler charges `max(estimate, measured)` as host RAM per loaded model, and the measurement is `VmRSS` of the engine process tree (`ResourceSampler::usage`, `crates/alkahest-engine/src/supervisor/usage.rs`). `VmRSS` includes file-backed pages: mmapped weights that are reclaimable page cache. Found in the ALK-US-0164 GPU end to end (2026-12-11): a lamq model fully on the GPU (12 984 MiB VRAM) had 13.6 GB RSS, of which 11.8 GB `RssFile`, 1.7 GB `RssAnon`, 0.07 GB `RssShmem`. `alkahest ps` showed `27.7 GB  51%/49% CPU/GPU`, and admission over-charged host RAM by ~12 GB. This affects every engine that mmaps weights (lamq, vLLM, llama.cpp with mmap and GPU offload).

Decision (product owner, 2026-12-11, agentd #3499): measure anonymous memory for all engines, as its own story.

## Acceptance Criteria

- The measured RAM of an engine tree is the sum of `RssAnon + RssShmem` over its processes on Linux (`/proc/<pid>/status`), and the private footprint (`phys_footprint`) on macOS; other platforms keep the current RSS.
- CPU-resident weights stay charged through the estimate (`Accounted::ram()` still takes the max of estimate and measurement); a CPU-only llama.cpp load is charged no less than today's estimate.
- `alkahest ps`, the admin API and `/api/ps` show `100% GPU` for a model whose estimate charges no host RAM and whose anonymous memory is below the estimate.
- Tests: a sampler test on the current process asserting measured anonymous memory <= `VmRSS`; a test that maps a large file, touches it and shows the measurement does not grow by the file size; admission tests unchanged or updated with a reason.
- Change record and, if a spec requirement on measured feedback names RSS, the requirement updated.

## Notes

Refs: [[ALK-US-0164]], docs/development/changes/2026-12-11-lamq-engine.md. Reproduction numbers and the per-process split are in that change record.
