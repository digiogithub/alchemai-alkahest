# Charge private engine memory, not RSS

Date: 2026-12-11. Story: [[ALK-US-0166]]. Found in [[development/changes/2026-12-11-lamq-engine]].
Spec: [[ALK-SP-0004]] R7 (unchanged: it names the processor split, RAM and VRAM, not RSS).

## Why

A lamq model fully on the GPU showed `27.7 GB  51%/49% CPU/GPU` in `alkahest ps`. Its engine
RSS was 13.6 GB, of which 11.8 GB `RssFile` (mmapped safetensors, reclaimable page cache) and
1.7 GB `RssAnon`. The scheduler charged `max(estimate, VmRSS)` as host RAM, so admission
over-charged ~12 GB and the placement label was wrong. Same for every engine that mmaps
weights. Product owner decision 2026-12-11 (agentd #3499): measure anonymous memory for all
engines.

## What changed

- `alkahest_engine::ResourceUsage::private_bytes` (`crates/alkahest-engine/src/supervisor/usage.rs`):
  `RssAnon + RssShmem` from `/proc/<pid>/status` summed over the engine tree on Linux
  (`private_memory`, `parse_private_memory`); the full RSS where the split is not available.
  `rss_bytes` is still sampled.
- Scheduler measured feedback (`scheduler.rs`, load and `refresh_usage`) records
  `private_bytes` as `measured_ram`; `Accounted::ram()` still charges
  `max(estimate, measured)`, so CPU-resident weights stay charged through the estimate.
- Placement label (`ModelStatus::processor`) now comes from the admission split
  (`est_ram`, `est_vram`): a runtime's own host memory does not move weights to the CPU.
  `size_bytes`, `ram_bytes` and `vram_bytes` stay the charged amounts.
- `ModelStatus::rss_bytes` and the `alkahest_model_rss_bytes` metric keep their names (API
  compatibility); their docs now say they carry the private measurement.

## Decision taken on the way

macOS keeps the full RSS: its private footprint (`proc_pid_rusage` `ri_phys_footprint`) needs
FFI, and the workspace denies `unsafe_code`. Accepted by the product owner on 2026-12-11;
revisit if a safe crate
exposes it.

## Verification

- New tests in `usage.rs`: `private_memory_is_anonymous_plus_shmem` (parser, using the lamq
  numbers), `mapped_files_do_not_count_as_private_memory` (a `python3` child maps and touches a
  64 MiB file: RSS >= 64 MiB, private memory at least 32 MiB below RSS; skipped without
  python3), `samples_the_current_process` extended. `crates/alkahest-sched/tests/metrics.rs`:
  a sampled 20 GiB above the estimate is charged but the label stays `100% GPU`.
- Workspace: fmt, clippy `-D warnings`, nextest 1709 passed / 1 skipped, `cargo deny check`,
  `xtask check-deps`, headless build: all pass.
- Not re-run on a real lamq model (the pack was deleted after the ALK-US-0164 end to end);
  with the measured numbers the charge becomes max(0, 1.82 GB) RAM and the label `100% GPU`.
