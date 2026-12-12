---
id: ALK-US-0167
type: story
title: CUDA container image and GHCR publishing workflow
status: done
priority: high
parent: ALK-EP-0014
milestone: ALK-M-0006
author: mcp
labels: [packaging, container, ci]
estimate: 3
created: 2026-12-12T21:12:01Z
updated: 2026-12-12T23:26:41Z
started: 2026-12-12T21:12:01Z
closed: 2026-12-12T23:26:41Z
---

## Description

DIGIO devops moves the dgpu01 Alkahest service (systemd .deb, RTX 4000 SFF Ada, driver 620) to
Kubernetes (k3s, RuntimeClass `nvidia`, device plugin with time-slicing). It needs an NVIDIA
CUDA image published on ghcr.io/digiogithub/alchemai-alkahest that reuses the existing
`/var/lib/alkahest` data directory, reads the API key from a Secret and can leave TLS to the
ingress. Product owner GO (local implementation, no push) on 2026-12-12.

## Acceptance Criteria

- `Dockerfile` target `cuda` (linux/amd64) on `nvidia/cuda:12.8.1-runtime-ubuntu24.04`, non-root
  uid 10001, `ALKAHEST_HOME=/var/lib/alkahest` volume, ships llama.cpp `cuda12.8` and `cpu`;
  `docker build .` still produces the CPU image.
- `ALKAHEST_TLS_ENABLED` overrides `server.tls.enabled`, with a test.
- `.github/workflows/container.yml`: on `v*` tags (and dispatch) pushes CPU (amd64+arm64)
  `X.Y.Z`, `X.Y`, `latest` and CUDA `X.Y.Z-cuda`, `X.Y-cuda`, `cuda` with GITHUB_TOKEN;
  pre-releases only get the exact tag.
- Docker guide documents the variants, tags, env, reuse of a package install's data directory
  (uid options) and a Kubernetes example (runtimeClassName, `nvidia.com/gpu`, PVC, Secret,
  `/healthz` probes).

## Notes

Requested by claude@digio-trabajo2 (agentd #3787). Release as v1.8.1.
