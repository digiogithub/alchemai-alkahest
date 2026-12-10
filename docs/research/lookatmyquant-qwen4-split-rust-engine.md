# Research: a Rust engine for LookAtMyQuant packs (Qwen4-35B-A3B 3.5+10.6 GB split)

Date: 2026-12-10. Follow-up of [[research/inkling-2-mini-strata-harness-adapters]] (section 4.4).
Related: [[development/changes/2026-12-05-qwen4-support]], [[development/decisions/0009-strata-class-moe-serving]],
[[ALK-SP-0003]].

Sources read: model card and file tree of
`shinmegamiboson/Qwen4-35B-A3B-LookAtMyQuant-3.5-10.6GB` (`manifest.json`, `config.json`,
`layer_00_meta.json`); github.com/ShinMegamiBoson/lookatmyquant at commit `42cd339`
(2026-12-10, MIT, Python): `runtime_cuda/qwen4/{codec,model}.py`, `runtime_cuda/README.md`,
`pyproject.toml`. Weights were not downloaded (18.6 GB, needs product owner confirmation).

## 1. What the artefact is

Not GGUF and not a standard safetensors checkpoint: format `qwen4-packed-1-split`, readable only
by the LookAtMyQuant (`lamq`) runtime.

| Part | Files | Size |
|---|---|---|
| Hot weights in RAM: dense projections, 1,345 hot experts, routers, norms | `layer_XX_packed.safetensors`, `head_packed`, `embed_packed`, `steering`, `luts` | 2.9 GB |
| Cold routed experts (8,895), 4096-byte aligned, per-expert index in `layer_XX_meta.json` (`offset`, `nbytes`, `gu_fmt`, `dn_fmt`, `parts`) | `layer_XX_cold.bin` | 8.55 GB |
| Layer-2 hashed 3-gram embedding table (PLE), streamed with parallel `pread` | `ple_ngram*.bin` | 6.9 GB |

Peak RAM 3.5 GB = hot weights + 256 MB cold-expert LRU + KV. Two router sets in
`steering.safetensors`: `stock` (141 MB flash read per token, 85.17 % on their 263-item set)
and `fast` (59.3 MB/token, 74.90 %). The 11.4 GB whole pack has the same `stock` accuracy.

Architecture (`config.json`, `qwen4_moe`): 40 layers, 3 Gated DeltaNet (linear attention, conv
kernel 4, 16 K / 32 V heads of 128) per 1 full-attention layer (16 Q / 2 KV heads, head 256,
partial mRoPE 0.25, sigmoid output gate, compressed-group indexer: above 2,048 tokens each query
reads at most 2,048 selected tokens); hyper-connections (4 streams, rank-256 mixing); MoE 256
experts top-8 plus a shared expert (intermediate 512); PLE n-gram embedding at layer 2; one MTP
layer; 27-layer vision tower. Vocabulary 248,320.

Weight codecs (`codec.py`, `FMT_TO_ID`):

- `rtrK` (`rtr1`…`rtr5`, fractional `rtr1p5`…`rtr3p5`): trellis codes; a 12-bit window over a
  bit stream advancing K bits per weight (periodic K sequences for fractional rates) indexes a
  4,096-entry f32 LUT, times an f16 row scale. QTIP-style.
- `lm4/5/6/8`: Lloyd-Max scalar codes with a LUT.
- `nvfp4r`: E2M1 plus block scales, with a 16x16 Hadamard per block.
- `fp16`, `mean`.
- Randomised Hadamard rotations: input signs + normalised FWHT before the matvec, output signs
  after (`out_rot`). Rank-16 LoRA corrections on dense linears ("distilled adapters").

The numpy reference decoders (`decode_trellis_np`, `unpack_lm_codes_np`, `fwht_pow2_np`,
`unpack_signs_np`) are short and exact: a Rust port can be tested bit for bit against them.

## 2. What the upstream runtime does today

- Python, `torch==2.14` + Triton on CUDA (SM 80+), MLX on Apple Silicon, a Swift runtime for the
  Inkling split. `lamq serve` exposes OpenAI and Anthropic endpoints, streaming, tools,
  reasoning text.
- Unlike the Inkling split of [[research/inkling-2-mini-strata-harness-adapters]], the Qwen4
  split **does load on CUDA** now (`ColdExpertBlobStore` in `runtime_cuda/qwen4/model.py`).
  But the single-launch fused MoE GEMV is disabled for split packs
  (`if device.type == "cuda" and not self.is_split`): cold experts are `pread` on the CPU,
  parsed with numpy and uploaded per miss. The published H100 / M5 figures (157-163 t/s,
  60-75 t/s) are kernel sums plus overlapped I/O, not end-to-end server numbers.
- Upstream moves daily (pushed the day of this note); the format carries a stage tag
  (`stage6_3p5_10p6gb`, PLE `v2-100m-two-budget`). Expect format churn.

## 3. Options to run it from Alkahest

| Option | What | Effort | Verdict |
|---|---|---|---|
| A. `lamq` venv engine | recipe like vLLM: `pip install git+…lookatmyquant@<commit>[cuda]`, adapter spawns `lamq serve <dir> --device cuda --port N`, proxy OpenAI | 1 story (3-5 pts) plus folder-model pull | Works now on CUDA and Metal. Python + torch (several GB), upstream churn |
| B. Convert to GGUF | dequantise rtr/lm, re-quantise to ggml types | days | Rejected: loses the trellis/distillation quality that is the point; unsloth GGUFs of Qwen4 already run in our llama.cpp engines |
| C. ggml types in a llama.cpp fork | add rtr*/lm*/RHT to ggml, loader for the split | weeks, C++ | Same cost profile as the PrismML fork, but a fork we would own; split streaming fights ggml's mmap model |
| D. Native Rust engine `alkahest-lamq` | own binary, subprocess, speaks the Strata line protocol | 2-4 person-months for text on CPU + CUDA | Strategic option; see section 4 |

## 4. Rust engine design (option D)

Fit with the architecture: engines are subprocesses. The engine should be **token-in /
token-out over the Strata stdio line protocol** ([[research/strata-engine-protocol-and-bridge-design]]):
`alkahest-strata-front` already does the chat template (minijinja) and tokenizer,
`alkahest-strata-bridge` already serves OpenAI over that protocol, and `alkahest-strata` has the
typed client and a mock. The new binary only implements `GEN`/`T`/`DONE` plus capabilities.

Crates (new, all MIT-compatible):

1. `lamq-format`: manifest/config/meta (serde), safetensors via `safetensors` + `memmap2`,
   cold store with `FileExt::read_exact_at` (later `io_uring` / `O_DIRECT`, alignment already
   4096), byte-budgeted LRU, PLE reader with parallel `pread`. Prefetch: experts of layer L+1
   from layer L's router logits.
2. `lamq-codec`: CPU decoders for rtr*, lm*, nvfp4r, signs, FWHT; property tests and golden
   fixtures generated from the numpy reference.
3. `lamq-model`: Qwen4 forward on a small backend trait (`matvec_packed`, `moe_gather`,
   `deltanet_step`, `attn_decode`, `fwht`). Hard parts: Gated DeltaNet chunked prefill and state
   rollback for MTP verification, the compressed-group indexer, hyper-connections, PLE n-gram
   hashing (`compute_qwen4_ngram_ids_np`), router mode switch.
4. Backends: CPU first (AVX2/AVX-512/NEON; ~3 B active params at 2-3 bits is about 1 GB read per
   token, so memory bandwidth, not FLOPs, bounds it; NVMe cold reads 59-141 MB/token are below
   that). CUDA via `cudarc`, loading PTX: upstream already ships `matvec.ptx` and Triton kernels
   that can be AOT-compiled to cubin, which avoids rewriting kernels in the first pass. Metal
   via `metal` crate, porting the MSL strings in `runtime_mlx/turbo4/metal.py`.
5. Oracle tests: run upstream on a tiny synthetic pack (`runtime_cuda/tests/fixture.py`) and
   compare logits per layer.

Phases, each a go/no-go: (1) format + codecs bit-exact, one dense linear and one expert
matvec equal to numpy; (2) CPU full forward, greedy tokens equal to `lamq generate --device cpu`
reference on a prompt; (3) Strata protocol + catalog entry, end-to-end through the bridge;
(4) CUDA kernels; (5) MTP speculative decoding; (6) Metal; vision last.

Risks: upstream format churn (pin per pack revision, reject unknown `format`/`split_tag`), large
Python reference (`model.py` 138 KB) to port faithfully, no public spec of the format beyond code.

## 5. Alkahest changes needed regardless of A or D

- HF pull of a **folder model**: whole repository, detected by `manifest.json` `format`
  (`qwen4-packed-1`, `qwen4-packed-1-split`); new `ModelFormat` variant.
- Engine selection rule in [[ALK-SP-0003]] R2 for LAMQ packs, plus an ADR.
- Memory planning from the manifest: `ram_weights_gb` + cache + KV; cold bytes count against disk,
  not RAM.

## 6. Benchmark on the reference host (2026-12-10)

Product owner decisions of 2026-12-10: download the 11.4 GB pack for a baseline; target is PC only
(no mobile devices), so the split packs only matter for low-memory PCs.

Setup: RTX 4000 SFF Ada 20 GiB, driver 595.104 (CUDA 13.2), venv with
`lookatmyquant[cuda] @ 42cd339` (torch 2.14.0+cu130, Triton 3.8; venv 5.5 GB),
`shinmegamiboson/Qwen4-35B-A3B-LookAtMyQuant-11.4GB` at `f9d2eeb9` (18.4 GB on disk, of which
6.9 GB n-gram table streamed from disk), MTP companion `...-LookAtMyQuant-mtp` (374 MB).
`lamq serve --device cuda --context 32768`, three prompts (17x23 steps, thermos explanation,
iterative Fibonacci), temperature 0, `max_tokens` 768, streaming OpenAI requests, two runs each;
decode t/s = (completion tokens - 1) / time between first and last streamed chunk.

| Engine / settings | Decode t/s | TTFT | VRAM |
|---|---|---|---|
| `lamq`, no MTP (default for this pack: its manifest declares no companion) | 39.9-41.6 | 0.83-0.87 s | 12.2 GiB |
| `lamq --mtp` (3 draft tokens) | 35.9-55.7 (thermos prompt 36, others 48-56) | 0.82-0.96 s | 13.0 GiB |
| llama.cpp b12995 `UD-Q4_K_XL`, 32k (from [[development/changes/2026-12-05-qwen4-support]]) | 41.0-42.4 | | 19.0 GiB |
| the same with `draft = on`, `draft_max = 2` | 45.9-52.0 | | 18.2 GiB |

Observations:

- Same speed class as llama.cpp, with about 6-7 GiB less VRAM: on this card the pack leaves room
  for a second model or a longer context.
- First cold request through `lamq benchmark`: 14.8 s prefill for 37 tokens and 7.6 t/s, Triton
  JIT and graph capture. `lamq serve` warms up at start (52 s load), so a supervised engine must
  not count the first request as a health signal and should keep the process alive.
- With `--mtp` at temperature 0 the outputs differ from the plain run (563 vs 586 tokens on the
  first prompt); the answers stay correct. Upstream calls the verification lossless; the
  difference is most likely batched-verify numerics, not sampling.
- The prompts differ from the 2026-12-05 llama.cpp run and the GGUF is no longer on disk, so the
  comparison is indicative, not paired.

## 7. Recommendation

For the reference host (RTX 4000 Ada 20 GB, 93 GB RAM) the split is the wrong pack: the
11.4 GB whole pack fits in VRAM, keeps the fused CUDA path and has the same `stock` accuracy.
The split matters only for low-memory PCs (no mobile target). Measured (section 6): the
`lamq` engine matches llama.cpp speed with less VRAM, so option A ([[ALK-US-0164]]) is worth
doing. The Rust engine ([[ALK-US-0165]]) would remove Python and torch (5.5 GB venv) but brings
no speed by itself; keep it as a spike behind option A.
