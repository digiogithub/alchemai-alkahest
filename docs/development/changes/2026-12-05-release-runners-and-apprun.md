# Release workflow: AppRun mode and the retired macos-14 runner

Date: 2026-12-05. Release: v1.7.0. Follows [[2026-12-05-qwen4-support]].

## Why

The tag-driven release run for v1.7.0 failed in two jobs:

- **linux x86_64**: appimagetool's continuous build (since November 2026) refuses an `AppRun`
  below mode 0755:
  `AppRun has mode 0744 (rwxr--r--) ... needs at least 0755`.
  cargo-packager 0.11.8 writes every tool it downloads with mode 0764. Its AppImage script
  then copies `AppRun` into the AppDir with `cp`, and the 022 umask turns 0764 into 0744.
- **macos aarch64**: the job was cancelled before it started. The annotation said
  `The configuration 'macos-14-arm64-us-default' is not supported`, because GitHub retired the
  macos-14 image. The macOS cancellation was not caused by the Linux failure; the matrix has
  `fail-fast: false`.

## What changed

`.github/workflows/release.yml`:

- **AppRun seed step.** A new step, "Seed the AppImage AppRun with mode 0755" (desktop matrix
  entry only), downloads `AppRun-x86_64` into
  `${XDG_CACHE_HOME:-~/.cache}/.cargo-packager/AppImage/` and sets its mode to 0755.
  cargo-packager only downloads tools that are missing from that cache, so it keeps the seeded
  file, and `cp` preserves 0755.
- **Apple Silicon runner.** The aarch64-apple-darwin job runs on `macos-15`.
  `MACOSX_DEPLOYMENT_TARGET` stays `12.0` (and `minimum-system-version = "12.0"`), so the
  minimum supported macOS does not change.

The v1.7.0 tag was not moved. The release was rebuilt from it with `workflow_dispatch`
(`tag=v1.7.0`), which takes the workflow from `main` and the sources from the tag.

## Verification

Release run 47546378921 (`workflow_dispatch`, tag v1.7.0) passed on all five targets and
published the draft.

## Notes

The Dependabot alert GHSA-wrw7-89jp-8q8g (glib 0.18.5, `VariantStrIter`) appears only in
`Cargo.lock`, through tray-icon's Linux GTK backend. That backend is never compiled, as with
RUSTSEC-2024-0370 in `deny.toml`, so no code change is needed.
