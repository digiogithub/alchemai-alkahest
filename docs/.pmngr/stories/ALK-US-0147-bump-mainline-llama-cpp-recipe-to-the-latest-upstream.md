---
id: ALK-US-0147
type: story
title: Bump mainline llama.cpp recipe to the latest upstream release (Inkling 2 + DSpark)
status: in_review
priority: high
parent: ALK-EP-0010
milestone: ALK-M-0004
author: mcp
labels: [recipes, engine, inkling]
estimate: 2
created: 2026-12-04T20:51:05Z
updated: 2026-12-04T21:27:25Z
started: 2026-12-04T21:27:17Z
---

## Description

Move the `llama-cpp` recipe pin from b12387 to the newest upstream release tag (product owner, 2026-12-04: "the latest version, or rather the last commit"). Upstream publishes one release per merged commit, so the newest `bNNNNN` tag is the last commit with prebuilt binaries. The new pin must contain `inkling2_loop` (ggml-org/llama.cpp#32694), the NVFP4 looped-pass fix (#32704, b12611) and DSpark speculative decoding (#32218, merged 2026-11-24).

Research: [[research/inkling-2-mini-strata-harness-adapters]].

## Acceptance Criteria

- Every variant of `recipes/llama-cpp.toml` points at the new tag with the digests GitHub reports for each asset.
- Asset names that changed upstream are followed; variants upstream dropped are documented.
- Recipe parse tests and the bundled CPU tests pass; `ALKAHEST_TEST_NET=1` install of the CPU variant works.
- A script (`cargo xtask` or `scripts/`) regenerates the recipe for a given tag so the next bump is one command.

## Notes

Implements ALK-SP-0003.R4.
