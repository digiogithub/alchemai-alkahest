# 2026-12-05: Strata stage 2 P1, the stdio protocol crate (ALK-US-0154)

Plan: [[ALK-US-0154-strata-bridge-stage-2]]. ADR: [[0009-strata-class-moe-serving]]. Spec of
the protocol: [[research/strata-engine-protocol-and-bridge-design]], section 1.

## What

There is a new crate, `crates/alkahest-strata`, at about 2,100 lines plus 1,000 of tests. It
adds no new third-party dependency.

- `proto`:
  - `Command` (GEN, BGEN, STOP, BSTOP, QUIT, HELLO, STATS, BCO) and `GenOpts`. Only keys that
    are set are written.
  - `Capabilities::check`, built from INFO and READY. It refuses `ckpt`, `slot_read`, `pin`,
    `image` and `hold` when the engine did not advertise them. Without that check, an engine
    answers an untagged `ERR unsupported key`. It also checks prompt length, the slot against
    `batch_slots`, finite floats, and `pin > 0`.
  - `Event::parse`, which never fails. DONE takes 5 to 16 positional fields plus `key=value`
    pairs, and unknown lines are kept for forward compatibility.
- `codec`: a bounded async line reader. It decodes UTF-8 lossily and cuts overlong lines
  without losing the framing.
- `client::EngineProcess`:
  - spawn, then wait for INFO and READY with a timeout;
  - send with the capability check;
  - `generate_with`, whose cancel sends STOP and still drains to `DONE cancel`;
  - `shutdown`: STOP and QUIT, wait, then kill.
- `strata-mock-engine`, a standard-library-only binary:
  - deterministic output (the prompt reversed);
  - the real engine's BGEN admission sequence;
  - strict key validation;
  - flags for advertised caps, slow tokens and crashes.

## Facts from the real source that the research doc lacked

- INFO `parallel=` is the compiled maximum (64). The configured slot count is `batch_slots=`.
- HELLO also carries `arch=` and `backend=`.
- INFO `drafter=` is `dspark` or `none`.
- `pin` must be greater than 0.
- `pen_from` and `hold` are accepted keys too.
- DONE fields 9 to 15 (`hits`, `lookups`, `ram_blobs`, `file_blobs`, `file_mb`, `prompt_read`,
  `offloaded`) come from the generic engine only.

## Verification

- The crate's tests: 43 passed, also when repeated 5 times. They cover every verb, DONE with
  5 to 16 fields, ERR, unknown lines, a parser that must not panic, and the client against the
  mock: ready, generate, cancel, unsupported key, crash and shutdown.
- On main after integration:
  - `fmt` and `clippy -D warnings` are clean;
  - `nextest` for the workspace: 1577 passed;
  - `check-deps` passes.
- Built by a subagent in its own worktree; the orchestrator reviewed it and cherry-picked it
  onto main.
