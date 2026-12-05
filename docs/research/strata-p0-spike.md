# Strata P0 spike: package trust chain, system libgomp, benchmark plan

Date: 2026-12-04. Item: [[ALK-US-0154]]. Decision: [[development/decisions/0009-strata-class-moe-serving]].
Design background: [[research/strata-engine-protocol-and-bridge-design]].

## Done (machine: RTX 4000 SFF Ada 20 GiB, sm_89, driver 595.104.02; 24 cores; 93 GiB RAM)

1. Feed: `strata-feed.json` of release v0.2.27 (sequence 144). The Ed25519 signature was
   verified with key `5d1bc23abbeffd0d` (`KjnXZB0T1r3dmBNot8h+c4rTicRtllg1LH9fUlTw4ZY=`).
2. Package: `strata-inkling-0.1.73-linux-x86_64-cuda-cuda13.tar.gz`, hosted on release
   v0.2.25 (467,402,705 bytes, min driver 580.65).
   - Archive sha256 `80ada2c5…07f4` matches the feed.
   - `engine-component.json` sha256 matches the feed's `manifest_sha256`.
   - The manifest signature (canonical JSON without `signature`) verifies with the same key.
   - All 12 per-file sha256 values match.
   - `BUILD.json`: version 0.1.73, commit `5fc48465d8f7`, archs 75;80;86;89;120, CUDA 13.0,
     portable.
3. libgomp, applying the product owner decision of 2026-12-04: `libgomp.so.1`, `GPL-3.txt`
   and the libgomp licence files were deleted after verification. `ldd` resolves
   `libgomp.so.1` to the system library (`/lib/x86_64-linux-gnu/libgomp.so.1`). The cuBLAS
   and cudart libraries come from the package directory. `--help` and `--version` run.
   An Alkahest install step therefore has to:
   1. verify the whole chain on the archive as published;
   2. drop the GPL files;
   3. record that it dropped them.
   The system library (GCC runtime, present on every glibc distribution with GCC) is a
   documented runtime dependency.

## New in 0.1.73 (relative to the protocol report)

- `--serve` accepts `--dspark PATH` and `--draft auto|dspark|off`. The DSpark drafter that
  the catalog already ships for llama.cpp (`dspark-Inkling-2-Mini-Q8_0.gguf`) can serve
  Strata too, with no DFlash 2 sidecar file needed.
- `--bench --native PATH [--prompt-len N] [--gen N] [expert caps…]` measures without the
  protocol, which is enough for the P0 comparison.
- `--selfcheck [--verify-hash]` checks a model file.

## Benchmark (2026-12-04)

- **Hardware:** RTX 4000 SFF Ada (20 GiB, sm_89), 24 cores, 93 GiB RAM.
- **Model:** `Inkling-2-Mini-UD-Q4_K_XL.gguf` (17.6 GB), the same file for both engines.
- **Workload:**
  - Prompt: 1,988 tokens.
  - Generation: 256 tokens.
  - Single slot, temperature 0.
  - llama.cpp: 8k context, the second of two runs.
  - Strata: `--bench` (its K/V is fp8, chosen automatically).
- **Tools:** the llama.cpp runs used the scratch harness `bench_llama.py`, which starts
  llama-server and reads `/completion` timings. The Strata runs used `strata-inkling --bench`.

### The model fits in VRAM

| Engine / flags | prompt t/s | generate t/s | VRAM |
|---|---|---|---|
| llama.cpp `-ngl 999` | 932 | 42.9 | 17.3 GB |
| llama.cpp `-ngl 999` + DSpark drafter | 928 | **50.1** (147/322 drafts accepted) | 18.7 GB |
| llama.cpp `-ngl 999` + pi LoRA | 904 | 40.2 | 17.3 GB |
| llama.cpp `-ngl 999 -c 32768` | 923 | 42.8 | 18.1 GB |
| Strata, auto placement (all experts on the GPU) | **1,098** | 36.0 | ~19.8 GB (246 MiB free) |

### VRAM-limited (experts partly in host RAM)

| Engine / flags | prompt t/s | generate t/s | VRAM |
|---|---|---|---|
| llama.cpp `-ngl 23` (Alkahest's plan at `num_ctx` 65536) | 203 | 4.9 | 9.4 GB |
| llama.cpp `--cpu-moe` (no cache) | 265 | 9.3 | 8.8 GB |
| llama.cpp `--cpu-moe --moe-cache-mib 4096` | 261 | 12.9 | 12.9 GB |
| llama.cpp `--cpu-moe --moe-cache-mib 8192` | 254 | 19.2 | 17.0 GB |
| llama.cpp `… 8192 --moe-cache-cpu-share 0.25` | 255 | 20.5 | 17.0 GB |
| llama.cpp `… 10240` | 226 | 22.5 | 19.0 GB |
| llama.cpp `… 7168` + DSpark | 244 | 16.5 | 17.4 GB |
| llama.cpp `… 12288` | out of memory | | |
| Strata `--vram-experts-gb 8` (1,784 of 3,072 experts on the GPU) | **1,142** | **33.5** | |
| Strata `--vram-experts-gb 4` (892 on the GPU) | **1,052** | **28.8** | |

### Verdict against the ADR 0009 threshold (more than 1.5x)

- **When the model fits:** llama.cpp is faster at generation (42.9, or 50.1 with DSpark,
  against 36.0). Strata is 1.18x faster at prompt processing. The threshold is not met, and
  Strata is not worth running in this case.
- **When VRAM is limited:** at about the same expert budget, Strata generates 1.7x faster
  at 8 GB (33.5 against 19.2) and 2.2x faster at 4 GB (28.8 against 12.9). It processes
  prompts 4 to 4.5x faster, because llama.cpp's expert cache does not help prefill. The
  threshold is met.
- **Conclusion:** stage 2 is worth doing for models that do not fit in VRAM, which is the
  case the product owner cares about (large MoE models on small GPUs). The engine choice
  should prefer Strata only when the model does not fit on the GPU. When it fits,
  llama.cpp with the drafter wins.

### Defects found by the end-to-end run, filed in the inbox

1. The scheduler planned `-ngl 23` for `num_ctx` 65536, although the whole model fits at
   32k (18.1 GB) and probably at 64k. The plan then left no room for the DSpark drafter's
   compute buffers (`cudaMalloc` of 788 MiB failed), so the load failed. The estimator
   overestimates Inkling's K/V (looped layers, sliding window) and does not reserve the
   drafter's compute buffers.
2. Inkling's capabilities do not include `thinking`, although its template has
   `reasoning_effort`.

### End-to-end pieces confirmed

- `alkahest pull alkahest/harness-hub/inkling-2-mini-pi-adapted:ud-q4_k_xl` fetched the
  base, the LoRA, the projector and the drafter: 18.8 GB, sha256 verified.
- The launch line carried `--lora`, `-md … --spec-type draft-dspark -ngld 999` and
  `--mmproj`, as designed.
- `vllm-nightly` installs (8.7 GB venv). `vllm --version` reports
  0.34.0rc1.dev1141+gb976fff86, and the `inkling` tool and reasoning parsers and
  `--enable-lora` / `--lora-modules` / `--max-lora-rank` are present. Running Inkling on
  vLLM needs the BF16 safetensors (about 52 GB), which do not fit this 20 GiB GPU.

## Addendum 2026-12-05: llama.cpp `--fit` against `moe_cache` (ALK-US-0156)

The same model, prompt and card were used. `--fit` keeps the experts of the first layers in
RAM (llama.cpp's per-layer overflow) and measures the real allocation. The `--fit-target`
margin stands in for a smaller card. VRAM is the process's own use.

| Configuration | VRAM | prompt t/s | generate t/s |
|---|---|---|---|
| `--fit-target 3584` | 15.4 GB | 678 | **35.1** |
| `moe_cache` 8 GiB | 16.1 GB | 254 | 19.2 |
| `--fit-target 7680` | 11.5 GB | 276 | 9.5 |
| `moe_cache` 4 GiB | 12.0 GB | 261 | **12.9** |
| `--fit-target 3584` + DSpark | 17.0 GB | 774 | 43.6 |
| default `--fit` (1 GiB margin) + DSpark | 17.8 GB | 970 | **50.2** |

When a moderate share of the experts does not fit, `--fit` wins clearly. When most of them do
not fit, the expert cache wins by a little. llama.cpp cannot measure the context of a block
drafter. It logs "fitting without it", so the margin has to include the drafter.

Alkahest now delegates automatic placement to `--fit` ([[0010-gguf-placement-by-llama-cpp-fit]]).
`moe_cache` stays an explicit setting for cases where most of the experts do not fit.

The end-to-end run through Alkahest used `harness-hub/inkling-2-mini-pi-adapted:ud-q4_k_xl`
with the LoRA, the projector, the DSpark drafter and 65k context, at the default 80% VRAM
share. It loaded with `--fit-target 4954` and generated 20.4 t/s. The previous plan was
`-ngl 23`, which failed to load.

### Strata against `--fit` at the same VRAM

Peak VRAM was sampled every second with `nvidia-smi`, minus the 0.9 GB that other processes
used.

| VRAM | llama.cpp `--fit` | llama.cpp `moe_cache` | Strata |
|---|---|---|---|
| about 14 to 15 GB | **35.1** t/s (15.4 GB) | 19.2 (16.1 GB) | 33.2 (`--vram-experts-gb 8`, 14.2 GB) |
| about 10 to 12 GB | 9.5 (11.5 GB) | 12.9 (12.0 GB) | **29.0** (`--vram-experts-gb 4`, 10.1 GB) |

With `--fit`, Strata only pays off when a large share of the experts cannot stay on the GPU.
For Inkling UD-Q4_K_XL, that is below about 12 GB of VRAM: there Strata is 3x faster, with
4x the prompt speed. With moderate pressure, llama.cpp `--fit` is level or ahead. P3
auto-selection should therefore use the share of expert bytes that `--fit` would leave in RAM
(the estimator's `host_expert_blocks`), not a plain "does not fit" test.
