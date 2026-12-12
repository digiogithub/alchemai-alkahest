# syntax=docker/dockerfile:1.7
#
# Headless Alkahest server images: the CLI/server built without the `desktop` feature.
#
#   cpu   (default, Linux x86_64 and aarch64) the bundled CPU llama.cpp, the same contents as
#         the release tar.gz, on debian slim.
#   cuda  (Linux x86_64) on the NVIDIA CUDA 12.8 runtime image, whose libcudart/libcublas are
#         what the `cuda12.8` llama.cpp variant needs; ships that variant and the CPU one. Run
#         it with the NVIDIA container toolkit (`--gpus all`, or `runtimeClassName: nvidia`
#         and `nvidia.com/gpu: 1` in Kubernetes).
#
#   docker build -t alkahest .
#   docker build --target cuda -t alkahest:cuda .
#   docker run -d --name alkahest -p 11435:11435 \
#     -e ALKAHEST_API_KEY="$(openssl rand -hex 32)" \
#     -v alkahest:/var/lib/alkahest alkahest
#
# The server binds 0.0.0.0 inside the container, so every request through the published port
# is remote and needs a key (ALK-SP-0006.R2). Without ALKAHEST_API_KEY (or
# ALKAHEST_API_KEY_FILE, for Docker/Kubernetes secrets) and without keys in the store, the
# server refuses to start. ALKAHEST_API_KEY_SCOPES=inference,admin also grants the admin API.
# Commands run inside the container (`docker exec alkahest alkahest pull qwen3`) are loopback
# and need no key.

ARG RUST_VERSION=1.98.1
ARG DEBIAN_RELEASE=bookworm
ARG CUDA_IMAGE=12.8.1-runtime-ubuntu24.04

FROM rust:${RUST_VERSION}-${DEBIAN_RELEASE} AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,sharing=locked \
    cargo build --release --locked -p alkahest --no-default-features \
    && install -D -m 0755 target/release/alkahest /out/bin/alkahest
# The bundled engine is fetched by the product itself (as `cargo xtask bundle` does), so the
# download is checked against the recipe's SHA-256 and carries its install marker.
RUN ALKAHEST_HOME=/tmp/alkahest /out/bin/alkahest engines install llama-cpp --variant cpu \
    && mkdir -p /out/lib/alkahest \
    && cp -a /tmp/alkahest/data/engines /out/lib/alkahest/engines \
    && install -D -m 0644 LICENSE /out/share/doc/alkahest/LICENSE \
    && install -m 0644 NOTICE THIRD_PARTY_LICENSES /out/share/doc/alkahest/

# The CUDA variant without its `cuda-runtime` companion: the runtime base image already
# provides libcudart and libcublas, so the 594 MB upstream archive would only duplicate them.
FROM build AS build-cuda
RUN ALKAHEST_HOME=/tmp/alkahest-cuda /out/bin/alkahest engines install llama-cpp --variant cuda12.8 \
    && cp -a /tmp/alkahest-cuda/data/engines/. /out/lib/alkahest/engines/

# Engines installed in the volume (data/engines) shadow the shipped ones of the same version, so
# a data directory copied from a .deb/systemd install keeps using its own engines.
FROM nvidia/cuda:${CUDA_IMAGE} AS cuda
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libgomp1 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 alkahest \
    && useradd --system --uid 10001 --gid 10001 --home-dir /var/lib/alkahest --create-home alkahest
COPY --from=build-cuda /out/ /usr/local/
ENV ALKAHEST_HOME=/var/lib/alkahest \
    ALKAHEST_HOST=0.0.0.0:11435 \
    ALKAHEST_LOG_FORMAT=json \
    NVIDIA_DRIVER_CAPABILITIES=compute,utility
USER alkahest
VOLUME ["/var/lib/alkahest"]
EXPOSE 11435
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["alkahest", "ps"]
ENTRYPOINT ["alkahest"]
CMD ["serve"]

# Last stage = default target, so `docker build .` keeps producing the CPU image.

FROM debian:${DEBIAN_RELEASE}-slim AS cpu
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libgomp1 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /var/lib/alkahest --create-home alkahest
# /usr/local/bin/alkahest finds the engine at ../lib/alkahest/engines (bundled_roots).
COPY --from=build /out/ /usr/local/
ENV ALKAHEST_HOME=/var/lib/alkahest \
    ALKAHEST_HOST=0.0.0.0:11435 \
    ALKAHEST_LOG_FORMAT=json
USER alkahest
VOLUME ["/var/lib/alkahest"]
EXPOSE 11435
# `alkahest ps` talks to the server over loopback (no key needed) and fails while it is down.
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["alkahest", "ps"]
ENTRYPOINT ["alkahest"]
CMD ["serve"]
