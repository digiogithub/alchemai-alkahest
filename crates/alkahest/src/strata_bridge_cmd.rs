//! `alkahest __strata-bridge` (hidden): the llama-server compatible HTTP bridge in front of one
//! `strata-inkling --serve` process (ALK-US-0154, ADR 0009).
//!
//! Not for people: the Strata engine adapter launches this very executable with this
//! subcommand as the model's engine process, so Alkahest supervises an HTTP engine as usual
//! and no second binary ships. It reads no configuration file; everything comes from the
//! command line:
//!
//! ```text
//! alkahest __strata-bridge --host 127.0.0.1 --port N --engine <strata-inkling> \
//!     --tokenizer <tokenizer.hf.json> [--export-from <model>] \
//!     [--template <chat_template.jinja>] [--alias NAME] \
//!     [--log FILE] [--effort LEVEL] [--default-max-tokens N] [--ready-timeout SECONDS] \
//!     -- <engine args, without --serve>
//! ```
//!
//! Exit status: 0 after SIGTERM / Ctrl-C (the engine got `STOP` and `QUIT`), 1 when the
//! engine failed to start or died (the supervisor restarts the bridge), 2 for bad arguments.

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use alkahest_core::config::{LoggingConfig, ServerConfig};
use alkahest_core::logging::{self, LogOptions};
use alkahest_strata_bridge::{
    BridgeConfig, EffortWord, ServeOutcome, SpawnConfig, StderrTarget, load_front,
};
use anyhow::{Context, Result, anyhow};

use crate::cli::{GlobalArgs, StrataBridgeArgs};

/// Runs the bridge until a termination signal or an engine failure.
pub fn run(args: &StrataBridgeArgs, global: &GlobalArgs) -> ExitCode {
    // The supervisor captures stderr; no log file of our own.
    let _guard = logging::init(
        &LoggingConfig::default(),
        Path::new("."),
        &LogOptions {
            verbosity: global.verbose,
            level: global.log_level.clone(),
            stderr: true,
            file: Some(false),
        },
    );
    let prepared = match prepare(args, global) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e:#}");
            return ExitCode::from(2);
        }
    };
    match serve(prepared) {
        Ok(ServeOutcome::Shutdown) => ExitCode::SUCCESS,
        Ok(ServeOutcome::EngineFailed(why)) => {
            eprintln!("error: {why}");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// The parsed command line: where to listen and the bridge configuration.
struct Prepared {
    host: String,
    port: u16,
    config: BridgeConfig,
}

fn prepare(args: &StrataBridgeArgs, global: &GlobalArgs) -> Result<Prepared> {
    // Same `--host` syntax as the other commands (`host`, `host:port`, URL), but no default
    // port: the bridge must never fall back to the server's own port.
    let mut addr = ServerConfig {
        port: 0,
        ..ServerConfig::default()
    };
    if let Some(spec) = &global.host {
        addr.apply_host_spec(spec).context("--host")?;
    }
    if let Some(p) = global.port {
        addr.port = p;
    }
    if addr.port == 0 {
        return Err(anyhow!("--port is required"));
    }
    let effort = EffortWord::from_alias(&args.effort)
        .ok_or_else(|| anyhow!("--effort: unknown level {:?}", args.effort))?;
    if let Some(model) = &args.export_from {
        alkahest_strata_bridge::export::ensure_tokenizer(&args.engine, model, &args.tokenizer)?;
    }
    let (tokenizer, template) = load_front(&args.tokenizer, args.template.as_deref())?;
    // Strata's own front runs `[exe, "--serve", *args]`; a `--serve` in the arguments is the
    // same flag.
    let engine_args: Vec<OsString> = args
        .engine_args
        .iter()
        .filter(|a| a.as_os_str() != "--serve")
        .cloned()
        .collect();
    let stderr = match &args.log {
        Some(path) => StderrTarget::File(path.clone()),
        None => StderrTarget::Inherit,
    };
    let engine = SpawnConfig::new(&args.engine)
        .arg("--serve")
        .args(engine_args)
        .stderr(stderr)
        .ready_timeout(Duration::from_secs(args.ready_timeout));
    let mut config = BridgeConfig::new(engine, Arc::new(tokenizer), Arc::new(template));
    config.alias.clone_from(&args.alias);
    config.default_effort = effort;
    if let Some(n) = args.default_max_tokens {
        config.default_max_tokens = n;
    }
    Ok(Prepared {
        host: addr.host,
        port: addr.port,
        config,
    })
}

fn serve(p: Prepared) -> Result<ServeOutcome> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")?;
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind((p.host.as_str(), p.port))
            .await
            .with_context(|| format!("binding {}:{}", p.host, p.port))?;
        let outcome = alkahest_strata_bridge::serve(listener, p.config, terminated()).await?;
        Ok(outcome)
    })
}

/// Completes on Ctrl-C, or SIGTERM on Unix (what the supervisor sends on stop).
async fn terminated() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot listen for SIGTERM");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
