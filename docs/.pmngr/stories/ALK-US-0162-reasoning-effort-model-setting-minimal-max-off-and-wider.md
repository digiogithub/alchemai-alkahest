---
id: ALK-US-0162
type: story
title: reasoning_effort model setting (minimal..max, off) and wider Ollama think levels
status: in_review
priority: medium
parent: ALK-EP-0005
milestone: ALK-M-0004
author: mcp
labels: [engine, api, desktop, qwen4]
estimate: 2
created: 2026-12-05T14:30:56Z
updated: 2026-12-05T15:28:38Z
started: 2026-12-05T14:30:56Z
---

## Description

Qwen4 has four reasoning efforts (xhigh, high = default, low, off). Requests could already pass an effort (Responses `reasoning.effort`, OpenAI `reasoning_effort` passthrough, Ollama `think: "low"`), but a model had no default effort and Ollama `think` refused `xhigh`.

## Acceptance Criteria

- Model setting `reasoning_effort` (alias `effort`), one of minimal, low, medium, high, xhigh, max, off (`none` = off); the llama.cpp adapter passes `--reasoning-effort <level>` after `--chat-template-kwargs`, or `--reasoning off`.
- Ollama `think` accepts minimal, xhigh and max besides high, medium and low.
- The desktop model settings offer the setting as chips next to Thinking.
