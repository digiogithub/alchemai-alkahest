---
id: ALK-US-0157
type: story
title: Inkling 2 Mini is not marked with the thinking capability
status: triage
priority: medium
author: mcp
labels: [capabilities, inkling]
created: 2026-12-04T22:41:51Z
updated: 2026-12-04T22:41:51Z
inbox:
  status: pending
  source: mcp
  received: 2026-12-04T22:41:51Z
---

`alkahest show` lists completion, vision and tools for Inkling 2 Mini (`inkling2_loop`), but not thinking. Its template has a numeric `reasoning_effort` (default 0.9), and llama.cpp and vLLM both have an inkling reasoning parser. Capability detection needs to recognise the template's `reasoning_effort` / effort_map pattern. Found 2026-12-04; see docs/research/strata-p0-spike.md.
