# Research: Inkling 2 Mini, harness adapters, drafters, LookAtMyQuant and the Strata engine

Date: 4 December 2026. Status: analysis, no code changed. Plan: [[plan/alkahest-v1-plan]].
Related: [[ALK-SP-0003]] (engine selection), [[development/decisions/0007-fork-engines-and-cuda-native]],
[[2026-10-17-llama-server-adapter]], [[2026-10-17-recipe-format-engine-manager]].

Sources read on 2026-12-04: the Hugging Face cards and file lists of `harness-hub/Inkling-2-Mini-pi-adapted`,
`shinmegamiboson/Inkling-2-Mini-LookAtMyQuant-3.9-5.6GB`, `unsloth/Inkling-2-Mini-GGUF` (root, `Mainline_Support/README.md`,
`dspark/README.md`), `strata-engine/Inkling-2-Mini-Strata`; github.com/Niko1221/Strata (README, docs/MODELS.md,
docs/DETAILS.md, docs/TERMINAL_LAUNCH.md, docs/INSTALL.md, release v0.2.27 assets and `strata-feed.json`,
`terminal/serve/server.py`); github.com/ShinMegamiBoson/lookatmyquant (README, pyproject); ggml-org/llama.cpp PRs
#32694, #32704, #32218 and its release list.

## 1. The model family

`thinkingmachines/Inkling-2-Mini` (Apache-2.0, released 2026-11-20): multimodal (text + image in), 26.2B parameters,
3.4B active, MoE 128 experts / 8 per token, 24 layers of which layers 6-17 are a **loop** run 3 times per token
(`loop_config.core_start=6, core_end=18, num_passes=3`), hybrid local/global attention, context up to 1M tokens,
native NVFP4 + MXFP8 checkpoint (~20 GB). GGUF architecture name: `inkling2_loop`.

Two extras ship with the family and matter for serving:

- **Drafter (speculative decoding).** The checkpoint carries a 3-layer block drafter (`mtp_config`, block size 8)
  called **DSpark**. It is a separate small model (0.4-0.75 GB GGUF) that reuses the target's embeddings and LM head.
  Strata uses a different drafter, **DFlash 2** (`strata-engine/Inkling-2-Mini-DFlash2`, 0.55 GB).
- **Reasoning effort is numeric.** The chat template writes `Thinking effort level: <n>`; servers map
  `reasoning_effort` words to numbers (Strata: none/low/medium/high/xhigh; default `low` in Strata, `high` in the
  template).

## 2. The four artefacts the product owner named

| Artefact | What it really is | Format | Runs on |
|---|---|---|---|
| `harness-hub/Inkling-2-Mini-pi-adapted` | **LoRA adapter** (rank ≤ 32, 53 MB) trained with GRPO to drive the `pi` coding agent at effort `high`. Not a separate front model: it changes the base model's weights at runtime. | PEFT safetensors (root) + vLLM-named copy (`vllm/`); GGUF repo `harness-hub/Inkling-2-Mini-pi-adapted-GGUF` has a merged `Q8_0` and an F16 LoRA GGUF | vLLM nightly `--enable-lora --lora-modules`, llama.cpp `--lora`, or merged checkpoint anywhere |
| `unsloth/Inkling-2-Mini-GGUF` | Base model quants UD-IQ1_S … UD-Q8_K_XL (7.8-22.9 GB), `mmproj-*` (vision), DSpark drafters | GGUF, **two layouts**: root files = Unsloth looped layout (needs Unsloth's llama.cpp fork); `Mainline_Support/*.gguf_file` = mainline `inkling2_loop` layout (rename to `.gguf`) | mainline llama.cpp ≥ b12611 (Mainline files); Unsloth prebuilt `b12631-mix-acc0843`+ (root files) |
| `shinmegamiboson/Inkling-2-Mini-LookAtMyQuant-3.9-5.6GB` | Trellis/NVFP4 quant with a RAM/flash **split**: 3.9 GB resident, 5.6 GB cold experts streamed from disk; text only | Custom (`split.json`, `layer_XX_packed.safetensors`, `layer_XX_cold.bin`, …), not GGUF | Only the LookAtMyQuant runtime (`lamq serve`, Python, MIT). The split build runs on **MLX (macOS) and Swift (iOS)** only; the CUDA runtime covers the non-split packed builds |
| `Niko1221/Strata` | Inference engine (MIT) for big MoE models on consumer hardware: expert cache in VRAM, rest in RAM, CPU computes misses; dedicated **`strata-inkling`** engine | `.strata` packs (`strata-engine/Inkling-2-Mini-Strata`: SQ-10/15/20, Vision shard) and GGUF (GSQ-RCO IQ3_S, Unsloth UD-Q4_K_XL) | CUDA 12/13, HIP (several RDNA targets), SYCL, Metal; Linux x64/arm64, Windows x64, macOS arm64 |

## 3. How Strata is built (what we would supervise)

- Two parts: the **engine** (C++ binary, `strata-inkling` for this model, one package per backend, 1-670 MB) and
  **Control** (`strata-control-<ver>-<platform>.tar.gz`, ~96 MB, self-contained Python with entry `strata.py`).
- The engine speaks a **private stdin/stdout protocol** (`strata-inkling --serve …`, started by
  `terminal/serve/server.py` with `subprocess.Popen(stdin=PIPE, stdout=PIPE)`). It has no HTTP of its own.
- `server.py` is the HTTP front: OpenAI `/v1/chat/completions`, `/v1/responses`, Anthropic `/v1/messages`,
  `/v1/models`, `/health`, `/props`, `/slots`, `/metrics`, lazy load (`--lazy`, `POST /v1/load|/v1/unload`), default
  port 8080, optional API key. Start by hand: `server.py --engine strata --config strata-<model>.json`; the supported
  CLI is `strata launch --model-path PATH --port N --no-tui`.
- Distribution: signed feed (`strata-feed.json` + `.sig`, Ed25519) lists engine packages
  (`strata-inkling-0.1.73-linux-x86_64-cuda-cuda13.tar.gz`, …) with SHA-256 and size. Versions move fast
  (0.2.27, 91 tags, 10.5k commits).

## 4. Fit with Alkahest's architecture

Relevant rules: engines are HTTP subprocesses ([[ALK-SP-0003]]); recipes describe prebuilt assets (url + sha256),
`venv` installs (vLLM) or source builds; selection by format/quant with per-model `engine` override; forks are opt-in
engines ([[development/decisions/0007-fork-engines-and-cuda-native]]); Modelfile `ADAPTER` answers 400 today
(`crates/alkahest-api/src/ollama/create.rs`).

### 4.1 Mainline llama.cpp path (cheapest, covers most users)

1. **Move the `llama-cpp` pin** from b12387 to a tag that contains #32694 (`inkling2_loop`), #32704 (NVFP4 scales on
   looped passes, b12611) and #32218 (DSpark, merged 2026-11-24, commit 33aeb17). Re-check that the merged DSpark
   drafter format equals the `Mainline_Support` drafter (the README targets the PR head e4b1cb531).
2. **HF picker** (`crates/alkahest-hf/src/gguf.rs`): in `unsloth/Inkling-2-Mini-GGUF` prefer
   `Mainline_Support/*.gguf_file` over the root files (root = Unsloth layout, wrong output on mainline), store them as
   `.gguf`; keep `mmproj-F16.gguf` as projector. Detect the layout from GGUF metadata (`general.architecture`) and
   refuse the Unsloth layout on mainline with a clear message.
3. **Companion "draft" model.** New optional model role next to the projector: a drafter GGUF with
   `--spec-type draft-dspark -md <path> --spec-draft-n-max N -ngld 99`. Detection: `dspark-*.gguf(_file)` in the same
   repo, or `general.architecture = dflash` / DSpark tensors. Setting `draft = auto|on|off` per model; `auto` only
   when it fits in VRAM (Strata measured that drafting sometimes slows down; Unsloth: N=2-5).
4. **Sampling defaults**: temperature 1.0, top-p 1.0, top-k 0, min-p 0 (model card), `--jinja`.
5. **Reasoning effort mapping** for Inkling's numeric level in the API layer (words → number), like the existing
   per-family dialect code.

### 4.2 LoRA "harness" adapters (`harness-hub/…-pi-adapted`)

Three ways, in order of cost:

- **A. Merged GGUF as a normal model** (`harness-hub/Inkling-2-Mini-pi-adapted-GGUF:Q8_0`): works with 4.1 alone.
  Zero code beyond catalog entries. Recommended first step.
- **B. Runtime LoRA in llama-server**: store the LoRA GGUF as a new layer type (`adapter`), implement Modelfile
  `ADAPTER`, pass `--lora <path>` (or `--lora-scaled`). A model = base digest + adapter digest; same base with and
  without adapter are two models that could share one process later (llama-server supports per-request LoRA scale via
  `/lora-adapters`; first version: one process per model). Adapter base must match: check the adapter's
  `adapter.lora.*`/`general.base_model` against the base GGUF and warn when the base quant is below Q8_0 (card: "lower
  quants drift").
- **C. vLLM runtime LoRA**: `--enable-lora --max-lora-rank 32 --lora-modules name=path` with the `vllm/` copy. Needs
  a vLLM nightly for Inkling (our pin is 0.11.0) and the native safetensors checkpoint; Linux + NVIDIA only. Defer.

The adapter's own instructions also matter for the API: pi must use `"api": "openai-completions"` (Chat Completions,
not Responses), effort `high`, 32k output per turn, 131k context. Alkahest already serves Chat Completions; a model
profile can set `num_ctx = 131072` and default effort `high` for this model.

### 4.3 Strata as a new engine (`strata`)

Recommended shape: supervise **Strata Control's HTTP server**, not the engine binary. Reimplementing the private
stdio protocol in Rust would couple us to an undocumented, fast-moving interface.

- **Engine id** `strata` (new `EngineId`, opt-in like the forks; never auto-selected at first). Formats: `.strata`
  (new `ModelFormat::StrataPack`, detected by extension/magic) and GGUF `inkling2_loop`. Dialect: OpenAI (and
  Anthropic passthrough if we want).
- **Recipe** `recipes/strata.toml` of a new kind "composite": Control package (per platform) + engine package (per
  platform and backend: `cuda-cuda12|cuda13`, `hip-<target>`, `sycl`, `metal`), both pinned by URL + SHA-256 from
  the feed of one release. Optionally verify the feed's Ed25519 signature with the key Strata publishes
  (`terminal/strata_control/update_keys.json`). Unpack them in the layout Control expects
  (`components/shapes/inkling2/engine/<package>/engine-component.json`) under our engines dir, with
  `XDG_DATA_HOME`/`XDG_STATE_HOME` pointed inside it so Strata never writes into the user's own Strata install.
- **Launch**: `strata launch --model-path <blob path> --port <ephemeral> --access local --no-tui --yes` or
  `server.py --engine strata --config <generated json>`; spike decides which is stable. Health: `GET /health`
  (`"loaded"`). Stop: SIGTERM (Strata documents a clean stop in < 5 s). Keep-alive: our scheduler owns unload; set
  Strata's own `idle_unload_s` off.
- **Files beside the model**: Strata wants the Vision shard and `dflash2.safetensors` next to the pack. Our store is
  content-addressed, so the adapter has to pass explicit paths or build a per-model directory of symlinks under the
  engines/state dir (never under the Ollama store).
- **Memory planning**: Strata does its own VRAM/RAM split and starts a speed test on first run; our scheduler must
  treat a Strata model as "uses all GPU" (exclusive) and accept a long first start.
- **Licences**: Strata MIT (ggml MIT; a font under OFL; one vector under Qwen Community Licence, only relevant to
  Qwen). Packs Apache-2.0. Downloaded at install, not shipped: NOTICE entry, no bundling.
- **Risks**: velocity (weekly releases, feed format may change), large downloads (engine 0.5-0.8 GB on CUDA, models
  10-20 GB: confirm with the product owner per [[AGENTS]] §9), Python inside Control (self-contained, but a second
  runtime to supervise), Windows path differences.

### 4.4 LookAtMyQuant 3.9+5.6 GB split

Runtime is `lamq serve` (Python, MIT; OpenAI + Anthropic endpoints, default port 8080). The split build runs only on
Apple Silicon (MLX) and iOS; the CUDA runtime does not load the split format. Integration = a `venv` recipe like vLLM
(`pip install git+https://github.com/ShinMegamiBoson/lookatmyquant.git@<commit>`, `bin/lamq`), variant `metal` only
for the split, plus a HF "folder model" import (the whole repo is the model, 87 files). Low value for Linux/Windows
users; worthwhile only if macOS low-memory devices are a target.

## 5. Recommended order

1. llama.cpp pin bump + Inkling catalog entries (Unsloth Mainline_Support, harness merged Q8_0) + sampling and effort
   defaults. Small, testable, covers CPU/CUDA/Vulkan/ROCm/Metal.
2. Drafter companion role (DSpark) in the llama-server adapter.
3. LoRA adapters: store layer, Modelfile `ADAPTER`, `--lora`.
4. Spike: Strata as a supervised engine on the reference CUDA host (launch form, health, stop, paths, VRAM); ADR.
5. Strata recipe + adapter (opt-in).
6. LookAtMyQuant `venv` recipe, macOS only (optional).

## 6. Open questions for the product owner

- Is the "harness model" meant as the LoRA (as published) or as a separate front model (router/drafter)? The
  published artefact is a LoRA; the only "model in front" in this family is the speculative drafter.
- Strata: opt-in engine only, or auto-selected for `.strata` packs? Accept supervising a Python front?
- LookAtMyQuant split: in scope (macOS only) or not?
