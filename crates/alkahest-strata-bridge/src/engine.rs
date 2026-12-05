//! The one engine process behind the bridge: start-up, state, request serialisation, death
//! detection and shutdown.
//!
//! `--parallel 1`: one solo `GEN` at a time. Requests queue FIFO on a tokio mutex (tokio's
//! mutex is fair, so the queue order is the arrival order). Batching with `BGEN` is phase P6.
//!
//! The engine is never restarted here: when it dies, the state turns
//! [`EngineState::Failed`], requests answer 502 and `/health` 503, and (in the binary) the
//! bridge process exits so Alkahest's supervisor restarts the whole bridge.

use std::sync::Arc;
use std::time::Duration;

use alkahest_strata::{ClientError, EngineProcess, Event, GenOpts, Generation, SpawnConfig};
use alkahest_strata_front::InklingTokenizer;
use tokio::sync::{Mutex, mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::error::ApiError;
use crate::reply::{Delta, Progress, ReplyDecoder, Timings};
use crate::stop::StopMatcher;

/// What the engine is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineState {
    /// Started, READY not printed yet (weights and expert tiers loading).
    Loading,
    /// READY: serving, with the effective context from the READY line.
    Ready {
        /// `READY <max_ctx>`: the prompt must be shorter than this.
        max_ctx: u32,
        /// INFO `vocab=`, when advertised.
        vocab: Option<u32>,
        /// INFO `engine=`, when advertised.
        engine: Option<String>,
    },
    /// The engine failed to start or exited; not restarted.
    Failed(String),
}

/// The engine process and its state.
#[derive(Debug)]
pub struct EngineHost {
    state: watch::Sender<EngineState>,
    process: Mutex<Option<EngineProcess>>,
}

impl EngineHost {
    /// Starts the engine in the background and returns at once, in [`EngineState::Loading`].
    /// A monitor checks every `monitor_interval` whether an idle engine has exited.
    pub fn start(
        cfg: SpawnConfig,
        monitor_interval: Duration,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        let host = Arc::new(Self {
            state: watch::channel(EngineState::Loading).0,
            process: Mutex::new(None),
        });
        let h = Arc::clone(&host);
        tokio::spawn(async move {
            let program = cfg.program.display().to_string();
            tracing::info!(engine = %program, "starting the Strata engine");
            let spawned = tokio::select! {
                r = EngineProcess::spawn(cfg) => r,
                // Dropping the spawn future kills the half-started engine (kill_on_drop).
                () = shutdown.cancelled() => return,
            };
            match spawned {
                Ok(p) => {
                    let caps = p.capabilities();
                    let ready = EngineState::Ready {
                        max_ctx: caps.ready.max_ctx,
                        vocab: caps.info.vocab(),
                        engine: caps.info.engine().map(str::to_owned),
                    };
                    tracing::info!(
                        max_ctx = caps.ready.max_ctx,
                        engine = caps.info.engine().unwrap_or("?"),
                        "Strata engine ready"
                    );
                    *h.process.lock().await = Some(p);
                    h.state.send_replace(ready);
                    h.monitor(monitor_interval, shutdown).await;
                }
                Err(e) => {
                    tracing::error!(error = %e, "the Strata engine did not start");
                    h.state
                        .send_replace(EngineState::Failed(format!("engine did not start: {e}")));
                }
            }
        });
        host
    }

    /// The current state.
    pub fn state(&self) -> EngineState {
        self.state.borrow().clone()
    }

    /// A receiver of state changes.
    pub fn subscribe(&self) -> watch::Receiver<EngineState> {
        self.state.subscribe()
    }

    /// The context size when ready, else the error a request gets: 503 while loading, 502
    /// once the engine has failed.
    pub fn ready_ctx(&self) -> Result<u32, ApiError> {
        match self.state() {
            EngineState::Ready { max_ctx, .. } => Ok(max_ctx),
            EngineState::Loading => Err(ApiError::unavailable("Loading model")),
            EngineState::Failed(why) => Err(ApiError::bad_gateway(why)),
        }
    }

    /// Records the engine's death: drops the process (killing it if it lingers) and moves to
    /// [`EngineState::Failed`].
    fn mark_dead(&self, slot: &mut Option<EngineProcess>, why: String) {
        *slot = None;
        tracing::error!(reason = %why, "the Strata engine is gone");
        self.state.send_replace(EngineState::Failed(why));
    }

    /// Notices an engine that exits while idle (no request would read its closed pipe).
    /// A busy engine is checked by the request that holds it.
    async fn monitor(&self, every: Duration, shutdown: CancellationToken) {
        loop {
            tokio::select! {
                () = tokio::time::sleep(every) => {}
                () = shutdown.cancelled() => return,
            }
            let Ok(mut slot) = self.process.try_lock() else {
                continue;
            };
            let status = match slot.as_mut() {
                Some(p) => p.try_exit_status(),
                None => return,
            };
            if let Some(status) = status {
                self.mark_dead(&mut slot, format!("engine exited ({status})"));
                return;
            }
        }
    }

    /// Stops the engine: `STOP`, `QUIT`, then kill after `timeout`. Waits at most `timeout`
    /// for a request still holding the engine (cancelled requests drain quickly).
    pub async fn shutdown(&self, timeout: Duration) {
        let Ok(mut slot) = tokio::time::timeout(timeout, self.process.lock()).await else {
            tracing::warn!("a request still holds the engine; it is killed on exit");
            return;
        };
        if let Some(p) = slot.take() {
            match p.shutdown(timeout).await {
                Ok(status) => tracing::info!(%status, "Strata engine stopped"),
                Err(e) => tracing::warn!(error = %e, "stopping the Strata engine"),
            }
        }
        if !matches!(self.state(), EngineState::Failed(_)) {
            self.state
                .send_replace(EngineState::Failed("the bridge is shutting down".into()));
        }
    }
}

/// One generation request, ready for the engine.
#[derive(Debug)]
pub struct Job {
    /// Prompt token ids.
    pub ids: Vec<i32>,
    /// `max_new`.
    pub max_new: u32,
    /// Sampling options.
    pub opts: GenOpts,
    /// Attach running timings to every delta (`timings_per_token`).
    pub timings_per_token: bool,
    /// Stop strings matched on the answer text.
    pub stop: Vec<String>,
}

/// What a job reports to the HTTP side.
#[derive(Debug)]
pub enum JobMsg {
    /// The engine is ours and the `GEN` is about to be sent.
    Started,
    /// A piece of the reply, with the running timings when asked for.
    Delta(Delta, Option<Timings>),
    /// The request finished (any reason, cancel included).
    Done {
        /// The engine's account of the generation.
        generation: Generation,
        /// A stop string of the request ended the answer (finish reason `stop`).
        stopped: bool,
    },
    /// The request failed.
    Failed(ApiError),
}

/// Passes `d` through the stop matcher: content is matched (and may be held back or cut),
/// anything else first releases the held content, since a stop string cannot span it. After
/// a match nothing more is sent.
fn route(matcher: &mut StopMatcher, d: Delta) -> Vec<Delta> {
    if matcher.hit() {
        return Vec::new();
    }
    match d {
        Delta::Content(s) => {
            let step = matcher.push(&s);
            if step.emit.is_empty() {
                Vec::new()
            } else {
                vec![Delta::Content(step.emit)]
            }
        }
        other => {
            let held = matcher.flush();
            if held.is_empty() {
                vec![other]
            } else {
                vec![Delta::Content(held), other]
            }
        }
    }
}

/// Runs `job` on the engine, reporting through `tx`. Waits its turn behind earlier requests.
/// The request is cancelled (`STOP`, then drained to its `DONE`) when the receiver of `tx` is
/// dropped (the client went away), `shutdown` fires, or a stop string of the request matches
/// the answer text (see [`crate::stop`]).
pub async fn run_job(
    host: Arc<EngineHost>,
    tokenizer: Arc<InklingTokenizer>,
    job: Job,
    tx: mpsc::UnboundedSender<JobMsg>,
    shutdown: CancellationToken,
) {
    let mut slot = tokio::select! {
        g = host.process.lock() => g,
        () = tx.closed() => return,
        () = shutdown.cancelled() => {
            let _ = tx.send(JobMsg::Failed(ApiError::unavailable("the bridge is shutting down")));
            return;
        }
    };
    let Some(engine) = slot.as_mut() else {
        let why = match host.state() {
            EngineState::Failed(why) => why,
            _ => "the engine is not running".to_owned(),
        };
        let _ = tx.send(JobMsg::Failed(ApiError::bad_gateway(why)));
        return;
    };
    let _ = tx.send(JobMsg::Started);

    let prompt_len = job.ids.len();
    let mut decoder = ReplyDecoder::new(&tokenizer);
    let mut progress = Progress::new(prompt_len);
    let per_token = job.timings_per_token;
    let mut matcher = StopMatcher::new(job.stop);
    let stop_hit = CancellationToken::new();
    let cancel = async {
        tokio::select! {
            () = tx.closed() => {}
            () = shutdown.cancelled() => {}
            () = stop_hit.cancelled() => {}
        }
    };
    let on_event = |ev: &Event| match ev {
        Event::T(id) => {
            progress.token();
            for d in decoder.push(*id) {
                for d in route(&mut matcher, d) {
                    let t = per_token.then(|| progress.snapshot());
                    let _ = tx.send(JobMsg::Delta(d, t));
                }
            }
            if matcher.hit() {
                // `STOP`; the tokens the engine still sends before its `DONE` are dropped.
                stop_hit.cancel();
            }
        }
        Event::Resume(n) => progress.resume(*n),
        Event::Pp(pp) => progress.prompt_progress(pp.ms),
        _ => {}
    };
    let result = engine
        .generate_with(job.max_new, job.opts, job.ids, cancel, on_event)
        .await;
    match result {
        Ok(generation) => {
            let mut tail: Vec<Delta> = decoder
                .finish()
                .into_iter()
                .flat_map(|d| route(&mut matcher, d))
                .collect();
            if !matcher.hit() {
                let held = matcher.flush();
                if !held.is_empty() {
                    tail.push(Delta::Content(held));
                }
            }
            for d in tail {
                let t = per_token.then(|| progress.snapshot());
                let _ = tx.send(JobMsg::Delta(d, t));
            }
            let _ = tx.send(JobMsg::Done {
                generation,
                stopped: matcher.hit(),
            });
        }
        Err(ClientError::Engine(text)) => {
            // `ERR fatal ...` is followed by the engine's exit.
            if text.starts_with("fatal") {
                host.mark_dead(&mut slot, format!("engine error: {text}"));
                let _ = tx.send(JobMsg::Failed(ApiError::bad_gateway(format!(
                    "engine error: {text}"
                ))));
            } else if text.contains("prompt length") {
                let _ = tx.send(JobMsg::Failed(ApiError::bad_request(format!(
                    "engine refused the prompt: {text}"
                ))));
            } else {
                let _ = tx.send(JobMsg::Failed(ApiError::internal(format!(
                    "engine error: {text}"
                ))));
            }
        }
        Err(ClientError::Proto(e)) => {
            let _ = tx.send(JobMsg::Failed(ApiError::bad_request(e.to_string())));
        }
        Err(e) => {
            // Exited, broken pipe, or a cancelled request that never drained: the pipe is no
            // longer usable either way.
            let why = e.to_string();
            host.mark_dead(&mut slot, why.clone());
            let _ = tx.send(JobMsg::Failed(ApiError::bad_gateway(why)));
        }
    }
}
