# 2026-12-12 — CUDA container image and GHCR publishing

Story: [[ALK-US-0167]] (epic [[ALK-EP-0014]]). Requested by DIGIO devops to move the dgpu01
service (systemd .deb, RTX 4000 SFF Ada, driver 620) to k3s with the NVIDIA RuntimeClass and
device plugin. Guide: [[book/src/guide/docker]].

## What changed

- `Dockerfile`: stages are now named. `cpu` (still the default, last stage) is unchanged.
  New `build-cuda` installs llama.cpp `cuda12.8` with the product's own installer (recipe
  SHA-256, install marker) next to the CPU build, without the `cuda-runtime` companion.
  New `cuda` target on `nvidia/cuda:12.8.1-runtime-ubuntu24.04` (`ARG CUDA_IMAGE`), whose
  `libcudart`/`libcublas` are what the engine links; uid/gid 10001, same env, volume, port and
  health check as the CPU image, `NVIDIA_DRIVER_CAPABILITIES=compute,utility`.
- `crates/alkahest-core/src/config.rs` `Config::apply_env`: new `ALKAHEST_TLS_ENABLED`
  override of `server.tls.enabled`, so a container behind a TLS-terminating ingress can switch
  the listener off without editing the `config/config.toml` kept in its volume. Test
  `tls_enabled_env_overrides_the_file`. `admin/settings.rs` warns when it is set, like the other
  network overrides. Reference table in `docs/book/src/reference/configuration.md`.
- `.github/workflows/container.yml`: on `v*` tags and dispatch, validates tag = workspace
  version, builds `cpu` on native amd64 and arm64 runners and `cuda` on amd64, pushes by digest,
  then joins and tags: `X.Y.Z`, `X.Y`, `latest` / `X.Y.Z-cuda`, `X.Y-cuda`, `cuda`. Pre-releases
  only get the exact tag. Only `GITHUB_TOKEN` with `packages: write`.
- `docs/book/src/guide/docker.md`: variants and tags, container variables, the CUDA image,
  reusing a package install's data directory (run as the host uid, e.g. 995:985, or chown to
  10001), a Kubernetes Deployment/Service example (runtimeClassName `nvidia`,
  `nvidia.com/gpu: 1`, PVC, Secret via `ALKAHEST_API_KEY_FILE`, `/healthz` probes) and the
  time-slicing memory caveat. README points to it.

## Why these choices

- Runtime base instead of the `cuda-runtime` companion: the companion is a 594 MB duplicate of
  libraries the NVIDIA base already provides, and the base is what cluster operators expect.
- Engines shipped in the image are bundled roots, searched after `data/engines`, so a volume
  copied from dgpu01 keeps its own engines.
- An env override instead of requiring a ConfigMap: the old config file in the volume enables
  TLS, and the override is one line in the Deployment.

## Verification

- `docker build --target cuda` (2.43 GB) and `docker build .` (CPU, 68.7 MB) succeed.
- CUDA image: `ldd libggml-cuda.so` resolves `libcudart.so.12`, `libcublas.so.12`,
  `libcublasLt.so.12` from `/usr/local/cuda/lib64`; only `libcuda.so.1` is missing, which the
  NVIDIA container toolkit injects. `alkahest engines ls` shows `b12995` `cpu` and `cuda12.8`
  installed.
- Run as `--user 995:985` on a volume with the dgpu01 layout and `config/config.toml` enabling
  TLS: with `ALKAHEST_TLS_ENABLED=false` it listens on HTTP, `/healthz` 200 without a key,
  `/api/tags` 401 without and 200 with the key from `ALKAHEST_API_KEY_FILE`; without the
  override it honours the file (fails asking for `data/tls/cert.pem`).
- No GPU on this machine: inference on the GPU is checked by devops on dgpu01/dkh.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets -D warnings`, nextest
  `alkahest-core` + `alkahest-api` (362 passed), `cargo xtask check-deps`, `typos`,
  `actionlint container.yml`: all clean.
- Workflow not run yet: it needs a pushed tag (planned v1.8.1, product owner GO pending).
