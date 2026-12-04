---
id: ALK-US-0148
type: story
title: Unsloth llama.cpp fork engine recipe (latest release)
status: in_review
priority: medium
parent: ALK-EP-0010
milestone: ALK-M-0004
author: mcp
labels: [recipes, engine, fork, inkling]
estimate: 3
created: 2026-12-04T20:51:05Z
updated: 2026-12-04T21:27:25Z
started: 2026-12-04T21:27:17Z
---

## Description

Add `recipes/llama-cpp-unsloth.toml`, a fork engine (ADR 0007) built on `llama-cpp`, pinned to the newest release of github.com/unslothai/llama.cpp. Unsloth's root GGUFs (Unsloth looped layout of Inkling 2 Mini) and the Unsloth-format DSpark drafters only load on this fork.

## Acceptance Criteria

- Prebuilt variants for every asset the release publishes (sha256 from the releases API); source variants where upstream has no binary.
- Opt-in: never chosen automatically except for models whose GGUF layout needs it (see the Inkling catalog story).
- `alkahest engines install llama-cpp-unsloth` lists and installs it; recipe tests pass.

## Notes

Licence MIT (fork of llama.cpp). Research: [[research/inkling-2-mini-strata-harness-adapters]].
