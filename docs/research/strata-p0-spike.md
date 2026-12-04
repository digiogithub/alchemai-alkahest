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

## Pending: benchmark (needs the weights)

The go/no-go threshold is that Strata beats llama.cpp b12995 with `moe_cache` by more than
1.5x tokens per second on this card (ADR 0009).

- Both engines run on the same file, `Inkling-2-Mini-UD-Q4_K_XL.gguf` (17.6 GB, pull
  `alkahest/unsloth/inkling-2-mini`). The download waits on the product owner's answer to the
  large-download question.
- Runs:
  - `strata-inkling --bench --native <gguf> --prompt-len 2048 --gen 256`, auto expert
    placement;
  - llama-server with `-m <gguf> --cpu-moe --moe-cache-mib <N>` at N = 8192 and 12288, and
    with `--n-cpu-moe` only (no cache) as the baseline;
  - the same prompt through `/completion`, recording prompt and generation tokens per second;
  - each with and without the DSpark drafter.
