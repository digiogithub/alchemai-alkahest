---
id: ALK-US-0155
type: story
title: "cargo deny advisories fail: RUSTSEC-2026-0543 (chrono), -0486 (xattr), -0592 (url)"
status: triage
priority: high
author: mcp
labels: [security, deps]
created: 2026-12-04T21:27:25Z
updated: 2026-12-04T21:27:25Z
inbox:
  status: pending
  source: mcp
  received: 2026-12-04T21:27:25Z
---

Found on 2026-12-04 while verifying ALK-US-0147. `cargo deny check advisories` fails on three advisories in the existing Cargo.lock (untouched by that work): RUSTSEC-2026-0543 (chrono), RUSTSEC-2026-0486 (xattr), RUSTSEC-2026-0592 (url). Needs dependency bumps or justified ignores before the next release.
