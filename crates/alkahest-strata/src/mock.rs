//! The mock engine behind the `strata-mock-engine` binary: a stand-in for
//! `strata-inkling --serve` with deterministic output.
//!
//! It is a library module (one entry point, [`run`]) so that another crate's tests can build
//! the same engine as a `[[bin]]` of their own: Cargo only exposes `CARGO_BIN_EXE_*` for the
//! binaries of the crate under test. Standard library only.
//!
//! Speaks the same stdio line protocol (INFO, READY, GEN, BGEN, STOP, BSTOP, BCO, HELLO, STATS,
//! QUIT) so the client and the bridge can be tested without a GPU or a model. Modelled on
//! Strata's `terminal/tools/inkling_mock_engine.py`, with the real engine's strict key check.
//!
//! Generation echoes the prompt ids in reverse order, at most `max_new` of them: reason
//! `length` when `max_new` cut it short, `stop` when the reversed prompt ran out. With
//! `--script` every request generates the scripted ids instead, with the same rule.
//!
//! Flags (all optional; real engine flags such as `--native PATH` are accepted and ignored):
//!
//! ```text
//! --serve                    accepted for argv compatibility
//! --max-context N            READY context (default 32768)
//! --parallel N               batch slots, INFO batch_slots= (default 1)
//! --info "k=v ..."           add or override INFO fields, e.g. "ckpt_key=0 images=0"
//! --ready-caps "a b"         READY flags (default "stop hold holdb")
//! --token-delay-ms N         sleep before each decode step (default 0)
//! --resume N                 print RESUME N for every GEN/BGEN whose prompt is longer than N
//! --crash-on-start           exit with status 3 after INFO, before READY
//! --no-ready                 print INFO, never READY (exits at stdin EOF)
//! --crash-after-tokens N     exit with status 70 once N tokens were printed in total
//! --crash-err                with --crash-after-tokens, print `ERR fatal GPU error: ...` first
//! --script IDS               generate these comma-separated ids instead of the reversed prompt
//! --ready-delay-ms N         sleep N ms between INFO and READY (a slow model load)
//! --echo-commands            copy every command line received to stderr (`< LINE`)
//! --version                  print a version line and exit
//! ```

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Prompt tokens one picture expands to (grid 16 x 16).
const IMAGE_TOKENS: usize = 256;

/// Engine flags that take a value; accepted and ignored so a real argv can be replayed.
const VALUE_FLAGS: &[&str] = &[
    "--native",
    "--model",
    "--vision",
    "--draft",
    "--dspark",
    "--draft-beam",
    "--vram-experts-gb",
    "--ram-experts-gb",
    "--threads",
    "--kv-dtype",
    "--chunk",
    "--gpu",
    "--vision-reader",
    "--slot-cache-mib",
];

/// Sampling keys the engine always accepts.
const PLAIN_KEYS: &[&str] = &[
    "temperature",
    "top_p",
    "top_k",
    "min_p",
    "penalty_repeat",
    "penalty_freq",
    "penalty_present",
    "penalty_last_n",
    "pen_from",
    "seed",
    "prefill",
];

/// Keys the engine accepts and ignores.
const IGNORED_KEYS: &[&str] = &["pcie_frac", "spec_min_p", "prefill_pipe"];

#[derive(Debug, Clone)]
struct Opts {
    max_ctx: usize,
    parallel: usize,
    info_overrides: Vec<(String, String)>,
    ready_caps: String,
    token_delay: Duration,
    resume: usize,
    crash_on_start: bool,
    no_ready: bool,
    crash_after_tokens: Option<u64>,
    crash_err: bool,
    script: Option<Vec<i32>>,
    ready_delay: Duration,
    echo_commands: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            max_ctx: 32768,
            parallel: 1,
            info_overrides: Vec::new(),
            ready_caps: "stop hold holdb".to_owned(),
            token_delay: Duration::ZERO,
            resume: 0,
            crash_on_start: false,
            no_ready: false,
            crash_after_tokens: None,
            crash_err: false,
            script: None,
            ready_delay: Duration::ZERO,
            echo_commands: false,
        }
    }
}

/// One line on stdout, flushed: the client reads it as soon as it is written.
fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
        // The reader is gone; nothing left to serve.
        std::process::exit(0);
    }
}

fn parse_args() -> Result<Option<Opts>, String> {
    let mut o = Opts::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        let num = |name: &str, v: String| -> Result<usize, String> {
            v.parse().map_err(|_| format!("{name}: not a number: {v}"))
        };
        match a.as_str() {
            "--version" => return Ok(None),
            "--serve" => {}
            "--max-context" => o.max_ctx = num(&a, value(&a)?)?,
            "--parallel" => o.parallel = num(&a, value(&a)?)?.max(1),
            "--info" => {
                for word in value(&a)?.split_whitespace() {
                    if let Some((k, v)) = word.split_once('=') {
                        o.info_overrides.push((k.to_owned(), v.to_owned()));
                    }
                }
            }
            "--ready-caps" => o.ready_caps = value(&a)?,
            "--token-delay-ms" => {
                o.token_delay = Duration::from_millis(num(&a, value(&a)?)? as u64);
            }
            "--resume" => o.resume = num(&a, value(&a)?)?,
            "--crash-on-start" => o.crash_on_start = true,
            "--no-ready" => o.no_ready = true,
            "--crash-after-tokens" => o.crash_after_tokens = Some(num(&a, value(&a)?)? as u64),
            "--crash-err" => o.crash_err = true,
            "--script" => {
                let ids = value(&a)?
                    .split(',')
                    .filter(|p| !p.trim().is_empty())
                    .map(|p| p.trim().parse::<i32>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| "--script: not a list of token ids".to_owned())?;
                o.script = Some(ids);
            }
            "--ready-delay-ms" => {
                o.ready_delay = Duration::from_millis(num(&a, value(&a)?)? as u64);
            }
            "--echo-commands" => o.echo_commands = true,
            f if VALUE_FLAGS.contains(&f) => {
                value(f)?;
            }
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(Some(o))
}

/// The INFO fields, in the real engine's order, with overrides applied.
fn info_fields(o: &Opts) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = [
        ("engine", "strata-inkling-mock".to_owned()),
        ("arch", "inkling2_loop".to_owned()),
        ("backend", "mock".to_owned()),
        ("model", "mock.strata".to_owned()),
        ("layers", "24".to_owned()),
        ("visits", "48".to_owned()),
        ("vocab", "200058".to_owned()),
        ("chunk", "512".to_owned()),
        ("batch_slots", o.parallel.to_string()),
        ("slot_read", "1".to_owned()),
        ("shared_prefix", "1".to_owned()),
        ("kv_dtype", "fp8".to_owned()),
        ("drafter", "none".to_owned()),
        ("drafting", "off".to_owned()),
        ("images", "1".to_owned()),
        ("image_pad", "200054".to_owned()),
        ("parallel", "64".to_owned()),
        ("ckpt_key", "1".to_owned()),
        ("vision_reader", "cpu".to_owned()),
        ("slot_cache_mib", "0".to_owned()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    for (k, v) in &o.info_overrides {
        if let Some(f) = fields.iter_mut().find(|(fk, _)| fk == k) {
            f.1.clone_from(v);
        } else {
            fields.push((k.clone(), v.clone()));
        }
    }
    fields
}

/// One active request.
#[derive(Debug)]
struct Req {
    /// `None` for GEN (solo), `Some(slot)` for BGEN.
    slot: Option<usize>,
    pending: VecDeque<i32>,
    /// Reason once `pending` is exhausted.
    end_reason: &'static str,
    generated: u32,
    prompt_tokens: usize,
    reused: usize,
    admitted: bool,
    cancelled: bool,
    decode_start: Instant,
}

/// A parsed GEN/BGEN line.
struct ParsedGen {
    slot: Option<usize>,
    max_new: usize,
    keys: Vec<(String, String)>,
    ids: Vec<i32>,
}

struct Engine {
    o: Opts,
    info: Vec<(String, String)>,
    solo: Option<Req>,
    slots: Vec<Option<Req>>,
    tokens_out: u64,
    eof: bool,
}

impl Engine {
    fn info_flag(&self, key: &str) -> bool {
        self.info.iter().any(|(k, v)| k == key && v == "1")
    }

    fn image_pad(&self) -> i32 {
        self.info
            .iter()
            .find(|(k, _)| k == "image_pad")
            .and_then(|(_, v)| v.parse().ok())
            .unwrap_or(200054)
    }

    fn has_ready_cap(&self, cap: &str) -> bool {
        self.o.ready_caps.split_whitespace().any(|c| c == cap)
    }

    /// Whether `key` would pass the engine's strict key check, given the advertised caps. The
    /// real engine of the pinned version knows every key; gating by caps here simulates an
    /// older engine that does not.
    fn key_known(&self, key: &str) -> bool {
        PLAIN_KEYS.contains(&key)
            || IGNORED_KEYS.contains(&key)
            || (key == "ckpt" && self.info_flag("ckpt_key"))
            || (key == "slot_read" && self.info_flag("slot_read"))
            || (key == "pin" && self.info_flag("shared_prefix"))
            || (key == "image" && self.info_flag("images"))
            || (key == "hold" && self.has_ready_cap("hold"))
    }

    fn active(&self) -> bool {
        self.solo.is_some() || self.slots.iter().any(Option::is_some)
    }

    fn parse_gen(&self, line: &str) -> Result<ParsedGen, String> {
        let w: Vec<&str> = line.split(' ').filter(|s| !s.is_empty()).collect();
        let (slot, idx) = match w.first().copied() {
            Some("GEN") if w.len() >= 3 => (None, 1),
            Some("GEN") => return Err("expected: GEN <max_new> [k=v ...] <ids>".to_owned()),
            Some("BGEN") if w.len() >= 4 => {
                let s = w[1].parse::<i64>().unwrap_or(-1);
                (Some(s), 2)
            }
            Some("BGEN") => {
                return Err("expected: BGEN <slot> <max_new> [k=v ...] <ids>".to_owned());
            }
            _ => return Err("unknown command".to_owned()),
        };
        let max_new: usize = w[idx].parse().map_err(|_| "bad max_new".to_owned())?;
        let mut keys = Vec::new();
        for word in &w[idx + 1..w.len() - 1] {
            let Some((k, v)) = word.split_once('=') else {
                return Err(format!("bad key {word}"));
            };
            if !self.key_known(k) {
                return Err(format!("unsupported key {k}"));
            }
            if k == "pin" && v.parse::<u32>().map_or(true, |n| n == 0) {
                return Err("bad pin boundary".to_owned());
            }
            keys.push((k.to_owned(), v.to_owned()));
        }
        let mut ids = Vec::new();
        for part in w[w.len() - 1].split(',').filter(|p| !p.is_empty()) {
            ids.push(
                part.parse::<i32>()
                    .map_err(|_| "bad token id list".to_owned())?,
            );
        }
        if ids.is_empty() {
            return Err("bad token id list".to_owned());
        }
        let slot = match slot {
            None => None,
            Some(s) if s >= 0 && (s as usize) < self.o.parallel => Some(s as usize),
            Some(s) => {
                return Err(format!(
                    "BGEN: slot {s} out of range 0..{}",
                    self.o.parallel - 1
                ));
            }
        };
        Ok(ParsedGen {
            slot,
            max_new,
            keys,
            ids,
        })
    }

    fn start_gen(&mut self, line: &str) {
        let pg = match self.parse_gen(line) {
            Ok(pg) => pg,
            Err(e) => return say(&format!("ERR {e}")),
        };
        let busy = match pg.slot {
            None => self.solo.is_some() || self.slots.first().is_some_and(Option::is_some),
            Some(s) => self.slots.get(s).is_some_and(Option::is_some),
        };
        if busy {
            return say(&format!("ERR BGEN: slot {} is busy", pg.slot.unwrap_or(0)));
        }
        let key = |name: &str| {
            pg.keys
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        let images: Vec<&str> = pg
            .keys
            .iter()
            .filter(|(k, _)| k == "image")
            .map(|(_, v)| v.as_str())
            .collect();
        let pad = self.image_pad();
        let pads = pg.ids.iter().filter(|&&id| id == pad).count();
        if !images.is_empty() && pads != images.len() {
            return say(&format!(
                "ERR image: {} files for {pads} image placeholders",
                images.len()
            ));
        }
        let prompt_tokens = pg.ids.len() + images.len() * (IMAGE_TOKENS - 1);
        if prompt_tokens >= self.o.max_ctx {
            return say("ERR prompt length out of range");
        }
        let reused = if self.o.resume > 0 && self.o.resume < pg.ids.len() {
            self.o.resume
        } else {
            0
        };
        let prefill_only = key("prefill").is_some_and(|v| v != "0");
        let slot_read = key("slot_read").is_some_and(|v| v != "0");
        let budget = if prefill_only { 0 } else { pg.max_new };
        let output: Vec<i32> = match &self.o.script {
            Some(script) => script.clone(),
            None => pg.ids.iter().rev().copied().collect(),
        };
        let pending: VecDeque<i32> = output.iter().take(budget).copied().collect();
        let end_reason = if !prefill_only && pg.max_new < output.len() {
            "length"
        } else {
            "stop"
        };
        let mut req = Req {
            slot: pg.slot,
            pending,
            end_reason,
            generated: 0,
            prompt_tokens,
            reused,
            admitted: false,
            cancelled: false,
            decode_start: Instant::now(),
        };
        match pg.slot {
            Some(s) if slot_read && pg.max_new > 0 => {
                // Zero head-of-line admission, as the real engine does for slot_read=1.
                say(&format!(
                    "DONE 0 {prompt_tokens} 0.0 0.0 admit 0 0 {reused}"
                ));
                say(&format!("BADM {s} 1"));
                req.admitted = true;
                if reused > 0 {
                    say(&format!("RESUME {reused}"));
                }
            }
            _ => {
                if reused > 0 {
                    say(&format!("RESUME {reused}"));
                }
                for (i, _) in images.iter().enumerate() {
                    say(&format!("IMG {i} 16 16 {IMAGE_TOKENS}"));
                }
                say(&format!(
                    "PP {prompt_tokens} {prompt_tokens} 1.0 {:.1}",
                    prompt_tokens as f64 * 1000.0
                ));
            }
        }
        match pg.slot {
            None => self.solo = Some(req),
            Some(s) => {
                if let Some(cell) = self.slots.get_mut(s) {
                    *cell = Some(req);
                }
            }
        }
    }

    fn handle(&mut self, line: &str) -> bool {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            return true;
        }
        if self.o.echo_commands {
            eprintln!("< {line}");
        }
        match line {
            "QUIT" => return false,
            "HELLO" => say(&format!(
                "HELLO ok engine=strata-inkling-mock arch=inkling2_loop backend=mock max_ctx={} parallel={}",
                self.o.max_ctx, self.o.parallel
            )),
            "STATS" => {
                let active = usize::from(self.solo.is_some())
                    + self.slots.iter().filter(|s| s.is_some()).count();
                say(&format!(
                    "STATS active_slots={active} max_slots={} vram_experts=3072 ram_experts=0 total_experts=3072 kv=fp8 expert_selections={} expert_misses=0",
                    self.o.parallel,
                    self.tokens_out * 8
                ));
            }
            "STOP" => {
                if let Some(r) = self.solo.as_mut() {
                    r.cancelled = true;
                }
            }
            _ if line.starts_with("BSTOP ") => {
                if let Ok(s) = line[6..].trim().parse::<usize>()
                    && let Some(Some(r)) = self.slots.get_mut(s)
                {
                    r.cancelled = true;
                }
            }
            _ if line.starts_with("BYIELD ") => {}
            _ if line.starts_with("BCO ") => {
                let mut parts = line[4..].splitn(2, ' ');
                let slot = parts.next().and_then(|s| s.parse::<usize>().ok());
                let ids: Option<Vec<i32>> = parts
                    .next()
                    .map(|l| {
                        l.split(',')
                            .map(|p| p.parse().ok())
                            .collect::<Option<Vec<_>>>()
                    })
                    .unwrap_or(None);
                if let (Some(s), Some(ids)) = (slot, ids)
                    && self.slots.get(s).is_some_and(Option::is_none)
                {
                    say(&format!("BCOK {s} {}", ids.len()));
                }
            }
            _ if line.starts_with("GEN ") || line.starts_with("BGEN ") => self.start_gen(line),
            _ => say("ERR unknown command"),
        }
        true
    }

    /// Prints `n` more tokens in total, and crashes when the configured budget is reached.
    fn count_token(&mut self) {
        self.tokens_out += 1;
        if self
            .o
            .crash_after_tokens
            .is_some_and(|n| self.tokens_out >= n)
        {
            if self.o.crash_err {
                say("ERR fatal GPU error: simulated crash");
            }
            eprintln!("strata-mock-engine: simulated crash");
            std::process::exit(70);
        }
    }

    /// One decode step: one token (or the finish) for every active request.
    fn step(&mut self) {
        if !self.o.token_delay.is_zero() {
            std::thread::sleep(self.o.token_delay);
        }
        if let Some(mut r) = self.solo.take()
            && self.step_req(&mut r)
        {
            self.solo = Some(r);
        }
        for i in 0..self.slots.len() {
            if let Some(mut r) = self.slots[i].take()
                && self.step_req(&mut r)
            {
                self.slots[i] = Some(r);
            }
        }
    }

    /// Advances one request; `false` when it has finished.
    fn step_req(&mut self, r: &mut Req) -> bool {
        let dec_ms = r.decode_start.elapsed().as_secs_f64() * 1000.0;
        if r.cancelled {
            self.finish(r, "cancel", dec_ms);
            return false;
        }
        let Some(tok) = r.pending.pop_front() else {
            self.finish(r, r.end_reason, dec_ms);
            return false;
        };
        r.generated += 1;
        match r.slot {
            None => say(&format!("T {tok}")),
            Some(s) if r.admitted => say(&format!("BT {s} {tok}")),
            Some(s) => {
                // First token of a BGEN goes on the control lines, then admission.
                say(&format!("T {tok}"));
                let cont = !r.pending.is_empty();
                let reason = if cont { "admit" } else { r.end_reason };
                say(&format!(
                    "DONE 1 {} 1.0 0.0 {reason} 0 0 {}",
                    r.prompt_tokens, r.reused
                ));
                say(&format!("BADM {s} {}", u8::from(cont)));
                r.admitted = true;
                self.count_token();
                return cont;
            }
        }
        self.count_token();
        true
    }

    fn finish(&self, r: &Req, reason: &str, dec_ms: f64) {
        match r.slot {
            None => say(&format!(
                "DONE {} {} 1.0 {dec_ms:.1} {reason} 0 0 {}",
                r.generated, r.prompt_tokens, r.reused
            )),
            Some(s) if r.admitted => say(&format!(
                "BDONE {s} {} {reason} {dec_ms:.1} read=1.0",
                r.generated
            )),
            Some(s) => {
                say(&format!(
                    "DONE {} {} 1.0 0.0 {reason} 0 0 {}",
                    r.generated, r.prompt_tokens, r.reused
                ));
                say(&format!("BADM {s} 0"));
            }
        }
    }
}

/// Runs the mock engine on this process's stdin and stdout with the flags of
/// `std::env::args()` (see the module documentation). Returns when stdin closes or `QUIT`
/// arrives; the simulated crashes exit the process directly.
pub fn run() -> ExitCode {
    let o = match parse_args() {
        Ok(Some(o)) => o,
        Ok(None) => {
            say("strata-inkling mock");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("strata-mock-engine: {e}");
            return ExitCode::from(2);
        }
    };

    // The real engine reads stdin on a detached thread so STOP is honoured mid-generation.
    let (tx, rx) = mpsc::channel::<Option<String>>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(Some(line)).is_err() {
                return;
            }
        }
        let _ = tx.send(None);
    });

    let info = info_fields(&o);
    let info_line: Vec<String> = info.iter().map(|(k, v)| format!("{k}={v}")).collect();
    say(&format!("INFO {}", info_line.join(" ")));
    if o.crash_on_start {
        eprintln!("strata-mock-engine: simulated start-up failure");
        return ExitCode::from(3);
    }
    if o.no_ready {
        while let Ok(Some(_)) = rx.recv() {}
        return ExitCode::SUCCESS;
    }
    if !o.ready_delay.is_zero() {
        std::thread::sleep(o.ready_delay);
    }
    say(format!("READY {} {}", o.max_ctx, o.ready_caps).trim_end());

    let mut eng = Engine {
        slots: (0..o.parallel).map(|_| None).collect(),
        o,
        info,
        solo: None,
        tokens_out: 0,
        eof: false,
    };
    loop {
        // Idle: block for the next line. Busy: take what has arrived, then decode one step.
        if !eng.active() {
            if eng.eof {
                return ExitCode::SUCCESS;
            }
            match rx.recv() {
                Ok(Some(line)) => {
                    if !eng.handle(&line) {
                        return ExitCode::SUCCESS;
                    }
                }
                Ok(None) | Err(_) => eng.eof = true,
            }
        }
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Some(line) => {
                    if !eng.handle(&line) {
                        return ExitCode::SUCCESS;
                    }
                }
                None => eng.eof = true,
            }
        }
        if eng.active() {
            eng.step();
        }
    }
}
