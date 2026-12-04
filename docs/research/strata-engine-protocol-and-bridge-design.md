# Strata-class MoE serving in Alkahest without Python: source analysis and design

Date: 2026-12-04. Source: `github.com/Niko1221/Strata`, `main` at `f73230dbd` ("Merge v0.2.27"), cloned to
`/tmp/claude-1000/s/013113211058/scratchpad/strata-src` (read only, nothing built or run). Release data: the v0.2.27
`strata-feed.json` (sequence 144) and the package `strata-inkling-0.1.73-linux-x86_64-cuda-cuda13.tar.gz`, both
downloaded and checked (signatures verified with `openssl pkeyutl`, see section 5). All paths below are relative to
the clone unless they start with `crates/` (Alkahest).

Scope: Inkling-2-Mini only (engine `strata-inkling`, arch `inkling2_loop`, engine version 0.1.74 in source, 0.1.73 in
the feed). The generic `strata` engine (Qwen3.8-Flash-Next / Qwen3.6) speaks a related but larger dialect of the same
protocol and is out of scope.

---

## 0. Executive summary

- The engine is **token-in, token-out**. It never sees text or messages: the front tokenizes, renders the chat
  template, sends `GEN <max_new> k=v ... <comma-separated ids>` on stdin and reads `T <id>` / `DONE ...` lines on
  stdout. Everything that is "API" (template, tokenizer, effort, tool-call parsing, thinking budget, stop strings,
  OpenAI/Anthropic shapes) is in Python.
- Everything that is **speed** (expert tiers VRAM/RAM/SSD, CPU computing misses, DFlash 2 drafting and its governor,
  continuous batching 1..64, prefix reuse/checkpoints, conversation parking and disk cache, picture cache, K/V
  formats and offload, multi-GPU) is in the C++ engine and comes for free by supervising it.
- The protocol is small (about 15 verbs), line-based, append-only in practice, and the Inkling engine is buildable
  standalone with CMake. Prebuilt packages are signed (Ed25519) and self-contained (bundle cuBLAS/cudart and libgomp)
  and run without Control.
- The Python front to reimplement for Inkling is roughly 1,500 lines of real logic out of ~17k (server.py and
  frontend.py are mostly generic multi-family plumbing). A Rust bridge is an estimated 3.5-5k lines with tests.
- **Recommendation: option A**, a separate binary `alkahest-strata-bridge` that supervises `strata-inkling --serve`
  over stdio and exposes a llama-server-compatible OpenAI endpoint. Alkahest's supervisor and API layers stay
  unchanged (the bridge is "an engine that speaks HTTP"). Pin one engine version per Alkahest release; gate upgrades
  on a protocol conformance test against a mock and a smoke run. Option B (port into a llama.cpp fork) is a
  multi-month GPU-kernel project and is not recommended.

---

## 1. The `--serve` stdio protocol (strata-inkling)

Authoritative source: `engine/src/inkling2/ink_serve.h` (1,769 lines; header comment lines 1-3 lists the verbs).
Client: `terminal/serve/server.py`, class `StrataEngine` (docstring lines 826-835, spawn at line 952).

### 1.1 Process and framing

- Started as `[exe, "--serve", *args]` with `stdin=PIPE, stdout=PIPE, stderr=<log file>, text=True,
  encoding="utf-8", bufsize=1` (`server.py:952-954`). Working directory = config `cwd`.
- **Framing:** one ASCII line per message, `\n`-terminated (the reader strips trailing `\r`/`\n`,
  `ink_serve.h:398-410`). Fields are separated by single spaces; no quoting. Output lines are written by `proto()`
  with `fputs + fputc('\n') + fflush` (`ink_serve.h:44-55`), buffer **1024 bytes** per output line (so outputs are
  short; inputs are unbounded `std::getline`).
- stdout carries **only** protocol lines; all diagnostics go to stderr (`[ink-serve] ...`, `[InkDFlash2] ...`,
  `[kv] ...`), which Control appends to a log and also scrapes for a few human notes (e.g. "DFlash 2 not loaded",
  `serve/inkling_kind.py:138-146`).
- stdin is read by a detached thread into a queue (`ServeInput`, `ink_serve.h:392-430`); the serve loop polls it
  between decode steps, so commands (STOP, new GEN) are honoured while generating. EOF on stdin = quit after active
  requests finish (`ink_serve.h:1199-1200`).

### 1.2 Start-up and readiness

1. Engine loads weights, expert tiers, drafter, Vision shard (minutes possible; Control's timeout
   `ENGINE_READY_S` = 900 s, `server.py:469`).
2. Prints exactly one `INFO` line then one `READY` line (`ink_serve.h:658-664`):

```
INFO engine=strata-inkling-0.1.74 arch=inkling2_loop backend=cuda model=Inkling-2-Mini-SQv2-20.strata layers=.. visits=.. vocab=200058 chunk=.. batch_slots=1 slot_read=1 shared_prefix=1 kv_dtype=fp8 drafter=dspark drafting=dspark images=1 image_pad=200054 parallel=64 ckpt_key=1 vision_reader=cpu slot_cache_mib=0
READY 131072 stop hold holdb
```

   - `READY <effective_max_ctx> <caps...>`: Control reads `max_context` and the flags `stop`, `hold`, `holdb`
     (`server.py:978-985`). `drafter=dspark` / `drafting=dspark|off` mean "a drafter is present / runs" (historic
     name; the drafter is DFlash 2, `serve/inkling_kind.py:149-160`).
   - Before READY there is no health endpoint: readiness = the READY line; failure = process exit or no READY in the
     window.
3. Optional probes, not used by Control in production: `HELLO` -> `HELLO ok engine=... max_ctx=N parallel=P`;
   `STATS` -> `STATS active_slots=.. max_slots=.. vram_experts=.. ram_experts=.. total_experts=.. kv=.. expert_selections=.. expert_misses=..`
   (`ink_serve.h:1048-1059`). STATS gives the expert-cache hit rate cheaply: useful for Alkahest metrics.

Non-serve helper modes of the same binary (`ink_main.cpp:1254-1267`): `--version`, `--info PATH [--vision V]`
(one `key=value` line: `arch format build layers visits hidden vocab experts eos drafter images image_pad parallel
spec_opts=1 dspark_f32_widen=1`, `ink_main.cpp:60-97`), `--export-tokenizer PATH OUT_DIR` (writes
`chat_template.jinja` and `tokenizer.hf.json` from a `.strata` or `.gguf`, `ink_main.cpp:34-59`), `--selfcheck`,
`--bench`.

### 1.3 Requests

Three request verbs share one parser, `parse_gen_cmd` (`ink_serve.h:312-389`):

```
GEN <max_new> [k=v ...] <ids>                 single stream ("solo"), slot 0
BGEN <slot> <max_new> [k=v ...] <ids>         continuous batching, caller chooses the slot (0..P-1)
GENERATE <req_id> <max_new> [k=v ...] <ids>   extended form, engine picks a free slot (tests only; see 1.8)
```

- `<ids>` is the **last** word: comma-separated int32 token ids, no spaces (`parse_id_list`, 293-309). The engine
  does **not** tokenize. Prompt must be `1 .. max_ctx-1` tokens (`ink_serve.h:880-885`), else `ERR prompt length out of range`.
- `max_new` >= 0 (integer).
- Keys (anything else is **refused** with `ERR unsupported key X`, except `pcie_frac`, `spec_min_p`,
  `prefill_pipe` which are ignored, 379-386):

| key | meaning | engine default |
|---|---|---|
| `temperature=F` | 0 or absent = greedy | 0.0 (`SampleOpts`, 58-74) |
| `top_p=F` | | 1.0 |
| `top_k=N` | clamped 1..128 | 64 |
| `min_p=F` | | 0 |
| `penalty_repeat` / `penalty_freq` / `penalty_present=F` | | 1.0 / 0 / 0 |
| `penalty_last_n=N` | window | 64 |
| `pen_from=N` | penalty window start (Control does not send it to Inkling, `server.py:1497-1503`) | 0 |
| `seed=N` | RNG seed | 20261121 (`ink_serve.h:820`) |
| `image=<pct-encoded path>` | one per picture, prompt order; path of an image file on disk | - |
| `pin=N` | shared-prefix checkpoint boundary (system prompt + tools) | 0 |
| `ckpt=0` | do not replace the slot's prompt-end checkpoint (continuation pass) | 1 |
| `prefill=1` | prefill only | 0 |
| `slot_read=1` | BGEN: read the next turn in the slot that already holds the conversation | 0 |
| `hold=N:ID` | stop with reason `hold` after N tokens unless token is ID (engine supports it; Control does **not** send it to Inkling, see 2.5) | off |

Examples (what Control writes, `server.py:1464`, `1692-1700`):

```
GEN 4096 temperature=1.0 seed=7 200028,200015,...,200019,200021
GEN 2048 temperature=1.0 image=/tmp/strata-img/a1b2.png 200028,...,200054,...,200019
BGEN 3 4096 temperature=1.0 slot_read=1 pin=1874 200028,...
```

### 1.4 Streaming output

Solo (`GEN`):

```
RESUME 3812                      prefix tokens reused from the slot / checkpoint / parked / disk cache (only if > 0), ink_serve.h:1016
IMG 0 32 24 192                  per picture: index, grid_h, grid_w, LM tokens it expands to (ink_serve.h:871)
PP 2048 5120 812.3 2521.4        prompt progress: fed, total, prompt_ms, tok/s (ink_serve.h:1636); repeated
T 200019                         one generated token id per line (ink_serve.h:1691)
T 9906
...
DONE 412 5120 2031.0 9120.5 stop 233 301 3812
```

`DONE <generated> <prompt_tokens> <prompt_ms> <decode_ms> <reason> <drafts_accepted> <drafts_offered> <reused>`
(`finish_req`, `ink_serve.h:783-807`; Control's parser accepts up to 16 positional fields plus `key=value`,
`server.py:1411-1431`, so fields only ever get appended). Reasons: `stop` (EOS/EOT token or anti-loop detector),
`length` (max_new or context), `hold`, `cancel`, `nonfinite` (NaN logits).

Batch (`BGEN`): the first token and admission go on the "control lines", the rest on slot lines
(`ink_serve.h:1700-1725`):

```
PP ...                            (prompt progress while not admitted)
T 200019                          first token (omitted with slot_read=1)
DONE 1 5120 2031.0 0.0 admit 0 0 3812
BADM 3 1                          slot 3 admitted, continues (0 = already finished)
BT 3 9906                         subsequent tokens: BT <slot> <id>
...
BDONE 3 412 stop 9120.5 read=2031.0 drafts=301:233
```

With `slot_read=1` the engine answers `DONE 0 ... admit` + `BADM <slot> 1` immediately (zero head-of-line
blocking, 1135-1140) and every token comes as `BT`.

### 1.5 Stop / abort / unload

- `STOP` cancels the solo request (also sets a flag directly in the reader thread for immediate effect, 404, 1061).
- `BSTOP <slot>` cancels one batch slot; `CANCEL <req_id>` for `GENERATE` (1065-1075).
- A cancelled request finishes with `DONE ... cancel` / `BDONE <slot> .. cancel` (1190), so the client must still
  drain to DONE before reusing the pipe (Control waits up to `DRAIN_TIMEOUT_S` 300 s).
- **There is no LOAD/UNLOAD verb.** Load = start the process; unload = `STOP\nQUIT\n` then wait/kill
  (`server.py:3272`). `QUIT` exits after the loop (`ink_serve.h:1047`). One process = one model.
- `BYIELD` is accepted and ignored; `BCO <slot> <ids>` pre-warms a free slot with a prompt prefix and answers
  `BCOK <slot> <n>` (coalesced prefill, 1076-1102).

### 1.6 Errors

`ERR <text>` on stdout, for parse errors, busy slot, bad picture, prompt too long, K/V that no longer fits
(`ink_serve.h:880-900`, 1105-1144). Not tagged with a slot or request id. `ERR fatal GPU error: ...` is followed by
process exit (1221-1222). Control treats a request-scoped `ERR` as the request's error and a dead process as
"engine died, restart" (`silence_s` watchdog 300 s, `server_parts/base.py:252`).

### 1.7 Images

**Vision is in-process** for Inkling (not the separate `strata-vision` encoder that the Qwen engine uses with
`ENC` lines, `server.py:3779`). The engine is started with `--vision Inkling-2-Mini-Vision-v2.strata`; each
`image=` key names a file; the engine decodes it with `stb_image` (JPEG/PNG/BMP/GIF/TGA...,
`ink_vision.h:274-317`), runs the ViT on GPU or CPU (`--vision-reader auto|gpu|cpu`, rule "CPU below 24 GB",
`ink_serve.h:626`), caches the embedding by SHA-256 of the pixels (`ink_pic_reuse.h`) and **expands each single
pad token 200054 (`<|unused_200054|>`) in the prompt to grid_h*grid_w pad tokens** (`expand_image_pads`,
`ink_vision.h:390-420`). The count of pad tokens must equal the count of `image=` keys. The front only has to:
decode base64/URL, convert formats stb cannot read (WebP/AVIF/TIFF) to PNG, optionally downscale to 0.8 MP
(`inkling_kind.py:468`, `cap_picture` 511-548, because the CPU reader is slow), write a temp file and pass its
percent-encoded path (`encode_path`, 451).

### 1.8 Drafting flags and protocol caveats

- Drafting is a **start-time** choice (`--draft auto|dflash2|on|off`, `--draft-beam N`, `--draft-adapt`,
  `ink_main.cpp:1174-1185`); no per-request key. The engine reports what actually runs in INFO `drafting=`.
- `GENERATE` (the "extended protocol" with request ids) is cleaner for a multiplexing client but is not used by
  Control (only `terminal/serve/test_inkling_e2e.py:458`) and has gaps: `PP`, `RESUME`, `IMG` and `ERR` lines are
  not tagged with the request id, and `hold` is not honoured on that path (1696-1700). **A bridge should use
  `GEN` for one slot and `BGEN` for batching, like Control.**

### 1.9 Protocol stability (git history)

- Generic Strata protocol (`GEN`/`T`/`DONE`/`READY`) exists since the first commit `01529aaa8` (2026-09-24); DONE
  has grown by appending fields (engine 0.1.3, 0.1.31, 0.1.36, 0.1.39; `server.py:1415-1431`), never by reordering.
- `strata-inkling` is two weeks old: `ink_serve.h` has **60 commits** between 2026-11-21 and 2026-12-04 (19 on
  11-23, 14 on 12-02); `ink_main.cpp` 80 commits. Only **13 commits** touched protocol verbs/keys/output lines
  (`git log -G 'proto\("|key == "|r.cmd ==|line == "'`), and all were additions (`ckpt=0`, `pin=`, STATS fields,
  `BCO`, `--vision-reader`, slot parking). The one breaking risk is **strict key validation**: sending a key an older
  engine does not know returns `ERR unsupported key`. Capabilities are advertised in INFO/READY (`ckpt_key=1`,
  `slot_read=1`, `shared_prefix=1`, `images=1`, `stop hold holdb`) and must gate what the bridge sends.
- Control's side for Inkling: `inkling_dialect.py` 12 commits, `inkling_kind.py` 27 commits in the same two weeks.

---

## 2. What server.py does that a Rust front must reimplement (Inkling only)

| Concern | Where in Python | Rust equivalent | Est. Rust LOC |
|---|---|---|---|
| Process spawn, READY wait, INFO parse, restart on death, silence watchdog, log capture | `server.py` `StrataEngine.__init__` 865-1000, `_pump`, `_parse_done` 1411 | tokio `Command` + line codec | 600-800 |
| Request queue (FIFO for `--parallel 1`), batch slot choice with prefix affinity | `pick_slot` 2839, `_slot_prefix` 2787 | slot table keyed by prompt prefix | 300-500 |
| Tokenizer | `tools/strata_tokenizer.py` (721, generic BPE), `tools/inkling_tokenizer.py` (180): o200k byte-level BPE, vocab 200,058, BOS 200028, EOS 200006 `<|content_model_end_sampling|>`, PAD 199999 | `tokenizers` crate (Apache-2.0) loading `tokenizer.hf.json` from `--export-tokenizer` | 150 |
| Streaming detokenizer (UTF-8 boundaries) | `Detokenizer` in server.py | | 80 |
| Chat template | `serve/frontend.py` `ChatTemplate` 51-186: Jinja2 sandbox, `trim_blocks`, `lstrip_blocks`, `loopcontrols`, no-op `{% generation %}` tag (37-44), `tojson(ensure_ascii=False)`, `raise_exception` | `minijinja` (Apache-2.0) + strip `{% generation %}`/`{% endgeneration %}` before compile; template uses only set/if/for/macro, `tojson`, `trim`, `float`, `dictsort` (checked in `terminal/tests/data/inkling/chat_template.jinja`, 137 lines) | 200 |
| Message preparation | `inkling_dialect.prepare_messages` 519-553 (tool-call args JSON string -> object, empty-thinking marker for prefix stability), `_mark_forced_thinking` 558-576 | | 120 |
| Prompt finishing | `finish_prompt` 579-602: append `<|message_model|><|content_text|>` (no tools, effort 0) or empty thinking turn `<|message_model|><|content_thinking|><|end_message|>` (tools, effort 0); nothing when thinking | | 40 |
| Reasoning effort mapping | `EFFORT_LEVEL` 407: none 0, minimal 0.1, low 0.2, medium 0.7, high 0.9, xhigh/max 0.99; default `low` (`STRATA_INKLING_EFFORT`); `enable_thinking:false` = none; passed to the template as `reasoning_effort` + `enable_thinking` (`template_kwargs` 450-459) | | 80 |
| Output dialect -> `<think>`/text/tool_call events | `InklingDialect` 122-380: channel tokens `<|message_model|>`, `<|content_thinking|>`, `<|content_text|>`, `<|content_invoke_tool_json|>` (`{"name","args"}`), `<|content_invoke_tool_text|>`, `<|content_xml|>`, `<|content_tool_error|>`, `<|end_message|>`, `<|content_model_end_sampling|>`; lenient JSON recovery (`_parse_tool_body` 57-120) | a token-level state machine is simpler than Python's text-level one because channel markers are single special tokens | 400-500 |
| Tool-call streaming to OpenAI `tool_calls` deltas, `tool_choice` forcing | `frontend.py` `JsonOutputParser`/`InklingOutputParser` 3111-3212, `force_text` 386-396 | | 300 |
| Thinking budget | `INKLING_BUDGET_BY_EFFORT` (`server_parts/base.py:107`: none/minimal 1024, low 2048, medium 4096, high 8192, xhigh/max 16384), `inkling_default_budget` (`server.py:5049`), wrap-up loop `server.py:6960-6995`: when hidden thinking reaches the budget, `STOP`, then a second `GEN ... ckpt=0` with prompt + generated + `REASONING_WRAP_UP` (`inkling_dialect.py:383`) so the engine continues from the prefix it holds; a second thinking turn gets a shorter budget and the answer opener | | 200 |
| Sampling defaults | `MODEL_CARD_SAMPLING` for Inkling (`server_parts/http_api.py:670-673`): `temperature 1.0` only; engine keeps top_k 64 / top_p 1.0. Unsupported: `logprobs`, `logit_bias` -> 400 (`inkling_kind.py:15-18`) | | 40 |
| Context fit | `max_tokens` shortened to the room left, 400 when the prompt alone does not fit (`server.py` header 17-21) | | 60 |
| Images | `inkling_kind.cap_picture`, `write_images` 594-617, `frontend.images_of` 362 | `image` crate (MIT/Apache) | 150 |
| Stop strings (client `stop`) | server-side text matching | | 60 |
| OpenAI `/v1/chat/completions` (stream + non-stream), `/v1/models`, `/health` | `server_parts/openai_api.py`, `http_api.py` | axum; emit llama-server-shaped chunks incl. `reasoning_content` and `timings` so Alkahest's existing Anthropic/Ollama translators work unchanged (`crates/alkahest-api/src/anthropic/mod.rs:4-8`, `stream.rs:10-12`) | 600-800 |
| `/tokenize`, `/apply-template` (Alkahest calls them on upstreams) | llama-server style | | 80 |

Not needed in the bridge (Alkahest already owns it or it is Control-only): Anthropic and Ollama APIs, Responses API,
MCP, web UI, API keys, telemetry, Prometheus, desktop app, updater, model download, `oomd_pacer`, Windows job
objects, replicas, image generation.

Estimate: **~3,500-4,500 lines of Rust plus ~1,000 of tests** for an Inkling-only bridge with batching, tools,
thinking budget and vision. A first usable slice (solo `GEN`, text + reasoning, no tools, no images) is ~1,500.

---

## 3. Engine flags for Inkling, files and run-config mapping

### 3.1 Files

| File | Source (pinned in `terminal/strata_control/inkling_family.py`) | Size | Flag |
|---|---|---|---|
| `Inkling-2-Mini-SQv2-20.strata` / `SQ-15` / `SQ-10` | `strata-engine/Inkling-2-Mini-Strata@5623ceb4` | 19.37 / 14.35 / 10.47 GB | `--native PATH` |
| GGUF alternatives: `Inkling-2-Mini-GSQ-RCO-IQ3_S.gguf` (ISTA-DASLab, Apache-2.0), `Inkling-2-Mini-UD-Q4_K_XL.gguf` (Unsloth) | pins in `inkling_family.py` (GSQ_*, UNSLOTH_*) | 11.43 / 17.63 GB | `--native PATH` (engine accepts `.strata` v1.1, HF safetensors dir, `.gguf`) |
| Vision shard `Inkling-2-Mini-Vision-v2.strata` | same repo | 636.6 MB | `--vision PATH` |
| DFlash 2 drafter `dflash2.safetensors` (Strata's pre-quantised "mix", 551.6 MB, or the original 990 MB from `incoai/Inkling-2-Mini-DFlash2`, Apache-2.0) | `DFLASH2_*` constants | 0.55 GB | **no flag**: found as sidecar next to the model (`dflash2.safetensors`, or `Inkling-2-Mini-DFlash2.safetensors`, or `STRATA_INK_DFLASH2=<file or dir>`) (`engine/src/inkling2/ink_gguf_loader.h:76-95`, `cuda/ink_dflash2_path.cuh:21-47`) |
| Tokenizer + template | embedded in `.strata` Section 0 and in GGUF metadata | - | `--export-tokenizer MODEL OUT_DIR` once at install |

Alkahest consequence: the store must materialise the drafter beside the model blob (symlink/hardlink in a per-model
directory) or set `STRATA_INK_DFLASH2` in the child environment (preferred: no store layout change).

### 3.2 Serve flags (`ink_main.cpp:1266` plus parser 1086-1191)

```
strata-inkling --serve --native MODEL [--vision VISION] [--vision-reader auto|gpu|cpu] [--vision-idle-s N]
  [--max-context N] [--parallel 1..64] [--gpu N] [--gpus 1..4 | --gpus 1,0] [--layer-split auto|K1,K2]
  [--ep-split F] [--vram-experts-gb F] [--ram-experts-gb F] [--ssd-experts] [--vram-reserve-mib N]
  [--cpu] [--cpu-threads N] [--threads N] [--kv auto|fp16|fp8|k8v8|k8v4] [--kv-offload auto|on|off]
  [--kv-prealloc] [--draft auto|dflash2|on|off] [--draft-beam N] [--draft-adapt] [--draft-cost F]
  [--slot-cache-mib N] [--conversation-cache-dir DIR --conversation-cache-gb N]
  [--tail-role-token ID] [--turbo | --turbo-max] [--fast-kernels] [--no-anti-loop]
```

Expert budgets default to auto when absent (`vram_experts_gb = -1`, `ram_experts_gb = -1` "auto",
`ink_backend.h:42-43`); `--ram-experts-gb 0` means "GPU + SSD only". Environment knobs worth knowing:
`STRATA_INK_TAIL_SKIP`, `STRATA_INK_FAST_KERNELS`, `STRATA_INK_DRAFTER`, `STRATA_INK_DFLASH2`, `IK2_GPUS`,
`IK2_EP_SPLIT`, `CUDA_DEVICE_ORDER=PCI_BUS_ID` (set by Control, `server_parts/engines.py:986`).

### 3.3 Run config -> args

Setup writes `strata-inkling-2-mini-<build>.json` (`terminal/setup.py:12951-12985`):

```json
{"exe": "component:strata-inkling", "args": ["--native", ".../Inkling-2-Mini-SQv2-20.strata", "--max-context", "131072",
  "--vision", ".../Inkling-2-Mini-Vision-v2.strata", "--vision-reader", "cpu", "--vram-experts-gb", "14.42", "--ram-experts-gb", "3.10"],
 "cwd": "...", "tokenizer": ".../packs/inkling-2-mini-sq-20/tokenizer", "model_name": "inkling-2-mini-sq-20",
 "arch": "inkling2_loop", "log": "...", "lib_dirs": [...], "port": 8080, "drafting": "auto", "parallel": 1,
 "backend": "hip|metal|sycl (absent = cuda)", "gpu": 0, "layer_split": "auto", "sampling": {...}}
```

At start `inkling_kind.engine_args` (`serve/inkling_kind.py:239-328`) turns it into the final argv: `parallel` ->
`--parallel N`; multi-GPU `gpu` list -> Main-first `--gpus 1,0` + `--layer-split auto` (CUDA) and drops single-GPU
expert caps; drops `--ram-experts-gb 0` written by old setups; `drafting` -> `--draft dflash2 [--draft-beam 1]
[--draft-adapt]` or `--draft off` (DFlash 2 only if the sidecar has a pinned size, `drafter_args` 122-135); removes
`--vision` when `--info` says `images!=1`; adds `--slot-cache-mib` and `--conversation-cache-dir <state>/conversations/<model>
--conversation-cache-gb 8` (CONVERSATION_CACHE_GB, `inkling_family.py`). Expert caps come from the planner
`inkling_fit.place` (896 lines) and `setup.inkling_expert_flags` (`setup.py:12526-12546`, GB->GiB with round-up).
"auto" drafting runs a measured A/B probe at first start (`strata_control/inkling_probe.py`, 288 lines: engine started
twice, 128 tokens code + chat, drafting kept if gain >= 1.10x).

For Alkahest: defaults (`DEFAULT_CONTEXT` 131072, `DEFAULT_PARALLEL` 1, `MAX_PARALLEL` 64,
`strata_control/inkling_fit.py:51-56`) are fine; the engine's own auto placement is a reasonable first step and the
planner can be ported later from `inkling_fit.py` into `alkahest-sched`'s estimator.

---

## 4. Build

- **Standalone:** `engine/src/inkling2/CMakeLists.txt:1-12` declares `project(strata_inkling VERSION 0.1.74)` when it
  is the top-level source dir, so `cmake -S engine/src/inkling2` works; it is also built from `engine/` with
  `STRATA_BUILD_INKLING2=ON` (default ON, `engine/CMakeLists.txt:1069-1072`). C++20, CUDA 17 standard, CMake >= 3.24.
- **Backends:** `-DSTRATA_ENABLE_CUDA=ON` (`engine/CMakeLists.txt:95`), `-DSTRATA_ENABLE_HIP=ON` (108), experimental
  `-DSTRATA_ENABLE_SYCL=ON` (28), Metal on macOS (`src/inkling2/metal`), CPU-only otherwise (`--cpu`). Presets:
  `cpu-check`, `cpu-check-native`, `cuda-compile`, `hip-compile` (`engine/CMakePresets.json`). Portable x86 baseline
  `-DSTRATA_PORTABLE=ON` (AVX2, runtime ISA dispatch for AVX-512 in `strata_quant`).
- **CUDA archs** (`src/inkling2/CMakeLists.txt:122-132`): toolkit >= 13.0 -> `75;80;86;89;120`; 12.8 -> adds 60, 61, 70;
  older -> up to 89. Override with `-DSTRATA_INK_CUDA_ARCHS` or `CMAKE_CUDA_ARCHITECTURES`. Release scripts:
  `tools/packaging/build_cuda_linux.sh:45-53` (Ninja, `real;last-virtual`). Release packages: CUDA 13.0 (driver >= 580.65)
  and CUDA 12.x (driver >= 575.51).
- **External deps:** CUDA toolkit (cudart, cuBLAS; cuBLASLt is `dlopen`ed, `cuda/ink_cublaslt_dyn.cuh:37`), Threads,
  optional OpenMP (CPU expert loops). Everything else is vendored: Zstandard decompressor (`third_party/zstd-dec`,
  BSD-3), `stb_image.h` (public domain / MIT), `strata_quant` (own code). ggml is vendored
  (`third_party/ggml`, `third_party/strata-ggml`, MIT, pin `3cf03257` of llama.cpp) but **a release engine builds none of
  it** (oracle tests and a non-default CPU path only, `third_party/strata-ggml/UPSTREAM.md`).
- **Size / time:** Inkling CUDA sources ~58k lines of `.cu/.cuh` plus ~14k lines of host C++ (HIP/SYCL/Metal extra).
  The binary is 49 MB (fat binary for 5 SMs). Estimate on a 16-core host: 15-30 min for all archs, 5-10 min for one
  `native` arch (estimate, not measured; nothing was built per the brief).
- **Licences compiled in:** Strata MIT (Niko1221 and contributors; some files carry additional MIT copyright lines,
  e.g. `ink_cold_store.hpp` Harin Mani Karri); kernels adapted from gufo (MIT), libstrix (MIT), tjm8874 DFlash 2
  kernels (MIT, `notices/DFLASH2-TJM8874-MIT.txt`); zstd BSD-3; stb PD/MIT. **No GPL code is compiled in.**
- **Flags:**
  1. The prebuilt Linux package **bundles `libgomp.so.1` (GPL-3.0-or-later WITH GCC-exception-3.1)** and
     `licenses/GPL-3.txt` (see 5). The runtime exception makes linking fine, but Alkahest's rule "no GPL in shipped
     binaries" (suite AGENTS) needs a product-owner ruling. Mitigations: do not redistribute libgomp (rely on the
     system one, present on any glibc distro with GCC runtime), or build with clang + LLVM `libomp` (Apache-2.0 with
     LLVM exception), or build without OpenMP (CMake makes it `QUIET`/optional, `src/inkling2/CMakeLists.txt:55-57`,
     at a CPU-miss speed cost to measure).
  2. NVIDIA cuBLAS/cuBLASLt/cudart are proprietary redistributables under the CUDA EULA (same situation as any CUDA
     llama.cpp build Alkahest recipes already fetch).
  3. Model weights: Inkling-2-Mini (Thinking Machines licence, check), DFlash 2 weights Apache-2.0
     (`notices/INKLING-2-MINI-DFLASH2-APACHE-2.0.txt`), GSQ-RCO and Unsloth GGUF Apache-2.0.

---

## 5. Prebuilt packages

- **Feed:** `strata-feed.json` + `strata-feed.json.sig` in each GitHub release. Signature format
  `{"alg":"ed25519","key_id":"5d1bc23abbeffd0d","value":"<base64>"}` over the **exact bytes** of the feed
  (`tools/packaging/UPDATES.md:23-30`). Public key in `terminal/strata_control/update_keys.json`:
  `KjnXZB0T1r3dmBNot8h+c4rTicRtllg1LH9fUlTw4ZY=` (raw 32-byte Ed25519, base64). **Verified** for the v0.2.27 feed
  (sequence 144). The feed has `sequence` (monotonic, anti-replay) and `expires_at`.
- Inkling packages are in feed member `shape_engines` with `"shape": "inkling2"`, version 0.1.73, for linux-x86_64
  (cuda12, cuda13, hip halo/rx6000/rx7900/rx9070, sycl), windows-x86_64 (cuda12, cuda13, hip rdna2/rdna3/rx9070/strix,
  sycl) and macos-arm64 metal. Note the **packages are hosted on older release tags** (v0.2.25 for 0.1.73): the feed
  is the index, not the release the package lives in. Each entry: `url`, `size`, `sha256` (archive),
  `manifest_sha256`, `archs`, `min_driver`, `build_id`, `installed_bytes`.
- **Package layout** (linux cuda13, 467 MB archive, 646 MB installed, SHA-256 `80ada2c5...` matches the feed):

```
strata-inkling            49 MB  entrypoint
libcublas.so.13           54 MB
libcublasLt.so.13        542 MB
libcudart.so.13          0.7 MB
libgomp.so.1             0.3 MB  (GPL-3.0+ w/ GCC runtime exception)
BUILD.json               {"version":"0.1.73","shape":"inkling2","commit":"5fc48465d8f7","archs":"75;80;86;89;120","cuda":"13.0","portable":true}
SYSTEM-LIBS.txt          libc, libdl, libgcc_s, libm, libpthread, librt, libstdc++ (expected from the OS)
engine-component.json    schema 2 manifest
licenses/                GPL-3.txt, libgomp*.txt, nvidia-cuda-runtime.txt, strata-static-components.txt
```

- **Manifest** (`tools/packaging/ENGINE-COMPONENT.md`): `schema_version 2`, `id` `strata-inkling`, `platform`,
  `backend`, `archs`, `min_driver`, `build_id`, `entrypoint`, `files[] {path, sha256, bytes}` (every file),
  `signature {alg, key_id, value}`, `shape`, `variant`. The signature covers the manifest without `signature` as
  canonical JSON (sorted keys, `,`/`:` separators, UTF-8, `ensure_ascii=False`;
  `strata_control/engine_component.py:402-406`). **Verified** with the same key. Chain: feed sig -> archive sha256 +
  manifest_sha256 -> manifest sig -> per-file sha256.
- **Standalone use:** yes. The binary needs only the libraries beside it (`LD_LIBRARY_PATH` / rpath `$ORIGIN`,
  Control passes `lib_dirs`) and the files in section 3. Nothing in the engine calls Control. The NVIDIA driver must be
  >= `min_driver`.

Alkahest fit: this maps directly onto an `alkahest-recipes` "prebuilt" recipe (download, sha256, unpack) with an
added Ed25519 check (`ed25519-dalek`, BSD-3, or `ring`) and a pinned key, version and per-platform sha256.

---

## 6. Where the performance lives

| Technique | Where | Comes for free with option A? |
|---|---|---|
| Expert tiers VRAM / pinned RAM / SSD, hot-expert promotion, elastic VMM expert pool, 32-token heat tracker | `ink_elastic_sec4.hpp`, `hybrid_doorbell.h`, `ink_cold_store.hpp`, `cuda/ink_hybrid.cuh` | yes |
| CPU computes expert misses concurrently (NUMA-aware pool, AVX2/AVX-512 kernels, CUDA-graph doorbell) | `hybrid_doorbell.h`, `ink_host_avx2.cpp`, `ink_host_avx512*.cpp`, `ink_cpu_backend.cpp` | yes |
| DFlash 2 block drafting, greedy beam/chain and sampled lossless spec, batched drafting | `cuda/ink_dflash2*.cuh`, `cuda/ink_dspark.cuh`, `ink_serve.h:1204-1300`, 1385 | yes |
| Drafting governor (pause drafting when gain < 0.93) | `ink_gov.h`, `--draft-adapt` | yes |
| Drafter on/off decision per card (A/B probe) | `strata_control/inkling_probe.py` (Python) | no: port (~200 LOC) or rely on the governor |
| Prompt lookup / suffix drafting | Qwen engine (`engine/src/spec`, `program/generate.cpp`) and Inkling HIP backends only (`inkling2/hip/*`) | yes where present |
| Big-chunk prefill with expert streaming, MoE prefill kernels | `cuda/ink_moe_prefill.cuh`, `src/prefill/*` | yes |
| Continuous batching 1..64, paged SWA/global K/V, FP8/K8V8/K8V4 K/V, K/V host offload | `ink_batch.h`, `--kv`, `--kv-offload` | yes |
| Prefix reuse: resident prefix, prompt-end checkpoint, shared pinned prefix, slot parking in RAM, conversation cache on disk, picture-embedding cache | `ink_serve.h:886-1016`, `ink_conv_disk.h`, `ink_pic_reuse.h` | yes, **but** hit rate depends on the front: stable rendering (`_mark_forced_thinking`, `finish_prompt`), `pin=` for system+tools, `ckpt=0` on continuation passes, slot affinity in `pick_slot` |
| Coalesced prefill of concurrent requests (`BCO`) | engine + `server.py:2132` | engine part yes, scheduling no |
| Turbo tail-skip, fast kernels per card | `--turbo`, `--fast-kernels` | yes (opt-in) |
| Multi-GPU layer split / expert parallel | `ep_dual_gpu.h`, `src/inkling2/mgpu` | yes |
| VRAM/RAM placement plan (expert caps) | `inkling_fit.py` (Python) | partly: engine auto exists; Python planner is more careful (display reserve, GiB rounding) |
| Thinking budget | Python | no: port (section 2) |

Conclusion: >90% of the speed is in the engine. What the front adds is **cache friendliness** (byte-stable prompts and
slot affinity) and policy (drafter probe, placement). Those must be ported faithfully or the K/V reuse that makes
agent loops fast will silently drop to full re-reads.

---

## 7. Design recommendation for Alkahest

### 7.1 Option A: Rust bridge over the Strata engine (recommended)

```
alkahest (scheduler, API: OpenAI / Anthropic / Ollama / decisions)
   | HTTP (llama-server-compatible OpenAI) on 127.0.0.1:<ephemeral>
alkahest-strata-bridge   (new bin crate, tokio + axum + tokenizers + minijinja + image)
   | stdin/stdout line protocol, stderr -> log
strata-inkling --serve --native ... (prebuilt signed package or source build via recipe)
```

Why a **separate binary** and not a supervisor mode for stdio engines inside Alkahest:

- AGENTS.md rule "engines run as subprocesses speaking HTTP; Alkahest supervises/proxies; no in-process inference" holds
  unchanged: the bridge is the HTTP-speaking engine; the `Engine` trait (`crates/alkahest-engine/src/engine.rs:23-61`)
  only needs a `StrataEngine` that returns a `LaunchSpec` for the bridge with the Strata argv after `--`, HTTP health
  (`ReadyPredicate` on `/health`), and `stop_grace` large enough for QUIT.
- Crash isolation: an engine death or a protocol bug kills the bridge, not the server; the existing restart/orphan
  logic (`crates/alkahest-engine/src/supervisor/`) applies.
- The bridge is testable alone (`alkahest-strata-bridge --mock`) and versioned with the engine pin.
- A generic in-server stdio-supervisor mode would put tokenization and template rendering for one family inside
  `alkahest-api`, which the current design keeps in engines (ADR 0001: the engine renders the template).

Bridge surface (llama-server compatible so `crates/alkahest-api` translators work as-is):
`GET /health` (503 until READY, 200 after), `GET /v1/models`, `GET /props` (n_ctx, chat template), `POST
/v1/chat/completions` (stream with `reasoning_content` deltas, `tool_calls` deltas, `timings` with `prompt_n`,
`cache_n` = RESUME count, `predicted_n`, and `usage`), `POST /tokenize`, `POST /apply-template`, `GET /metrics`
(STATS: expert hit rate, drafts accepted/offered from DONE). `logprobs`/`logit_bias` -> 400, so the decision API
(logit scoring) is unavailable on this engine: declare it in `Capabilities`.

Engine id and formats: new `EngineId::Strata` (opt-in, never auto-selected at first, matching
`ALK-SP-0003.R2` per-model override), formats `.strata` (new `ModelFormat::StrataPack`, magic in the 4 KiB header,
see `tools/inkling_tokenizer.py:_section0`) and GGUF with `general.architecture` = Inkling. Drafter and Vision shard
as companion files in the catalog; pass the drafter via `STRATA_INK_DFLASH2`, never by writing next to a blob in the
store (the Ollama store is read-only by rule).

Scheduler: treat a Strata model as GPU-exclusive with a long first load (expert tiers fill before READY); keep-alive
owned by Alkahest (unload = QUIT).

### 7.2 Option B: port the techniques into a llama.cpp fork

- Mainline llama.cpp already has static expert placement (`-ot`, `--n-cpu-moe`) and MTP/draft models, but not a
  **dynamic** VRAM expert cache with concurrent CPU miss compute, DFlash 2 block-diffusion drafting, per-slot
  checkpoints/parking, or Inkling's looped "visits" architecture tuned kernels. These are tens of thousands of lines
  of CUDA/HIP/Metal in Strata (`src/inkling2` alone ~72k lines for CUDA + host).
- Porting means re-deriving kernels inside ggml's graph model (static graphs, scheduler-owned buffers), maintaining a
  fork against llama.cpp's daily churn, and re-validating numerics per card. Realistic effort: several engineer-months
  per backend, with no guarantee of matching Strata's numbers.
- Advantages: one engine family, upstream GGUF ecosystem, logprobs for the decision API, OSS-only runtime.
- Verdict: not for v1. Revisit only for single techniques that upstream is already moving toward (e.g. DFlash/DSpark
  drafters landing in llama.cpp), tracked by the existing fork-recipe stories.

### 7.3 Risks and mitigations (option A)

| Risk | Evidence | Mitigation |
|---|---|---|
| Protocol churn | 60 commits on `ink_serve.h` in 14 days; 13 touched the wire, all additive | Pin an exact engine version + sha256 per Alkahest release; parse unknown output lines leniently (ignore), positional DONE fields by index with `len` checks; gate every optional key on INFO/READY capability flags; conformance test suite replaying recorded transcripts |
| Strict input keys | `ERR unsupported key` (`ink_serve.h:383-386`) | Send only keys in a per-version allow-list; integration test per pinned version |
| Untagged `ERR`/`PP` lines in batch mode | `ink_serve.h:1105-1144`, 1634-1637 | Use Control's discipline: one "control line owner" at a time (mutex around BGEN admission until `BADM`), like `_exclusive_control` (`server.py:1433-1448`) |
| Cache-hit regressions from prompt rendering differences | Python carries several prefix-stability fixes (#6612, #6627, #7241) | Golden tests: render the same conversations as Strata's Python (fixtures `terminal/serve/chat_golden.json`, `terminal/tests/data/inkling/`) and compare token ids byte for byte; measure `RESUME` counts in an agent loop |
| Template features in minijinja | `{% generation %}` tag, `tojson` without ASCII escaping, `raise_exception` | Pre-strip the tag; custom `tojson`; golden tests |
| Licence of bundled libgomp | section 4 flag 1 | PO decision; prefer system libgomp or source build with LLVM libomp |
| Upstream is a one-owner project moving fast (releases every few days) | feed sequence 144, engine 0.1.74 | Mirror pinned packages in Alkahest's own release assets or verify against the pinned sha256 only; never auto-update |
| Long first start / OOM pacing | `ENGINE_READY_S` 900 s, `oomd_pacer.py` | Bridge health stays 503 with progress from stderr; Alkahest load timeout per engine |
| Python-only policies (drafter probe, placement planner) | `inkling_probe.py`, `inkling_fit.py` | Phase them in after MVP; start with engine auto placement and `--draft-adapt` |

### 7.4 Version pinning

- `recipes/strata-inkling.toml`: engine version `0.1.73` (feed) or source commit; per platform/backend/variant URL,
  archive sha256, `manifest_sha256`, Ed25519 key id `5d1bc23abbeffd0d` and public key; bridge refuses an engine whose
  `--version`/INFO `engine=` differs from the recipe unless `--allow-engine-version`.
- Source-build variant of the recipe: `cmake -S engine/src/inkling2 -B build -G Ninja -DCMAKE_BUILD_TYPE=Release
  -DSTRATA_ENABLE_CUDA=ON -DSTRATA_INK_CUDA_ARCHS=native -DSTRATA_PORTABLE=ON` at a pinned commit (top-level
  `engine/` build if the standalone one turns out to miss targets; to verify in the spike).
- Bridge crate declares the protocol versions it was tested against (`SUPPORTED_ENGINE_VERSIONS`), checked at READY.

### 7.5 Incremental plan (each phase testable)

| Phase | Deliverable | Test / exit criterion |
|---|---|---|
| P0 Spike (ALK-US-0154) | Fetch + verify the linux cuda13 package (Rust: feed sig, sha256, manifest sig); run `strata-inkling --info`, `--export-tokenizer`; drive `--serve` by hand with a tokenized prompt | READY seen, `T` stream decodes to sane text; tok/s vs mainline llama.cpp on the same GGUF (UD-Q4_K_XL) and card; record in `docs/research/` |
| P1 Protocol crate | `alkahest-strata-proto` (or module in the bridge): typed `Command`/`Event`, line codec, version/capability gating, transcript-replay tests; Rust mock engine binary that speaks the protocol (model after `terminal/tools/inkling_mock_engine.py`) | Unit tests on every verb incl. DONE with 9..16 fields, ERR, cancel drain; fuzz the parser |
| P2 Bridge MVP | Solo `GEN`, tokenizer, minijinja template, effort mapping, `finish_prompt`, dialect parser (thinking/text), OpenAI stream/non-stream, `/health`, `/v1/models`, `/tokenize`, `/apply-template`, STOP on client disconnect, QUIT on SIGTERM | Golden prompt-token tests vs Strata fixtures; mock-engine HTTP tests; real-engine smoke behind `ALKAHEST_TEST_GPU=1` |
| P3 Alkahest integration | `EngineId::Strata`, `ModelFormat::StrataPack`, recipe (prebuilt + signature), catalog entries (SQ-10/15/20, GSQ IQ3_S, UD-Q4_K_XL, Vision, DFlash 2 as companions), `STRATA_INK_DFLASH2` env, scheduler exclusivity | `alkahest pull` + `alkahest run inkling-2-mini` end to end; Anthropic and Ollama endpoints work through existing translators |
| P4 Tools and budget | Tool-call parsing and streaming, `tool_choice` forcing, thinking budget wrap-up loop with `ckpt=0`, stop strings, context fit | Tool-call conformance tests (Claude Code / OpenAI SDK shapes); budget test asserts second GEN reuses the prefix (`RESUME` >= previous prompt) |
| P5 Vision | Image parts -> cap to 0.8 MP, PNG conversion, temp files, `image=` keys, pad token insertion | Picture prompts on CPU and GPU reader; picture reuse across turns (RESUME covers pictures) |
| P6 Batching and cache efficiency | `--parallel N`, BGEN with `slot_read=1`, slot affinity, `pin=` for system+tools, slot parking, conversation cache dir under Alkahest state | Agent-loop benchmark: prompt tokens actually read per turn (`DONE` prompt vs reused) within 5% of Strata's Python front |
| P7 Policy ports | Placement planner (port `inkling_fit.py` into the estimator), drafter A/B probe, STATS -> `/metrics`, desktop "Running" view fields | Planner unit tests against Strata's tables; probe result persisted per model+placement |
| P8 Other Strata engines (optional) | Same bridge for `strata-hy4`, `strata-ling32`, generic `strata` (Qwen) with their dialects | Per-family golden tests |

### 7.6 Open questions for the product owner

1. libgomp (GPL-3.0+ with GCC runtime exception) in a redistributed package: accept, use the system library, or require
   a source build with LLVM libomp? Recommendation: use the prebuilt package but delete the bundled libgomp and rely on
   the system one (present on every target distro), recorded in an ADR.
2. Prebuilt packages (fast, signed by a third party) vs source builds in recipes (slow, reproducible)? Recommendation:
   prebuilt for v1 with pinned sha256 and Ed25519 verification, source build as a recipe fallback.
3. Accept that the decision API (logit scoring) is not available on Strata-served models? Recommendation: yes,
   capability-gated.

---

## Appendix A. Key file index (Strata `f73230dbd`)

| Path | Lines | Why |
|---|---|---|
| `engine/src/inkling2/ink_serve.h` | 1,769 | the serve loop and protocol |
| `engine/src/inkling2/ink_main.cpp` | 1,512 | CLI flags, `--info`, `--export-tokenizer` |
| `engine/src/inkling2/ink_vision.h` | 736 | picture decode, pad expansion |
| `engine/src/inkling2/CMakeLists.txt` | 329 | standalone build, CUDA arch defaults |
| `terminal/serve/server.py` | 10,577 | `StrataEngine` 826-3300, sampling keys 1505-1645, budget loop ~6930-7000 |
| `terminal/serve/inkling_dialect.py` | 602 | channel tokens, effort, prompt finishing |
| `terminal/serve/inkling_kind.py` | 645 | engine args, drafter, pictures |
| `terminal/serve/frontend.py` | 3,225 | template env, generic output parsers |
| `terminal/strata_control/inkling_family.py` | 477 | file pins, drafter and vision names |
| `terminal/strata_control/inkling_fit.py` | 896 | placement planner |
| `terminal/strata_control/inkling_probe.py` | 288 | drafter A/B probe |
| `terminal/tools/inkling_tokenizer.py` | 180 | o200k tokenizer, special ids |
| `terminal/tools/inkling_mock_engine.py` | 263 | protocol mock (model for the Rust mock) |
| `tools/packaging/ENGINE-COMPONENT.md`, `UPDATES.md` | - | package manifest and feed signing |
| `terminal/strata_control/update_keys.json` | - | Ed25519 feed key |
