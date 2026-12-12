---
id: ALK-US-0168
type: story
title: 0.5B model split 15%/85% CPU/GPU on a 20 GB card under k8s time-slicing
status: triage
priority: low
author: mcp
labels: [sched, gpu]
created: 2026-12-12T21:44:33Z
updated: 2026-12-12T21:44:33Z
inbox:
  status: pending
  source: mcp
  received: 2026-12-12T21:44:33Z
---

Reported by DIGIO devops (agentd #3808, 2026-12-12) while testing the v1.8.1 CUDA image (ALK-US-0167) on k3s node dgpu01: RTX 4000 SFF Ada 20 GB, driver 620, NVIDIA device plugin with time-slicing x4. `alkahest run qwen2.5:0.5b` works, but `alkahest ps` shows PROCESSOR 15% CPU / 85% GPU and llama-server cuda12.8 uses 644 MiB of VRAM. A 0.5B model should fit entirely on the GPU.

Hypotheses to check: free-VRAM measurement under time-slicing (NVML in a shared-GPU container), the `--fit` offload margin (ADR 0010), or how `ps` derives the split (e.g. the non-offloaded output/embedding layer or KV on host). Needs `alkahest show`/load logs from the pod to decide whether it is a real offload limit or a reporting artefact.
