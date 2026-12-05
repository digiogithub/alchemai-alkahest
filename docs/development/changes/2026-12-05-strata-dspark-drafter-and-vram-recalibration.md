# 2026-12-05: Strata DSpark drafter, VRAM model recalibrated to file bytes (ALK-US-0154)

Follows [[2026-12-05-strata-p3-integration]]. The product owner chose the drafter as the next
block (answer to Q1 of the P3 report). Plan [[development/plans/ALK-US-0154-strata-bridge-stage-2]].

## Findings

- Strata 0.1.73 no longer drafts with DFlash 2 (`STRATA_INK_DFLASH2`). Its drafter is DSpark:
  `--dspark PATH --draft auto|dspark|off`.
- It cannot read the mainline DSpark layout that the llama.cpp variants ship ("missing
  `fuse_weight`"). It reads `dspark-Inkling-2-Mini-Q8_0_Old.gguf` (0.4 GB, sha256 `2ec78510…`),
  which is in the same pinned Unsloth commit `8078d149`.
- While experts spill to RAM, the engine leaves the drafter dormant
  (`drafter=dspark drafting=off` in INFO), even with `--draft dspark` or `--draft on`.
  `STRATA_INK_DRAFTER=dspark` wakes it.
- Measured on the RTX 4000 Ada (20 GiB), Inkling 2 Mini UD-Q4_K_XL:
  - Raw engine at an 11 GB cap: 35.6 t/s without the drafter, 49.3 t/s with it (293/617 drafts
    accepted), but over Alkahest's budget.
  - At a 4 GB cap: 30.4 against 33.6 t/s.
  - Through Alkahest at the same VRAM budget: without the drafter 35.1 to 35.9 t/s. With it
    forced, two runs: 33.6, 42.6 and 35.7 t/s, then 42.8, 40.9 and 39.7 t/s. That is +5% to +15%
    on average, from -6% on prose to +21% on code.
- **VRAM model bug.** The P3 line `VRAM = trunk + 1.025 cap + 2.71 GB` took the 3.29 GB trunk
  the engine reports, while the scheduler fed it the trunk of the file, 1.82 GB. The file has
  17.62 GB of weights, of which 15.80 GB are experts; the engine widens the trunk on load. The
  charge was therefore about 1.5 GB too low: at cap 10.68 the process used 16,286 MiB. The K/V
  cache was not the cause.

## What changed

- `alkahest-sched::strata`:
  - `VRAM_OVERHEAD_BYTES` goes from 2.71 to 4.18 GB, calibrated in file bytes. The two P0
    points (caps 8 and 4 give 14.2 and 10.1 GB) still hold.
  - Fixtures use the real file sizes.
  - New `DRAFT_VRAM_BYTES` (1.3 GB).
- `alkahest-sched::admission::strata_estimate`:
  - with `draft=on`, the drafter's VRAM comes out of the budget before the expert cap is set;
  - any drafter adds its file size to RAM.
- `alkahest-engine::strata`:
  - `draft` unset passes `--dspark PATH --draft auto`, and the engine decides;
  - `draft=on` passes `--draft dspark` plus `STRATA_INK_DRAFTER=dspark`;
  - `draft=off`, or a model without a drafter, passes `--draft off`.
- Catalog: the `ud-q4_k_xl-strata` variant gains the `_Old` DSpark drafter. `index.toml` was
  regenerated.
- Guide `engines.md`: the drafter paragraph.

## Verification

- Through Alkahest, the charge now matches what the process uses:
  - `draft=on`: 15,710 MiB charged, 15,810 MiB used;
  - `draft` unset: 15,712 MiB charged, 15,816 MiB used.
- New and updated tests:
  - `strata::dspark_drafter_is_passed_and_woken`;
  - drafter assertions in `strata_places_experts_within_the_budget`;
  - `strata_variant_shares_the_blob_and_opts_in` now expects the drafter.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`,
  `cargo xtask check-deps` and the headless build pass.
- `cargo nextest run --workspace --locked`: 1674 passed, 1 skipped.
