//! Commands written to the engine's stdin.

use std::fmt::Write as _;

use super::caps::Capabilities;
use super::error::ProtoError;

/// `hold=N:ID`: stop with reason `hold` after `budget` tokens unless the token is `token`.
///
/// The engine supports it on GEN and BGEN; Strata's own front does not send it to Inkling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hold {
    /// Tokens allowed before the hold check.
    pub budget: u32,
    /// Token id that lets generation continue past the budget.
    pub token: i32,
}

/// Per-request keys of GEN and BGEN. Only keys that are set are written, so the engine's
/// defaults apply to the rest (greedy, `top_k` 64, `top_p` 1.0, seed 20261121).
///
/// Every key here is known to the engine version the crate was written against; whether a
/// particular engine accepts the optional ones is decided by [`Capabilities::check`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GenOpts {
    /// `temperature=F`; 0 or absent is greedy.
    pub temperature: Option<f32>,
    /// `top_p=F`.
    pub top_p: Option<f32>,
    /// `top_k=N`; the engine clamps it to 1..128.
    pub top_k: Option<u32>,
    /// `min_p=F`.
    pub min_p: Option<f32>,
    /// `penalty_repeat=F` (engine default 1.0).
    pub penalty_repeat: Option<f32>,
    /// `penalty_freq=F` (engine default 0).
    pub penalty_freq: Option<f32>,
    /// `penalty_present=F` (engine default 0).
    pub penalty_present: Option<f32>,
    /// `penalty_last_n=N`: penalty window (engine default 64).
    pub penalty_last_n: Option<u32>,
    /// `seed=N`.
    pub seed: Option<u64>,
    /// `image=<path>`, one per picture in prompt order; written percent-encoded. The prompt must
    /// carry exactly one `image_pad` token per picture. Gated on INFO `images=1`.
    pub images: Vec<String>,
    /// `pin=N`: shared-prefix checkpoint boundary (system prompt plus tools). Must be positive.
    /// Gated on INFO `shared_prefix=1`.
    pub pin: Option<u32>,
    /// `ckpt=0|1`: `Some(false)` keeps the slot's prompt-end checkpoint (a continuation pass).
    /// Gated on INFO `ckpt_key=1`.
    pub ckpt: Option<bool>,
    /// `prefill=1`: read the prompt, generate nothing.
    pub prefill: bool,
    /// `slot_read=1` (BGEN): continue the conversation already held by the slot. Gated on INFO
    /// `slot_read=1`.
    pub slot_read: bool,
    /// `hold=N:ID`. Gated on the READY flag `hold`.
    pub hold: Option<Hold>,
}

impl GenOpts {
    /// Appends ` k=v` for every set key, in a fixed order.
    fn write_keys(&self, out: &mut String) {
        // `write!` into a String cannot fail; the results are ignored on purpose.
        let float = |out: &mut String, k: &str, v: Option<f32>| {
            if let Some(v) = v {
                let _ = write!(out, " {k}={v}");
            }
        };
        float(out, "temperature", self.temperature);
        float(out, "top_p", self.top_p);
        if let Some(v) = self.top_k {
            let _ = write!(out, " top_k={v}");
        }
        float(out, "min_p", self.min_p);
        float(out, "penalty_repeat", self.penalty_repeat);
        float(out, "penalty_freq", self.penalty_freq);
        float(out, "penalty_present", self.penalty_present);
        if let Some(v) = self.penalty_last_n {
            let _ = write!(out, " penalty_last_n={v}");
        }
        if let Some(v) = self.seed {
            let _ = write!(out, " seed={v}");
        }
        for path in &self.images {
            let _ = write!(out, " image={}", percent_encode_path(path));
        }
        if let Some(v) = self.pin {
            let _ = write!(out, " pin={v}");
        }
        if let Some(v) = self.ckpt {
            let _ = write!(out, " ckpt={}", u8::from(v));
        }
        if self.prefill {
            out.push_str(" prefill=1");
        }
        if self.slot_read {
            out.push_str(" slot_read=1");
        }
        if let Some(h) = self.hold {
            let _ = write!(out, " hold={}:{}", h.budget, h.token);
        }
    }

    /// Refuses values the engine would silently misread: it parses floats with `atof`, so
    /// `NaN` or `inf` would become 0, and it rejects `pin=0`.
    pub(crate) fn validate_values(&self) -> Result<(), ProtoError> {
        let floats = [
            ("temperature", self.temperature),
            ("top_p", self.top_p),
            ("min_p", self.min_p),
            ("penalty_repeat", self.penalty_repeat),
            ("penalty_freq", self.penalty_freq),
            ("penalty_present", self.penalty_present),
        ];
        for (key, v) in floats {
            if v.is_some_and(|v| !v.is_finite()) {
                return Err(ProtoError::InvalidValue {
                    key,
                    reason: "not a finite number",
                });
            }
        }
        if self.pin == Some(0) {
            return Err(ProtoError::InvalidValue {
                key: "pin",
                reason: "must be positive",
            });
        }
        if self.images.iter().any(String::is_empty) {
            return Err(ProtoError::InvalidValue {
                key: "image",
                reason: "empty path",
            });
        }
        Ok(())
    }
}

/// A command line for the engine's stdin.
///
/// `GENERATE`/`CANCEL` (the request-id variant) are deliberately absent: their `PP`, `RESUME`,
/// `IMG` and `ERR` lines are not tagged and `hold` is not honoured there, so a client uses GEN
/// for one stream and BGEN for batching, as Strata's own front does.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// `GEN <max_new> [k=v ...] <ids>`: single stream on slot 0.
    Gen {
        /// Maximum tokens to generate.
        max_new: u32,
        /// Request keys.
        opts: GenOpts,
        /// Prompt token ids.
        ids: Vec<i32>,
    },
    /// `BGEN <slot> <max_new> [k=v ...] <ids>`: continuous batching on a caller-chosen slot.
    BGen {
        /// Slot in `0 .. batch_slots-1`.
        slot: u32,
        /// Maximum tokens to generate.
        max_new: u32,
        /// Request keys.
        opts: GenOpts,
        /// Prompt token ids.
        ids: Vec<i32>,
    },
    /// `STOP`: cancel the solo request; it still ends with `DONE ... cancel`.
    Stop,
    /// `BSTOP <slot>`: cancel one batch slot; it still ends with `BDONE <slot> ... cancel`.
    BStop {
        /// Slot to cancel.
        slot: u32,
    },
    /// `QUIT`: leave the serve loop and exit.
    Quit,
    /// `HELLO`: liveness probe, answered by a `HELLO ok ...` line.
    Hello,
    /// `STATS`: expert cache and slot counters, answered by a `STATS k=v ...` line.
    Stats,
    /// `BCO <slot> <ids>`: pre-warm a free slot with a prompt prefix; answered by `BCOK`.
    Bco {
        /// Free slot to pre-warm.
        slot: u32,
        /// Prefix token ids.
        ids: Vec<i32>,
    },
}

impl Command {
    /// The wire form: one line, without the trailing newline. No validation; see
    /// [`Command::encode_for`] for the gated form.
    pub fn encode(&self) -> String {
        let mut out = String::new();
        match self {
            Self::Gen { max_new, opts, ids } => {
                let _ = write!(out, "GEN {max_new}");
                opts.write_keys(&mut out);
                out.push(' ');
                push_ids(&mut out, ids);
            }
            Self::BGen {
                slot,
                max_new,
                opts,
                ids,
            } => {
                let _ = write!(out, "BGEN {slot} {max_new}");
                opts.write_keys(&mut out);
                out.push(' ');
                push_ids(&mut out, ids);
            }
            Self::Stop => out.push_str("STOP"),
            Self::BStop { slot } => {
                let _ = write!(out, "BSTOP {slot}");
            }
            Self::Quit => out.push_str("QUIT"),
            Self::Hello => out.push_str("HELLO"),
            Self::Stats => out.push_str("STATS"),
            Self::Bco { slot, ids } => {
                let _ = write!(out, "BCO {slot} ");
                push_ids(&mut out, ids);
            }
        }
        out
    }

    /// [`Command::encode`] after [`Capabilities::check`]: the form a client should use.
    pub fn encode_for(&self, caps: &Capabilities) -> Result<String, ProtoError> {
        caps.check(self)?;
        Ok(self.encode())
    }
}

/// Comma-separated ids without spaces: the engine takes the last word as the id list.
fn push_ids(out: &mut String, ids: &[i32]) {
    for (i, id) in ids.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{id}");
    }
}

/// Percent-encodes a picture path for an `image=` key.
///
/// The engine splits the line on spaces and decodes any `%XX`, so `%`, space and control
/// characters are escaped; everything else (including non-ASCII UTF-8) passes through. This is
/// a superset of what Strata's front escapes (`%` and space only).
pub fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        if ch == '%' || ch == ' ' || ch.is_ascii_control() {
            let mut buf = [0u8; 4];
            for b in ch.encode_utf8(&mut buf).bytes() {
                let _ = write!(out, "%{b:02X}");
            }
        } else {
            out.push(ch);
        }
    }
    out
}
