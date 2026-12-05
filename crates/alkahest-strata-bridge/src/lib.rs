//! A llama-server compatible HTTP bridge in front of one `strata-inkling --serve` process.
//!
//! The Strata engine speaks token ids over a stdio line protocol (`alkahest-strata`); Alkahest
//! speaks HTTP to its engines and already knows llama-server's dialect (OpenAI chat
//! completions with `reasoning_content` and `timings`, `/tokenize`, `/apply-template`,
//! `/health`). This crate sits in between (story ALK-US-0154, ADR 0009): it renders and encodes
//! prompts with `alkahest-strata-front`, runs one solo `GEN` at a time on the engine, decodes
//! the generated ids through the Inkling dialect and answers in llama-server's shapes, so
//! Alkahest's OpenAI proxy and its Anthropic and Ollama translators work unchanged.
//!
//! The `alkahest` binary runs it as the hidden subcommand `alkahest __strata-bridge`; the
//! Strata engine adapter (phase P3) launches that subcommand as the engine subprocess.
//!
//! - [`serve`]: start the engine, serve HTTP until shutdown (or until the engine dies, when
//!   [`BridgeConfig::exit_on_engine_failure`] is set), then stop the engine (`STOP`, `QUIT`,
//!   kill).
//! - Routes and the request and response mapping: [`server`], [`request`], [`reply`].
//! - The engine, its FIFO queue and its state: [`engine`].
//!
//! Defaults worth knowing: the reasoning effort is `low` unless the request names one
//! (`reasoning_effort`, `chat_template_kwargs.reasoning_effort` or `enable_thinking`), as in
//! Strata; the temperature is 1.0 (Inkling's model card) unless given; a request without
//! `max_tokens` gets [`DEFAULT_MAX_TOKENS`] or the room left in the context, whichever is
//! smaller.

pub mod engine;
pub mod error;
pub mod export;
pub mod reply;
pub mod request;
pub mod server;
pub mod stop;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub use alkahest_strata::{SpawnConfig, StderrTarget};
use alkahest_strata_front::PromptOptions;
pub use alkahest_strata_front::{ChatTemplate, EffortWord, InklingTokenizer};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

pub use crate::engine::EngineState;
pub use crate::error::{ApiError, BridgeError};

/// `system_fingerprint` and `build_info` of the responses.
pub const FINGERPRINT: &str = concat!("alkahest-strata-bridge-", env!("CARGO_PKG_VERSION"));

/// `max_tokens` of a request that names none, before the cap by the room left in the context.
///
/// llama-server's default is "until the context is full", which for a thinking model can mean
/// minutes of output nobody asked for. 16384 covers Strata's largest thinking budget
/// (`xhigh`/`max`, 16384 tokens) plus most of an answer at the lower levels and stays well
/// inside Inkling's 128 Ki context.
pub const DEFAULT_MAX_TOKENS: u32 = 16_384;

/// The chat template file `strata-inkling --export-tokenizer` writes next to
/// `tokenizer.hf.json`.
pub const EXPORTED_TEMPLATE: &str = "chat_template.jinja";

/// Everything [`serve`] needs.
#[derive(Debug, Clone)]
pub struct BridgeConfig {
    /// How to start the engine (program, `--serve` and its arguments, stderr target).
    pub engine: SpawnConfig,
    /// Inkling's tokenizer.
    pub tokenizer: Arc<InklingTokenizer>,
    /// The chat template.
    pub template: Arc<ChatTemplate>,
    /// Model name in responses and `/v1/models`.
    pub alias: String,
    /// Reasoning effort of a request that names none.
    pub default_effort: EffortWord,
    /// `max_tokens` of a request that names none (capped by the room left in the context).
    pub default_max_tokens: u32,
    /// How long `STOP` + `QUIT` may take on shutdown before the engine is killed.
    pub engine_stop_timeout: Duration,
    /// When set, [`serve`] returns this long after the engine failed (start-up failure or
    /// exit), so the process can exit and its supervisor restart it. `None` keeps serving
    /// (requests answer 502 and `/health` 503).
    pub exit_on_engine_failure: Option<Duration>,
    /// How often an idle engine is checked for an unexpected exit.
    pub monitor_interval: Duration,
}

impl BridgeConfig {
    /// A configuration with the defaults: alias `strata`, effort `low`,
    /// [`DEFAULT_MAX_TOKENS`], a 10 s engine stop timeout, exit 1 s after an engine failure and
    /// a 500 ms monitor interval.
    pub fn new(
        engine: SpawnConfig,
        tokenizer: Arc<InklingTokenizer>,
        template: Arc<ChatTemplate>,
    ) -> Self {
        Self {
            engine,
            tokenizer,
            template,
            alias: "strata".to_owned(),
            default_effort: EffortWord::Low,
            default_max_tokens: DEFAULT_MAX_TOKENS,
            engine_stop_timeout: Duration::from_secs(10),
            exit_on_engine_failure: Some(Duration::from_secs(1)),
            monitor_interval: Duration::from_millis(500),
        }
    }
}

/// Loads the tokenizer (`tokenizer.hf.json`) and the chat template. Without `template`, the
/// template exported next to the tokenizer ([`EXPORTED_TEMPLATE`]) is used.
pub fn load_front(
    tokenizer: &Path,
    template: Option<&Path>,
) -> Result<(InklingTokenizer, ChatTemplate), BridgeError> {
    let tok = InklingTokenizer::from_file(tokenizer).map_err(|source| BridgeError::Front {
        what: "tokenizer",
        path: tokenizer.to_owned(),
        source,
    })?;
    let template_path: PathBuf = match template {
        Some(p) => p.to_owned(),
        None => tokenizer
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(EXPORTED_TEMPLATE),
    };
    let tmpl = ChatTemplate::from_file(&template_path).map_err(|source| BridgeError::Front {
        what: "chat template",
        path: template_path.clone(),
        source,
    })?;
    if !tmpl.is_inkling() {
        tracing::warn!(
            path = %template_path.display(),
            "the chat template does not look like Inkling 2's"
        );
    }
    Ok((tok, tmpl))
}

/// Why [`serve`] returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServeOutcome {
    /// The shutdown future completed.
    Shutdown,
    /// The engine failed and [`BridgeConfig::exit_on_engine_failure`] was set.
    EngineFailed(String),
}

/// Starts the engine and serves the bridge on `listener` until `shutdown` completes (or the
/// engine fails, see [`BridgeConfig::exit_on_engine_failure`]).
///
/// The listener answers at once: `/health` is 503 until the engine prints READY. On the way
/// out, requests in flight are cancelled (`STOP`, drained to `DONE`), the HTTP server drains,
/// then the engine gets `STOP` and `QUIT` and is killed after
/// [`BridgeConfig::engine_stop_timeout`].
pub async fn serve<F>(
    listener: TcpListener,
    config: BridgeConfig,
    shutdown: F,
) -> Result<ServeOutcome, BridgeError>
where
    F: Future<Output = ()> + Send + 'static,
{
    let token = CancellationToken::new();
    let host = engine::EngineHost::start(config.engine, config.monitor_interval, token.clone());
    let prompt = PromptOptions {
        default_effort: config.default_effort,
        literal_tags: config.tokenizer.special_texts(),
        ..PromptOptions::default()
    };
    let state = server::AppState {
        host: Arc::clone(&host),
        front: Arc::new(server::Front {
            tokenizer: config.tokenizer,
            template: config.template,
            prompt,
        }),
        settings: Arc::new(server::Settings {
            alias: config.alias,
            default_max_tokens: config.default_max_tokens,
        }),
        shutdown: token.clone(),
    };
    let app = server::router(state);

    let mut states = host.subscribe();
    let exit_after = config.exit_on_engine_failure;
    let outcome = Arc::new(std::sync::Mutex::new(ServeOutcome::Shutdown));
    let outcome_w = Arc::clone(&outcome);
    let stop = token.clone();
    let signal = async move {
        let engine_failed = async {
            let Some(grace) = exit_after else {
                return std::future::pending::<String>().await;
            };
            let why = loop {
                if let EngineState::Failed(why) = states.borrow_and_update().clone() {
                    break why;
                }
                if states.changed().await.is_err() {
                    return std::future::pending::<String>().await;
                }
            };
            // Lets the failing requests' error responses reach their clients.
            tokio::time::sleep(grace).await;
            why
        };
        tokio::select! {
            () = shutdown => {}
            why = engine_failed => {
                if let Ok(mut o) = outcome_w.lock() {
                    *o = ServeOutcome::EngineFailed(why);
                }
            }
        }
        // Cancels requests in flight so the graceful drain below ends quickly.
        stop.cancel();
    };
    let local = listener.local_addr().ok();
    tracing::info!(addr = ?local, "Strata bridge listening");
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(signal)
        .await;
    token.cancel();
    host.shutdown(config.engine_stop_timeout).await;
    served?;
    let outcome = outcome
        .lock()
        .map(|o| o.clone())
        .unwrap_or(ServeOutcome::Shutdown);
    Ok(outcome)
}
