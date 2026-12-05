# 2026-12-05: Strata stage 2 P2, a llama-server compatible HTTP bridge (ALK-US-0154)

Plan: [[ALK-US-0154-strata-bridge-stage-2]]. Builds on
[[2026-12-05-strata-p1-protocol-crate]] and [[2026-12-05-strata-p2-front-crate]].

## What

- A new crate, `crates/alkahest-strata-bridge`. It is an axum server in front of one
  `strata-inkling --serve` process and speaks the llama-server dialect Alkahest already
  proxies.
  - `/health` and `/v1/health`: 503 until READY, and again after the engine dies.
  - `/v1/models`, `/props`, `/tokenize`, `/detokenize` and `/apply-template`, which the
    Anthropic `count_tokens` uses.
  - `/v1/chat/completions`, streamed or not:
    - `reasoning_content`, `content` and `tool_calls`;
    - `usage`, and llama-server `timings` taken from DONE (`cache_n` is the reused prefix,
      plus the draft counts);
    - `timings_per_token`, which the Anthropic translator needs.
  - Request mapping:
    - render, then encode, in the client's key order;
    - effort from `reasoning_effort` or `chat_template_kwargs`, default low;
    - context fit: a prompt of `max_ctx` tokens or more is a 400, and `max_tokens` is clamped;
      the default is min(16384, the room left);
    - temperature defaults to 1.0 (the model card) and an unset seed is random;
    - 400 for logprobs, logit_bias, `n > 1`, structured output and images.
  - One solo GEN at a time, in FIFO order. A client disconnect sends STOP and drains to DONE.
  - SIGTERM shuts down cleanly (STOP, QUIT, kill after 10 s). When the engine dies, requests
    get 502, `/health` gets 503, and the process exits with 1 so the supervisor restarts it.
- `alkahest __strata-bridge` is a hidden subcommand: one shipped binary, and in P3 the engine
  adapter launches `current_exe()`. The syntax is in `crates/alkahest/src/cli.rs`
  (`StrataBridgeArgs`).
- `alkahest-strata`, additive changes only:
  - the mock engine is now a library module, `mock::run()`, with `--script`,
    `--ready-delay-ms` and `--echo-commands`;
  - new `EngineProcess::try_exit_status()`.
- `THIRD_PARTY_LICENSES` regenerated: `alkahest` now links `tokenizers` and `minijinja`.

## Known gaps

- P3: the engine adapter, recipe, catalog and scheduler. Server-side `stop` strings are also
  scheduled for P3 (decision below).
- P4: forced `tool_choice`, the thinking budget, and tool arguments streamed token by token.
- P5: vision. P6: BGEN batching. P7: `/metrics` from STATS.
- Raw prompts (`/completion`, `/infill`) are not served.

Decision (orchestrator, reversible): the bridge currently ignores client `stop` strings and
logs a warning. They will be implemented as server-side matching in P3, before the engine is
reachable from the catalog, because Modelfile parameters can carry them.

## Verification

- The bridge crate has 18 HTTP tests against a mock engine with a synthetic 200,058-token
  vocabulary. They cover health before and after READY, both chat modes, the finish reasons,
  tool calls, the 400 cases, disconnect leading to STOP, crash leading to 502 and 503, FIFO,
  tokenize and apply-template, and shutdown.
- The bridge also has 9 unit tests, and 2 tests with the real tokenizer.
- On main after integration:
  - `fmt` and `clippy -D warnings` are clean;
  - the workspace `nextest`, with the real tokenizer: 1640 passed;
  - `check-deps`, `notice --check`, `docs-cli --check` and the headless build pass.
- Real engine, RTX 4000 Ada, Strata 0.1.73 cuda13, Inkling UD-Q4_K_XL GGUF:
  - `gpu_smoke::real_engine_answers_through_the_bridge` passed in 36.7 s, including READY;
  - the non-streamed answer was "pong";
  - the streamed request, at low effort, gave a correct reasoning trace and the answer "51";
  - decode ran at 52 t/s on a short reply.
