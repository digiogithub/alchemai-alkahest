//! A supervised `strata-inkling --serve` process: spawn, readiness, commands, events, solo
//! generation with cancel, shutdown.
//!
//! The engine has no load/unload verb: load is starting the process (READY can take minutes
//! while expert tiers fill), unload is `STOP` + `QUIT` then wait and kill. One process serves
//! one model.

use std::ffi::OsString;
use std::future::Future;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::BufReader;
use tokio::process::{Child, ChildStdin};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::codec::{EventReader, write_line};
use crate::proto::{
    Capabilities, Command, DoneStats, EngineInfo, Event, GenOpts, Image, Pp, ProtoError,
};

/// Events buffered between the stdout reader task and the consumer. When full, the reader
/// stops reading, the pipe fills and the engine blocks on its next line: backpressure rather
/// than unbounded memory.
const EVENT_BUFFER: usize = 4096;

/// How long to wait for the exit status once stdout has closed.
const EXIT_GRACE: Duration = Duration::from_secs(5);

/// Where the engine's stderr (its diagnostics) goes. stdout is reserved for protocol lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum StderrTarget {
    /// Same stderr as this process.
    #[default]
    Inherit,
    /// Discarded.
    Null,
    /// Appended to this file (created if missing).
    File(PathBuf),
}

/// How to start the engine.
#[derive(Debug, Clone)]
pub struct SpawnConfig {
    /// Engine executable.
    pub program: PathBuf,
    /// Arguments, including `--serve`.
    pub args: Vec<OsString>,
    /// Working directory; inherited when `None`.
    pub cwd: Option<PathBuf>,
    /// Extra environment variables.
    pub env: Vec<(OsString, OsString)>,
    /// stderr destination.
    pub stderr: StderrTarget,
    /// Time allowed for `INFO` + `READY`. Strata's own front allows 900 s for big models.
    pub ready_timeout: Duration,
    /// Time allowed, after `STOP`, for a cancelled request to reach its `DONE`. The pipe cannot
    /// be reused before that line arrives.
    pub drain_timeout: Duration,
}

impl SpawnConfig {
    /// A configuration with no arguments, inherited stderr, a 900 s ready timeout and a 300 s
    /// drain timeout (the values Strata's own front uses).
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            stderr: StderrTarget::Inherit,
            ready_timeout: Duration::from_secs(900),
            drain_timeout: Duration::from_secs(300),
        }
    }

    /// Appends one argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Appends several arguments.
    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Sets the stderr destination.
    #[must_use]
    pub fn stderr(mut self, target: StderrTarget) -> Self {
        self.stderr = target;
        self
    }

    /// Sets the readiness timeout.
    #[must_use]
    pub fn ready_timeout(mut self, timeout: Duration) -> Self {
        self.ready_timeout = timeout;
        self
    }

    /// Sets the cancel drain timeout.
    #[must_use]
    pub fn drain_timeout(mut self, timeout: Duration) -> Self {
        self.drain_timeout = timeout;
        self
    }
}

/// Failures of the engine process or of a request on it.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The executable could not be started.
    #[error("cannot start engine {program}: {source}")]
    Spawn {
        /// The executable.
        program: PathBuf,
        /// The OS error.
        source: std::io::Error,
    },
    /// The stderr log file could not be opened.
    #[error("cannot open engine log {path}: {source}")]
    StderrLog {
        /// The log path.
        path: PathBuf,
        /// The OS error.
        source: std::io::Error,
    },
    /// No READY line within the timeout; the process was killed.
    #[error("engine not ready after {0:?}")]
    ReadyTimeout(Duration),
    /// The process exited (or closed stdout) before READY.
    #[error("engine exited before READY ({}){}", fmt_status(.status), fmt_errors(.errors))]
    ExitedBeforeReady {
        /// Exit status, when it could be collected.
        status: Option<ExitStatus>,
        /// `ERR` lines printed before exit.
        errors: Vec<String>,
    },
    /// The process exited (or closed stdout) while serving.
    #[error("engine exited ({})", fmt_status(.status))]
    EngineExited {
        /// Exit status, when it could be collected.
        status: Option<ExitStatus>,
    },
    /// The engine answered `ERR <text>` to the request.
    #[error("engine error: {0}")]
    Engine(String),
    /// The command was refused before sending (capability gate or invalid value).
    #[error(transparent)]
    Proto(#[from] ProtoError),
    /// A cancelled request did not reach its DONE in time; the pipe is no longer usable.
    #[error("cancelled request did not finish within {0:?}")]
    DrainTimeout(Duration),
    /// Any other I/O failure on the pipes or the process.
    #[error("engine I/O: {0}")]
    Io(#[from] std::io::Error),
}

fn fmt_status(status: &Option<ExitStatus>) -> String {
    match status {
        Some(s) => s.to_string(),
        None => "status unknown".to_owned(),
    }
}

fn fmt_errors(errors: &[String]) -> String {
    if errors.is_empty() {
        String::new()
    } else {
        format!(": {}", errors.join("; "))
    }
}

/// The result of one solo generation.
#[derive(Debug, Clone, PartialEq)]
pub struct Generation {
    /// Generated token ids, in order.
    pub tokens: Vec<i32>,
    /// `RESUME n`: prompt tokens reused, when the engine reported any.
    pub resume: Option<u32>,
    /// `IMG` lines, one per picture.
    pub images: Vec<Image>,
    /// The last `PP` line.
    pub last_progress: Option<Pp>,
    /// The DONE line.
    pub done: DoneStats,
    /// `true` when the caller cancelled (STOP was sent).
    pub cancelled: bool,
}

/// A running engine that has printed READY.
#[derive(Debug)]
pub struct EngineProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    events: mpsc::Receiver<Event>,
    caps: Capabilities,
    drain_timeout: Duration,
}

impl EngineProcess {
    /// Starts the engine and waits for `INFO` then `READY`.
    ///
    /// Lines other than INFO/READY before readiness are ignored, except `ERR` lines, which are
    /// reported if the process then exits. A READY without a preceding INFO is accepted with an
    /// empty [`EngineInfo`] (every gated key is then refused). On timeout the process is killed.
    pub async fn spawn(cfg: SpawnConfig) -> Result<Self, ClientError> {
        let stderr = match &cfg.stderr {
            StderrTarget::Inherit => Stdio::inherit(),
            StderrTarget::Null => Stdio::null(),
            StderrTarget::File(path) => {
                let file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map_err(|source| ClientError::StderrLog {
                        path: path.clone(),
                        source,
                    })?;
                Stdio::from(file)
            }
        };
        let mut cmd = tokio::process::Command::new(&cfg.program);
        cmd.args(&cfg.args)
            .envs(cfg.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .kill_on_drop(true);
        if let Some(dir) = &cfg.cwd {
            cmd.current_dir(dir);
        }
        let mut child = cmd.spawn().map_err(|source| ClientError::Spawn {
            program: cfg.program.clone(),
            source,
        })?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "engine stdout not captured")
        })?;

        let (tx, mut rx) = mpsc::channel(EVENT_BUFFER);
        tokio::spawn(async move {
            let mut reader = EventReader::new(BufReader::new(stdout));
            // Ends on EOF or a read error; dropping `tx` tells the consumer the engine is gone.
            while let Ok(Some(ev)) = reader.next_event().await {
                if tx.send(ev).await.is_err() {
                    break;
                }
            }
        });

        let mut info = EngineInfo::default();
        let mut errors = Vec::new();
        let wait_ready = async {
            loop {
                match rx.recv().await {
                    Some(Event::Info(i)) => info = i,
                    Some(Event::Ready(r)) => return Some(r),
                    Some(Event::Err(text)) => errors.push(text),
                    Some(_) => {}
                    None => return None,
                }
            }
        };
        match tokio::time::timeout(cfg.ready_timeout, wait_ready).await {
            Ok(Some(ready)) => Ok(Self {
                child,
                stdin,
                events: rx,
                caps: Capabilities::new(info, ready),
                drain_timeout: cfg.drain_timeout,
            }),
            Ok(None) => {
                let status = wait_status(&mut child).await;
                Err(ClientError::ExitedBeforeReady { status, errors })
            }
            Err(_) => {
                // Best effort: the process may already be gone.
                let _ = child.kill().await;
                Err(ClientError::ReadyTimeout(cfg.ready_timeout))
            }
        }
    }

    /// What the engine advertised in INFO and READY.
    pub fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    /// OS process id, while the process runs.
    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// The exit status if the process has already exited, without waiting. Lets an idle owner
    /// notice an engine that died between requests (no request would read the closed pipe).
    pub fn try_exit_status(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    /// Sends `cmd` after the capability gate ([`Capabilities::check`]).
    pub async fn send(&mut self, cmd: &Command) -> Result<(), ClientError> {
        let line = cmd.encode_for(&self.caps)?;
        self.write(&line).await
    }

    /// Sends `cmd` without the capability gate. Meant for probing and tests; a key the engine
    /// does not know makes it answer `ERR unsupported key X`.
    pub async fn send_unchecked(&mut self, cmd: &Command) -> Result<(), ClientError> {
        self.write(&cmd.encode()).await
    }

    async fn write(&mut self, line: &str) -> Result<(), ClientError> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(ClientError::EngineExited { status: None });
        };
        match write_line(stdin, line).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {
                self.stdin = None;
                let status = wait_status(&mut self.child).await;
                Err(ClientError::EngineExited { status })
            }
            Err(e) => Err(e.into()),
        }
    }

    /// The next event. [`ClientError::EngineExited`] once stdout has closed.
    pub async fn next_event(&mut self) -> Result<Event, ClientError> {
        match self.events.recv().await {
            Some(ev) => Ok(ev),
            None => {
                let status = wait_status(&mut self.child).await;
                Err(ClientError::EngineExited { status })
            }
        }
    }

    /// Runs one solo `GEN` to its DONE.
    pub async fn generate(
        &mut self,
        max_new: u32,
        opts: GenOpts,
        ids: Vec<i32>,
    ) -> Result<Generation, ClientError> {
        self.generate_with(max_new, opts, ids, std::future::pending(), |_| {})
            .await
    }

    /// Runs one solo `GEN`, passing every event to `on_event` (for streaming) and cancelling
    /// when `cancel` completes.
    ///
    /// On cancel, `STOP` is sent and the events are still drained to the `DONE ... cancel`
    /// line, within the configured drain timeout, so the pipe is clean for the next request.
    /// An `ERR` line ends the request with [`ClientError::Engine`]: the engine rejected it and
    /// prints no DONE.
    pub async fn generate_with<C, F>(
        &mut self,
        max_new: u32,
        opts: GenOpts,
        ids: Vec<i32>,
        cancel: C,
        mut on_event: F,
    ) -> Result<Generation, ClientError>
    where
        C: Future<Output = ()>,
        F: FnMut(&Event),
    {
        self.send(&Command::Gen { max_new, opts, ids }).await?;
        tokio::pin!(cancel);
        let mut tokens = Vec::new();
        let mut resume = None;
        let mut images = Vec::new();
        let mut last_progress = None;
        let mut drain_deadline: Option<Instant> = None;
        loop {
            let next = tokio::select! {
                ev = self.events.recv() => ev,
                () = &mut cancel, if drain_deadline.is_none() => {
                    self.write(&Command::Stop.encode()).await?;
                    drain_deadline = Some(Instant::now() + self.drain_timeout);
                    continue;
                }
                () = sleep_until_opt(drain_deadline) => {
                    return Err(ClientError::DrainTimeout(self.drain_timeout));
                }
            };
            let Some(ev) = next else {
                let status = wait_status(&mut self.child).await;
                return Err(ClientError::EngineExited { status });
            };
            on_event(&ev);
            match ev {
                Event::T(id) => tokens.push(id),
                Event::Resume(n) => resume = Some(n),
                Event::Img(img) => images.push(img),
                Event::Pp(pp) => last_progress = Some(pp),
                Event::Done(done) => {
                    return Ok(Generation {
                        tokens,
                        resume,
                        images,
                        last_progress,
                        done,
                        cancelled: drain_deadline.is_some(),
                    });
                }
                Event::Err(text) => return Err(ClientError::Engine(text)),
                _ => {}
            }
        }
    }

    /// Stops the engine: writes `STOP` and `QUIT`, closes stdin, waits up to `timeout`, then
    /// kills. Returns the exit status.
    pub async fn shutdown(mut self, timeout: Duration) -> Result<ExitStatus, ClientError> {
        if let Some(mut stdin) = self.stdin.take() {
            // The engine may already be gone; a broken pipe here is not an error.
            let _ = write_line(&mut stdin, "STOP\nQUIT").await;
        }
        match tokio::time::timeout(timeout, self.child.wait()).await {
            Ok(status) => Ok(status?),
            Err(_) => {
                self.child.kill().await?;
                Ok(self.child.wait().await?)
            }
        }
    }
}

/// Completes at `deadline`, or never when there is none.
async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending().await,
    }
}

/// The exit status once stdout has closed, or `None` if the process lingers past the grace.
async fn wait_status(child: &mut Child) -> Option<ExitStatus> {
    tokio::time::timeout(EXIT_GRACE, child.wait())
        .await
        .ok()
        .and_then(Result::ok)
}
