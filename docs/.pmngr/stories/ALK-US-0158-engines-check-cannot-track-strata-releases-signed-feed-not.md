---
id: ALK-US-0158
type: story
title: engines-check cannot track Strata releases (signed feed, not GitHub releases)
status: triage
priority: low
author: mcp
labels: [engines, strata]
created: 2026-12-05T09:04:07Z
updated: 2026-12-05T09:04:07Z
inbox:
  status: pending
  source: mcp
  received: 2026-12-05T09:04:07Z
---

`cargo xtask engines` / engines-check follows GitHub releases for llama.cpp and the forks. Strata publishes its packages through an Ed25519-signed feed (sequence 144 pinned `strata-inkling` 0.1.73 on release tag `v0.2.25`), so a new Strata build is never reported and `recipes/strata.toml` pins go stale silently.

Proposal: teach engines-check to read the Strata feed, verify its signature with the pinned key, and report a newer `strata-inkling` version with its archive sha256 per variant (cuda12, cuda13, metal).

Found while integrating ALK-US-0154 P3 (2026-12-05).
