# ADR 0012: LookAtMyQuant packs run on the upstream `lamq` runtime as a venv engine

Status: accepted 2026-12-11. Proposed 2026-12-10; the product owner reviewed and approved
the security-tagged parts (the git requirement form in venv recipes and the companion
downloads) on 2026-12-11 (agentd #3498), after the GPU end to end recorded in
[[development/changes/2026-12-11-lamq-engine]].

- Story: [[ALK-US-0164]]. Plan: [[development/plans/ALK-US-0164-lamq-engine]].
- Requirement: [[ALK-SP-0003]] R2 (engine selection), whose text changes with this ADR.
- Evidence: [[research/lookatmyquant-qwen4-split-rust-engine]] (format analysis, options,
  benchmark of 2026-12-10: 40-42 t/s at 12.2 GiB on an RTX 4000 Ada, the same speed as
  llama.cpp UD-Q4_K_XL with 6-7 GiB less VRAM).

## Context

LookAtMyQuant publishes trellis-quantised packs (Qwen4-35B-A3B and others) as folders that only
its own Python runtime (`lamq`, MIT) loads: no GGUF, no standard safetensors checkpoint. The
packs can name companions in other repositories (an MTP drafter, an n-gram table), and the
runtime downloads them itself on first use. Upstream publishes no releases or wheels.

## Decision

- **Format.** `ModelFormat::Lamq`, detected at pull time by `manifest.json` next to
  `layer_00_packed.safetensors`, accepted only for the formats the adapter knows
  (`qwen4-packed-1`, `qwen4-packed-1-split`); anything else is refused before any weight is
  downloaded. Stored as a snapshot named `hf.co/<org>/<repo>:lamq`.
- **Companions in the store.** The pull also fetches the companions the manifest names (and,
  for whole `qwen4-packed-1` packs, upstream's default MTP repository), each pinned to its own
  revision and verified like any LFS file, into `mtp/` and `ple/` of the same snapshot. The
  engine runs with `HF_HUB_OFFLINE=1` and gets the local paths, so nothing is downloaded
  outside the store. Vision tiers are not pulled and the model is chat-only.
- **Engine.** Built-in engine `lamq` (`ApiDialect::LamqOpenAi`, chat only), selected
  automatically for `Lamq` packs on Linux with NVIDIA and on macOS with Apple Silicon. The
  recipe installs the package into a venv from the upstream repository pinned to a full commit:
  `check_venv` accepts `name[extras] @ git+https://host/path@<40 hex>` besides `==` pins, and
  nothing else (no branches, tags, short hashes, other schemes or option-like names).
- **Memory.** Admission charges `manifest.json` `ram_weights_gb` plus the full-attention K/V
  cache, the drafter when on and 1 GiB of runtime workspace (+5%) to VRAM; split packs add their
  256 MiB cold-expert cache to RAM. Streamed bytes are not charged.

## Consequences

- A second Python engine to supervise (5.5 GB venv with PyTorch), and upstream moves daily:
  the pin moves only with a re-run of the opt-in GPU test.
- The `lamq` server binds its port before its warm-up and answers only after it; health
  probes time out (2 s) until then, within the 900 s start timeout.
- A native Rust engine stays a separate spike ([[ALK-US-0165]]); this ADR does not preclude it.
- Catalog entries for packs are not supported yet (the catalog has no `lamq` format).
