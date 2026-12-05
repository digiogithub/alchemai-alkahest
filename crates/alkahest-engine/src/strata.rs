//! The Strata adapter (ALK-US-0154, ADR 0009): `strata-inkling` serves MoE models with the
//! experts tiered over VRAM and RAM, which beats llama.cpp when most experts do not fit on the
//! GPU (Inkling 2 Mini UD-Q4_K_XL at about 10 GB of VRAM: 29.0 against 9.5 tokens per second).
//!
//! `strata-inkling --serve` speaks a stdio token protocol, not HTTP, so the process Alkahest
//! supervises is this very executable running the hidden bridge subcommand, which renders and
//! tokenizes prompts, drives the engine and answers in llama-server's dialect:
//!
//! ```text
//! <alkahest> __strata-bridge --host 127.0.0.1 --port N --engine <install>/strata-inkling \
//!     --tokenizer <cache>/<weights digest>/tokenizer.hf.json --export-from <model.gguf> \
//!     --alias <model> --ready-timeout 900 \
//!     -- --native <model.gguf> --max-context <ctx> --parallel 1 \
//!        [--vram-experts-gb <GB>] [--vram-reserve-mib <MiB>] <extra args>
//! ```
//!
//! | Alkahest | Strata |
//! |---|---|
//! | weights file | `--native` |
//! | `context_length` (default [`STRATA_DEFAULT_CONTEXT`]) | `--max-context` |
//! | one solo request at a time (batching is phase P6) | `--parallel 1` |
//! | the scheduler's expert budget ([`LaunchRequest::vram_experts_bytes`]) | `--vram-experts-gb` (2 decimals, rounded down) |
//! | the scheduler's VRAM margin ([`LaunchRequest::fit_target_mib`]) | `--vram-reserve-mib` |
//!
//! The tokenizer and chat template the bridge needs are exported by the engine
//! (`--export-tokenizer`) into a per-model directory of Alkahest's cache, keyed by the weights
//! digest, on the first launch; the bridge does it (`--export-from`), so this adapter stays a
//! pure description. Nothing is ever written next to the weights.
//!
//! The bundled cuBLAS and cudart sit next to `strata-inkling` (RUNPATH `$ORIGIN`); the
//! recipe's `library_dirs` are also prepended to the library path, which the bridge passes on
//! to the engine. Weights plus expert tiers can take minutes to load, hence the long start
//! timeout; on stop the bridge sends `STOP` and `QUIT` and waits up to 10 s, hence the stop
//! grace above that.
//!
//! Capabilities: chat only (reasoning and tool calls included). No raw completion,
//! embeddings, log probabilities (so no decision API), vision (phase P5) or tokenize endpoint
//! for clients. Selection never picks Strata automatically ([`crate::select`]).

use std::path::PathBuf;
use std::time::Duration;

use alkahest_gguf::ModelFormat;

use crate::capability::{Capabilities, Capability as C};
use crate::engine::Engine;
use crate::error::{EngineError, Result};
use crate::id::{ApiDialect, EngineId};
use crate::launch::{HealthCheck, LaunchRequest, LaunchSpec};
use crate::locator::EngineInstall;

/// Context when the settings name none: Strata's own default (`--max-context`). The scheduler
/// caps it by the model's trained context.
pub const STRATA_DEFAULT_CONTEXT: u64 = 131_072;
/// Seconds the bridge waits for the engine's READY: Strata Control's own limit, since the
/// trunk, the expert tiers and the first K/V allocation can take minutes on a slow disk.
pub const STRATA_READY_TIMEOUT_SECS: u64 = 900;
/// Supervisor start timeout: the bridge's READY wait plus the tokenizer export and margin.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(STRATA_READY_TIMEOUT_SECS + 60);
/// The bridge gives the engine 10 s for `STOP` + `QUIT`; SIGKILL comes after that.
const STOP_GRACE: Duration = Duration::from_secs(15);
/// File name of the exported tokenizer inside the per-model cache directory.
const TOKENIZER_FILE: &str = "tokenizer.hf.json";

/// The Strata engine, launched through `alkahest __strata-bridge`.
#[derive(Debug, Clone)]
pub struct StrataEngine {
    /// The executable that runs the bridge; `None` is the current executable.
    bridge: Option<PathBuf>,
    /// Root of the per-model tokenizer caches.
    tokenizer_cache: PathBuf,
}

impl Default for StrataEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl StrataEngine {
    /// An adapter running the bridge from the current executable, caching tokenizers under the
    /// system temporary directory. The server replaces it with one over Alkahest's cache
    /// directory ([`StrataEngine::with_tokenizer_cache`], done by
    /// [`crate::EngineRegistry::from_config`]).
    pub fn new() -> Self {
        Self {
            bridge: None,
            tokenizer_cache: std::env::temp_dir()
                .join("alkahest-strata")
                .join("tokenizers"),
        }
    }

    /// Caches exported tokenizers under `dir` (`<cache_dir>/strata/tokenizers`).
    pub fn with_tokenizer_cache(mut self, dir: impl Into<PathBuf>) -> Self {
        self.tokenizer_cache = dir.into();
        self
    }

    /// Runs the bridge from `exe` instead of the current executable (tests).
    pub fn with_bridge(mut self, exe: impl Into<PathBuf>) -> Self {
        self.bridge = Some(exe.into());
        self
    }

    /// The tokenizer file of `req`'s model: `<cache>/<weights digest>/tokenizer.hf.json`, or a
    /// directory named after a hash of the weights path when the digest is unknown.
    pub fn tokenizer_path(&self, req: &LaunchRequest) -> PathBuf {
        let key = match req.weights_digest.as_deref() {
            Some(d) if !d.is_empty() => d
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect(),
            _ => format!(
                "path-{:016x}",
                fnv1a(req.model_path.to_string_lossy().as_bytes())
            ),
        };
        self.tokenizer_cache.join(key).join(TOKENIZER_FILE)
    }

    /// The engine arguments after the bridge's `--`. Pure, so tests and `show` can print it.
    pub fn engine_args(req: &LaunchRequest) -> Vec<String> {
        let ctx = req
            .settings
            .context_length
            .filter(|c| *c > 0)
            .unwrap_or(STRATA_DEFAULT_CONTEXT);
        let mut a = vec![
            "--native".to_owned(),
            req.model_path.to_string_lossy().into_owned(),
            "--max-context".to_owned(),
            ctx.to_string(),
            "--parallel".to_owned(),
            "1".to_owned(),
        ];
        if let Some(bytes) = req.vram_experts_bytes {
            a.extend(["--vram-experts-gb".to_owned(), experts_gb(bytes)]);
        }
        if let Some(mib) = req.fit_target_mib {
            a.extend(["--vram-reserve-mib".to_owned(), mib.to_string()]);
        }
        draft_args(req, &mut a);
        a
    }
}

/// The DSpark block drafter (ALK-US-0154). Strata 0.1.73 reads only the older DSpark layout
/// (`dspark-Inkling-2-Mini-Q8_0_Old.gguf`). Measured on Inkling 2 Mini with a 20 GiB card at
/// the same VRAM budget (2026-12-05), forcing the drafter while experts spill to RAM gained
/// +5% and +15% on average in two runs (from -6% on prose to +21% on code), because its 1.3 GB
/// come out of the expert cap. That is too variable to force by default, so:
///
/// - `draft` unset: `--dspark PATH --draft auto`; the engine drafts only when the whole model
///   fits with the drafter (large cards).
/// - `draft=on`: `--draft dspark` plus `STRATA_INK_DRAFTER=dspark`, which forces it.
/// - `draft=off` or no drafter: `--draft off`, so the engine never probes for a sidecar file
///   beside the weights.
fn draft_args(req: &LaunchRequest, a: &mut Vec<String>) {
    match &req.draft_path {
        Some(p) if req.settings.draft != Some(false) => {
            let mode = if forced_draft(req) { "dspark" } else { "auto" };
            a.extend([
                "--dspark".to_owned(),
                p.to_string_lossy().into_owned(),
                "--draft".to_owned(),
                mode.to_owned(),
            ]);
        }
        _ => a.extend(["--draft".to_owned(), "off".to_owned()]),
    }
}

/// Whether `req` forces its DSpark drafter: it has one and `draft=on` is set.
fn forced_draft(req: &LaunchRequest) -> bool {
    req.draft_path.is_some() && req.settings.draft == Some(true)
}

/// `bytes` as Strata's decimal gigabytes with 2 decimals, rounded down so the engine never
/// places more than the scheduler charged.
pub fn experts_gb(bytes: u64) -> String {
    let centi = bytes / 10_000_000;
    format!("{}.{:02}", centi / 100, centi % 100)
}

/// FNV-1a, 64 bits: a stable cache key for a path (not for security).
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// `--host` value of the bridge: IPv6 in brackets, as the host syntax expects.
fn host_arg(host: std::net::IpAddr) -> String {
    match host {
        std::net::IpAddr::V4(v4) => v4.to_string(),
        std::net::IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

impl Engine for StrataEngine {
    fn id(&self) -> EngineId {
        EngineId::Strata
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::of(&[C::Chat])
    }

    fn formats(&self) -> &'static [ModelFormat] {
        &[ModelFormat::Gguf]
    }

    fn dialect(&self) -> ApiDialect {
        ApiDialect::LlamaServer
    }

    fn prepare(&self, req: &LaunchRequest, install: &EngineInstall) -> Result<LaunchSpec> {
        self.check(req)?;
        install.check_runtime()?;
        let program = match &self.bridge {
            Some(p) => p.clone(),
            None => std::env::current_exe().map_err(|source| EngineError::Spawn {
                program: PathBuf::from("alkahest"),
                source,
            })?,
        };
        let mut spec = LaunchSpec::new(
            EngineId::Strata,
            program,
            req.host,
            req.port,
            ApiDialect::LlamaServer,
        );
        spec.working_dir = install.root.clone();
        spec.prepend_library_dirs(&install.library_dirs);
        if forced_draft(req) {
            // Strata leaves DSpark dormant whenever experts spill to the host, and
            // `--draft dspark` alone does not wake it. `draft=on` wakes it (the bridge passes
            // its environment to the engine); see [`draft_args`] for when that pays.
            spec.env
                .insert("STRATA_INK_DRAFTER".to_owned(), "dspark".into());
        }
        let tokenizer = self.tokenizer_path(req);
        spec.arg("__strata-bridge")
            .flag("--host", host_arg(req.host))
            .flag("--port", req.port.to_string())
            .flag("--engine", &install.binary)
            .flag("--tokenizer", &tokenizer)
            .flag("--export-from", &req.model_path)
            .flag("--alias", &req.model)
            .flag("--ready-timeout", STRATA_READY_TIMEOUT_SECS.to_string())
            .arg("--");
        for a in Self::engine_args(req) {
            spec.arg(a);
        }
        for a in &install.extra_args {
            spec.arg(a);
        }
        for a in req.settings.extra_args.iter().flatten() {
            spec.arg(a);
        }
        spec.health = HealthCheck::health_2xx();
        spec.startup_timeout = STARTUP_TIMEOUT;
        spec.stop_grace = STOP_GRACE;
        Ok(spec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn experts_gb_rounds_down_to_centi_gigabytes() {
        assert_eq!(experts_gb(0), "0.00");
        assert_eq!(experts_gb(8_000_000_000), "8.00");
        assert_eq!(experts_gb(4_169_999_999), "4.16");
        assert_eq!(experts_gb(14_337_000_000), "14.33");
    }

    #[test]
    fn tokenizer_key_follows_the_digest() {
        let e = StrataEngine::new().with_tokenizer_cache("/c");
        let mut r = LaunchRequest::new(
            "m",
            "/s/blobs/sha256-ab",
            ModelFormat::Gguf,
            alkahest_gguf::ModelKind::Chat,
        );
        r.weights_digest = Some("sha256:ab".into());
        assert_eq!(
            e.tokenizer_path(&r),
            PathBuf::from("/c/sha256-ab/tokenizer.hf.json")
        );
        r.weights_digest = None;
        let p = e.tokenizer_path(&r);
        let key = p.parent().and_then(|d| d.file_name()).unwrap();
        assert!(
            key.to_string_lossy().starts_with("path-"),
            "{}",
            p.display()
        );
        assert_eq!(p, e.tokenizer_path(&r));
    }
}
