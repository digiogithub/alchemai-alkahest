# Docker

The repository's `Dockerfile` builds two headless images: the CLI and server compiled without
the desktop app.

| Target | Platforms | Base | Engines shipped |
|---|---|---|---|
| `cpu` (default) | linux/amd64, linux/arm64 | `debian:bookworm-slim` | llama.cpp `cpu` (same files as the release tar.gz) |
| `cuda` | linux/amd64 | `nvidia/cuda:12.8.1-runtime-ubuntu24.04` | llama.cpp `cuda12.8` and `cpu` |

Every release tag publishes both to the GitHub Container Registry:

| Image | Tags |
|---|---|
| `ghcr.io/digiogithub/alchemai-alkahest` (CPU) | `X.Y.Z`, `X.Y`, `latest` |
| `ghcr.io/digiogithub/alchemai-alkahest` (CUDA) | `X.Y.Z-cuda`, `X.Y-cuda`, `cuda` |

Pre-releases (`X.Y.Z-rc.N`) only get their exact tag. To build locally:

```sh
docker build -t alkahest .
docker build --target cuda -t alkahest:cuda .
docker run -d --name alkahest -p 11435:11435 \
  -e ALKAHEST_API_KEY="$(openssl rand -hex 32)" \
  -v alkahest:/var/lib/alkahest \
  alkahest
```

Inside the container the server binds `0.0.0.0:11435`, so every request through the published
port is remote and needs a key. The image therefore expects one from the environment (see
[A key from the environment](serving.md#a-key-from-the-environment)); without it, and without
keys in the store on the volume, the server refuses to start.

With a Docker secret instead of a variable, so the key does not show in `docker inspect`:

```yaml
services:
  alkahest:
    image: alkahest
    ports: ["11435:11435"]
    environment:
      ALKAHEST_API_KEY_FILE: /run/secrets/alkahest_api_key
      ALKAHEST_API_KEY_SCOPES: inference,admin   # also allow pulls through the API
    secrets: [alkahest_api_key]
    volumes: [alkahest:/var/lib/alkahest]
secrets:
  alkahest_api_key:
    file: ./alkahest_api_key.txt
volumes:
  alkahest: {}
```

Commands run inside the container are loopback calls and need no key:

```sh
docker exec alkahest alkahest pull qwen3:0.6b
docker exec alkahest alkahest ps
```

| Path or variable | Value in the image |
|---|---|
| `ALKAHEST_HOME` | `/var/lib/alkahest` (models, keys, config, logs; the volume) |
| `ALKAHEST_HOST` | `0.0.0.0:11435` |
| `ALKAHEST_LOG_FORMAT` | `json` |
| user | `alkahest` (uid 10001, gid 10001) |
| port | `11435` |
| health check | `alkahest ps` (Docker); `GET /healthz`, never authenticated, for probes |

Other variables that matter in a container:

| Variable | Use |
|---|---|
| `ALKAHEST_API_KEY` / `ALKAHEST_API_KEY_FILE` | the key remote clients present; the `_FILE` form reads a mounted secret |
| `ALKAHEST_API_KEY_SCOPES` | `inference` (default) or `inference,admin` |
| `ALKAHEST_TLS_ENABLED` | `false` switches the built-in HTTPS listener off when a proxy or ingress terminates TLS, whatever `config.toml` in the volume says; `true` forces it on |

## NVIDIA GPUs (`cuda` image)

The `cuda` image runs on hosts with the NVIDIA Container Toolkit and a driver for CUDA 12.8 or
newer. The CUDA runtime libraries (`libcudart`, `libcublas`) come from the base image, so the
`cuda12.8` engine needs no `--with-runtime` download.

```sh
docker run -d --name alkahest --gpus all -p 11435:11435 \
  -e ALKAHEST_API_KEY_FILE=/run/secrets/alkahest_api_key \
  -v /srv/alkahest:/var/lib/alkahest \
  ghcr.io/digiogithub/alchemai-alkahest:cuda
```

Engines installed in the volume (`data/engines`) shadow the shipped ones of the same version,
and other GPU engines can still be added with `alkahest engines install` inside the container.

## Reusing a data directory from a package install

The volume has the same layout as `ALKAHEST_HOME=/var/lib/alkahest` of the .deb/rpm systemd
service (`config/config.toml`, `data/` with models, engines, keys and `tls/`, `cache/`,
`logs/`), so a copy of that directory is used as is: models, keys, engines and settings carry
over. The files belong to the host's `alkahest` user, whose uid differs from the image's 10001.
Either:

- run the container as that user (no copy of the files changes): `--user 995:985` in Docker,
  `runAsUser`/`runAsGroup`/`fsGroup` in Kubernetes, using the values of `id alkahest` on the
  old host; or
- change the owner once: `chown -R 10001:10001 /srv/alkahest`.

If the old `config/config.toml` enables `[server.tls]` and TLS now ends at a proxy, set
`ALKAHEST_TLS_ENABLED=false` instead of editing the file.

## Kubernetes

A single-replica Deployment with a GPU (the NVIDIA device plugin and a `nvidia` RuntimeClass on
the cluster), the data directory on a PersistentVolumeClaim and the API key from a Secret:

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: alkahest
spec:
  replicas: 1                     # one writer per data directory
  strategy: { type: Recreate }
  selector: { matchLabels: { app: alkahest } }
  template:
    metadata: { labels: { app: alkahest } }
    spec:
      runtimeClassName: nvidia
      securityContext:            # uid/gid owning the data; 10001 for a fresh volume
        runAsUser: 995
        runAsGroup: 985
        fsGroup: 985
        fsGroupChangePolicy: OnRootMismatch
      containers:
        - name: alkahest
          image: ghcr.io/digiogithub/alchemai-alkahest:1.8.1-cuda
          ports: [{ name: http, containerPort: 11435 }]
          env:
            - { name: ALKAHEST_API_KEY_FILE, value: /run/secrets/alkahest/api-key }
            - { name: ALKAHEST_TLS_ENABLED, value: "false" }   # TLS ends at the ingress
          resources:
            limits: { nvidia.com/gpu: 1 }
          volumeMounts:
            - { name: data, mountPath: /var/lib/alkahest }
            - { name: api-key, mountPath: /run/secrets/alkahest, readOnly: true }
          readinessProbe:
            httpGet: { path: /healthz, port: http }   # add scheme: HTTPS if TLS stays on
            periodSeconds: 10
          livenessProbe:
            httpGet: { path: /healthz, port: http }
            initialDelaySeconds: 20
            periodSeconds: 30
      terminationGracePeriodSeconds: 45   # server.shutdown_timeout_secs is 30
      volumes:
        - name: data
          persistentVolumeClaim: { claimName: alkahest-data }
        - name: api-key
          secret: { secretName: alkahest-api-key }
---
apiVersion: v1
kind: Service
metadata:
  name: alkahest
spec:
  selector: { app: alkahest }
  ports: [{ name: http, port: 11435, targetPort: http }]
```

Create the secret with `kubectl create secret generic alkahest-api-key
--from-literal=api-key="$(openssl rand -hex 32)"`. Keys already in the volume's key store keep
working next to it. Administration runs inside the pod over loopback, without a key:
`kubectl exec deploy/alkahest -- alkahest pull qwen3:0.6b`.

Under GPU time-slicing the device plugin does not partition memory: Alkahest sizes each load
from the VRAM free at that moment, so a workload that grows later on the same card can run out.
Keep `ALKAHEST_MAX_LOADED_MODELS` and `ALKAHEST_KEEP_ALIVE` low enough to leave it room.
