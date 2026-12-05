# 2026-12-05: recipe assets can exclude bundled files (ALK-US-0154)

Part of Strata stage 2, P3 groundwork. Builds on [[0009-strata-class-moe-serving]] and the
plan [[ALK-US-0154-strata-bridge-stage-2]].

## What

- `alkahest_recipes::Asset` has a new field, `exclude: Vec<String>` (serde default, and
  omitted when empty). It lists paths inside the archive, after `strip_components`, that are
  removed right after unpacking.
- The recipe parser refuses entries that are not plain relative paths. `is_plain_relative` is
  exported for that check.
- `install::fetch_and_unpack` removes the excluded files. A missing file is not an error.
- Docs:
  - the module doc example;
  - `docs/book/src/guide/catalogs.md`.

## Why

Strata's prebuilt Linux packages bundle `libgomp.so.1`, which is GPL-3.0 with the GCC
runtime exception. The product owner decided on 2026-12-04 (#2881) that Alkahest uses the
system libgomp and does not redistribute the bundled copy.

The P0 spike verified that `ldd` resolves the system library. The Strata recipe will list
`libgomp.so.1` and its licence files under `exclude`.

## Verification

- New tests:
  - `crates/alkahest-recipes/tests/install.rs#excluded_files_are_not_installed`;
  - `#exclude_entries_must_stay_inside_the_archive`.
- `cargo nextest run -p alkahest-recipes`: 93 passed.
- `fmt` and `clippy` are clean, and the headless build passes.
