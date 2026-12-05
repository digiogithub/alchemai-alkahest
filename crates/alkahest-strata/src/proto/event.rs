//! Events read from the engine's stdout.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use super::caps::{EngineInfo, Ready};

/// Maximum positional DONE fields kept; the engine only ever appends fields and Strata's own
/// front reads up to this many before the `key=value` tail.
pub const DONE_MAX_POSITIONAL: usize = 16;

/// Why a request ended (DONE and BDONE `reason` field).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishReason {
    /// End-of-sequence token or the anti-loop detector.
    Stop,
    /// `max_new` or the context was reached.
    Length,
    /// The `hold=N:ID` budget fired.
    Hold,
    /// Cancelled by STOP / BSTOP.
    Cancel,
    /// The logits were NaN or infinite.
    NonFinite,
    /// BGEN admission: the request moved from the control lines to slot lines (not an end).
    Admit,
    /// A reason this crate does not know yet.
    Other(String),
}

impl FinishReason {
    /// The wire word.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Stop => "stop",
            Self::Length => "length",
            Self::Hold => "hold",
            Self::Cancel => "cancel",
            Self::NonFinite => "nonfinite",
            Self::Admit => "admit",
            Self::Other(s) => s,
        }
    }
}

impl FromStr for FinishReason {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "stop" => Self::Stop,
            "length" => Self::Length,
            "hold" => Self::Hold,
            "cancel" => Self::Cancel,
            "nonfinite" => Self::NonFinite,
            "admit" => Self::Admit,
            other => Self::Other(other.to_owned()),
        })
    }
}

impl fmt::Display for FinishReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `IMG <index> <grid_h> <grid_w> <tokens>`: one picture of the prompt was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image {
    /// Picture index in prompt order.
    pub index: u32,
    /// Patch grid height.
    pub grid_h: u32,
    /// Patch grid width.
    pub grid_w: u32,
    /// Prompt tokens the picture's placeholder expanded to.
    pub tokens: u32,
}

/// `PP <fed> <total> <prompt_ms> <tok/s>`: prompt progress, repeated while the prompt is read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pp {
    /// Prompt tokens read so far.
    pub fed: u32,
    /// Prompt tokens in total.
    pub total: u32,
    /// Milliseconds spent on the prompt so far (0 if the engine omitted it).
    pub ms: f64,
    /// Prompt tokens per second (0 if the engine omitted it).
    pub tps: f64,
}

/// The DONE line: `DONE <generated> <prompt_tokens> <prompt_ms> <decode_ms> <reason>
/// <drafts_accepted> <drafts_offered> <reused> [more positional] [k=v ...]`.
///
/// The first five fields are required; later ones are optional because older engines and
/// Strata's Python mock print fewer. Positional fields 9..16 are named after Strata's generic
/// engine (Inkling prints none of them today); any further positional field is dropped.
#[derive(Debug, Clone, PartialEq)]
pub struct DoneStats {
    /// Tokens generated.
    pub generated: u32,
    /// Prompt length in tokens (after picture expansion).
    pub prompt_tokens: u32,
    /// Prompt time in milliseconds.
    pub prompt_ms: f64,
    /// Decode time in milliseconds.
    pub decode_ms: f64,
    /// Why the request ended.
    pub reason: FinishReason,
    /// Draft tokens accepted (field 6).
    pub drafts_accepted: Option<u64>,
    /// Draft tokens offered (field 7).
    pub drafts_offered: Option<u64>,
    /// Prompt tokens reused from the slot, checkpoint or caches (field 8).
    pub reused: Option<u64>,
    /// Positional fields after the eighth, verbatim (up to [`DONE_MAX_POSITIONAL`] in total).
    pub extra_positional: Vec<String>,
    /// Trailing `key=value` fields.
    pub extra: BTreeMap<String, String>,
}

impl DoneStats {
    /// Positional field `n` (1-based, as in the DONE line) after the eighth, as an integer.
    fn extra_u64(&self, n: usize) -> Option<u64> {
        self.extra_positional.get(n.checked_sub(9)?)?.parse().ok()
    }

    /// Field 9 (generic engine): decode expert-cache hits.
    pub fn hits(&self) -> Option<u64> {
        self.extra_u64(9)
    }

    /// Field 10 (generic engine): decode expert-cache lookups.
    pub fn lookups(&self) -> Option<u64> {
        self.extra_u64(10)
    }

    /// Field 14 (generic engine 0.1.36+): prompt tokens actually read.
    pub fn prompt_read(&self) -> Option<u64> {
        self.extra_u64(14)
    }

    /// Field 15 (generic engine 0.1.39+): routed experts read over PCIe.
    pub fn offloaded(&self) -> Option<u64> {
        self.extra_u64(15)
    }
}

/// `BADM <slot> <continues>`: a BGEN request left the control lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Badm {
    /// The slot.
    pub slot: u32,
    /// `true` (1) when more tokens follow as `BT`; `false` (0) when it already finished.
    pub continues: bool,
}

/// `BDONE <slot> <generated> <reason> <decode_ms> [read=MS] [drafts=OFFERED:ACCEPTED] ...`.
#[derive(Debug, Clone, PartialEq)]
pub struct BDone {
    /// The slot, free again.
    pub slot: u32,
    /// Tokens generated.
    pub generated: u32,
    /// Why the request ended.
    pub reason: FinishReason,
    /// Decode time in milliseconds (0 if omitted).
    pub decode_ms: f64,
    /// Trailing `key=value` fields (`read`, `drafts`, future additions).
    pub extra: BTreeMap<String, String>,
}

impl BDone {
    /// `read=MS`: prompt time in milliseconds.
    pub fn read_ms(&self) -> Option<f64> {
        self.extra.get("read")?.parse().ok()
    }

    /// `drafts=OFFERED:ACCEPTED`, present only when drafts were offered.
    pub fn drafts(&self) -> Option<(u64, u64)> {
        let (o, a) = self.extra.get("drafts")?.split_once(':')?;
        Some((o.parse().ok()?, a.parse().ok()?))
    }
}

/// One line of engine output.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `INFO k=v ...`.
    Info(EngineInfo),
    /// `READY <max_ctx> <caps...>`.
    Ready(Ready),
    /// `RESUME <n>`: prompt tokens reused (printed only when positive).
    Resume(u32),
    /// `IMG ...`.
    Img(Image),
    /// `PP ...`.
    Pp(Pp),
    /// `T <id>`: one generated token (solo, or the first token of a BGEN).
    T(i32),
    /// `DONE ...`.
    Done(DoneStats),
    /// `BADM ...`.
    Badm(Badm),
    /// `BT <slot> <id>`: one generated token of a batch slot.
    Bt {
        /// The slot.
        slot: u32,
        /// Token id.
        id: i32,
    },
    /// `BDONE ...`.
    BDone(BDone),
    /// `BCOK <slot> <n>`: BCO pre-warmed `n` tokens.
    Bcok {
        /// The slot.
        slot: u32,
        /// Tokens accepted.
        n: u32,
    },
    /// `HELLO ok k=v ...`.
    Hello {
        /// `true` when the second word is `ok`.
        ok: bool,
        /// The `key=value` fields (`engine`, `arch`, `backend`, `max_ctx`, `parallel`).
        fields: BTreeMap<String, String>,
    },
    /// `STATS k=v ...` (`active_slots`, `vram_experts`, `expert_misses`, ...).
    Stats(BTreeMap<String, String>),
    /// `ERR <text>`: not tagged with a request; `ERR fatal ...` is followed by process exit.
    Err(String),
    /// A line this crate does not understand, kept verbatim for logs (forward compatibility).
    Unknown(String),
}

impl Event {
    /// Parses one output line. Never fails and never panics: anything malformed or new becomes
    /// [`Event::Unknown`]. A trailing `\r`/`\n` is ignored.
    pub fn parse(line: &str) -> Self {
        let line = line.trim_end_matches(['\r', '\n']);
        Self::parse_known(line).unwrap_or_else(|| Self::Unknown(line.to_owned()))
    }

    fn parse_known(line: &str) -> Option<Self> {
        let (verb, rest) = match line.split_once(' ') {
            Some((v, r)) => (v, r),
            None => (line, ""),
        };
        let mut w = rest.split(' ').filter(|s| !s.is_empty());
        let ev = match verb {
            "T" => {
                let id = w.next()?.parse().ok()?;
                // `T <req_id> <id>` belongs to GENERATE, which this client does not use.
                none_left(&mut w)?;
                Self::T(id)
            }
            "BT" => {
                let slot = w.next()?.parse().ok()?;
                let id = w.next()?.parse().ok()?;
                Self::Bt { slot, id }
            }
            "PP" => {
                let fed = w.next()?.parse().ok()?;
                let total = w.next()?.parse().ok()?;
                let ms = opt_f64(w.next())?;
                let tps = opt_f64(w.next())?;
                Self::Pp(Pp {
                    fed,
                    total,
                    ms,
                    tps,
                })
            }
            "DONE" => Self::Done(parse_done(w)?),
            "BADM" => {
                let slot = w.next()?.parse().ok()?;
                let continues = w.next()?.parse::<u32>().ok()? != 0;
                Self::Badm(Badm { slot, continues })
            }
            "BDONE" => {
                let slot = w.next()?.parse().ok()?;
                let generated = w.next()?.parse().ok()?;
                let reason = w.next()?.parse().ok()?;
                let mut decode_ms = 0.0;
                let mut extra = BTreeMap::new();
                for word in w {
                    if let Some((k, v)) = word.split_once('=') {
                        extra.insert(k.to_owned(), v.to_owned());
                    } else if extra.is_empty() {
                        decode_ms = parse_f64(word)?;
                    }
                }
                Self::BDone(BDone {
                    slot,
                    generated,
                    reason,
                    decode_ms,
                    extra,
                })
            }
            "RESUME" => Self::Resume(w.next()?.parse().ok()?),
            "IMG" => Self::Img(Image {
                index: w.next()?.parse().ok()?,
                grid_h: w.next()?.parse().ok()?,
                grid_w: w.next()?.parse().ok()?,
                tokens: w.next()?.parse().ok()?,
            }),
            "BCOK" => Self::Bcok {
                slot: w.next()?.parse().ok()?,
                n: w.next()?.parse().ok()?,
            },
            "INFO" => Self::Info(EngineInfo::parse_fields(w)),
            "READY" => {
                let max_ctx = w.next()?.parse().ok()?;
                let caps = w.map(str::to_owned).collect();
                Self::Ready(Ready { max_ctx, caps })
            }
            "HELLO" => {
                let mut ok = false;
                let mut fields = BTreeMap::new();
                for word in w {
                    match word.split_once('=') {
                        Some((k, v)) => {
                            fields.insert(k.to_owned(), v.to_owned());
                        }
                        None if word == "ok" => ok = true,
                        None => {}
                    }
                }
                Self::Hello { ok, fields }
            }
            "STATS" => Self::Stats(kv_map(w)),
            "ERR" => Self::Err(rest.to_owned()),
            _ => return None,
        };
        Some(ev)
    }
}

/// `Some(())` when the iterator is exhausted.
fn none_left<'a>(w: &mut impl Iterator<Item = &'a str>) -> Option<()> {
    if w.next().is_some() { None } else { Some(()) }
}

/// A finite float; the engine prints `%.1f`.
fn parse_f64(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Absent is 0.0; present but malformed is a parse failure.
fn opt_f64(s: Option<&str>) -> Option<f64> {
    match s {
        None => Some(0.0),
        Some(s) => parse_f64(s),
    }
}

fn kv_map<'a>(w: impl Iterator<Item = &'a str>) -> BTreeMap<String, String> {
    w.filter_map(|word| word.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

fn parse_done<'a>(w: impl Iterator<Item = &'a str>) -> Option<DoneStats> {
    let mut positional: Vec<&str> = Vec::new();
    let mut extra = BTreeMap::new();
    for word in w {
        if let Some((k, v)) = word.split_once('=') {
            extra.insert(k.to_owned(), v.to_owned());
        } else if extra.is_empty() && positional.len() < DONE_MAX_POSITIONAL {
            positional.push(word);
        }
    }
    if positional.len() < 5 {
        return None;
    }
    let opt_u64 = |i: usize| -> Option<Option<u64>> {
        match positional.get(i) {
            None => Some(None),
            Some(s) => s.parse().ok().map(Some),
        }
    };
    Some(DoneStats {
        generated: positional.first()?.parse().ok()?,
        prompt_tokens: positional.get(1)?.parse().ok()?,
        prompt_ms: parse_f64(positional.get(2)?)?,
        decode_ms: parse_f64(positional.get(3)?)?,
        reason: positional.get(4)?.parse().ok()?,
        drafts_accepted: opt_u64(5)?,
        drafts_offered: opt_u64(6)?,
        reused: opt_u64(7)?,
        extra_positional: positional.iter().skip(8).map(|s| (*s).to_owned()).collect(),
        extra,
    })
}
