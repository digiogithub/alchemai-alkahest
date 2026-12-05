//! What the engine advertised at start-up, and the gate that keeps unadvertised keys off the wire.

use super::command::{Command, GenOpts};
use super::error::ProtoError;

/// The `INFO k=v ...` line printed once before `READY`.
///
/// Kept as ordered `key=value` pairs rather than a fixed struct: the engine appends keys from
/// release to release and the client must not depend on their order or completeness.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineInfo {
    fields: Vec<(String, String)>,
}

impl EngineInfo {
    /// Parses the words after `INFO`. Words without `=` are ignored; a repeated key keeps the
    /// last value, like a dictionary built from the line would.
    pub fn parse_fields<'a>(words: impl IntoIterator<Item = &'a str>) -> Self {
        let mut info = Self::default();
        for word in words {
            if let Some((k, v)) = word.split_once('=') {
                info.set(k, v);
            }
        }
        info
    }

    /// Sets or replaces one field (used by the parser and by tests that build an engine profile).
    pub fn set(&mut self, key: &str, value: &str) {
        if let Some(slot) = self.fields.iter_mut().find(|(k, _)| k == key) {
            slot.1 = value.to_owned();
        } else {
            self.fields.push((key.to_owned(), value.to_owned()));
        }
    }

    /// The raw value of `key`, if the engine printed it.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// `true` when `key=1`: the convention for boolean capabilities (`ckpt_key=1`, `images=1`).
    pub fn flag(&self, key: &str) -> bool {
        self.get(key) == Some("1")
    }

    /// `key` parsed as an unsigned integer, if present and numeric.
    pub fn get_u32(&self, key: &str) -> Option<u32> {
        self.get(key).and_then(|v| v.parse().ok())
    }

    /// All fields in the order the engine printed them.
    pub fn fields(&self) -> &[(String, String)] {
        &self.fields
    }

    /// `engine=`, for example `strata-inkling-0.1.73`; the version pin is checked against it.
    pub fn engine(&self) -> Option<&str> {
        self.get("engine")
    }

    /// `arch=`, for example `inkling2_loop`.
    pub fn arch(&self) -> Option<&str> {
        self.get("arch")
    }

    /// `backend=`, for example `cuda`.
    pub fn backend(&self) -> Option<&str> {
        self.get("backend")
    }

    /// `vocab=`: vocabulary size; token ids must be below it.
    pub fn vocab(&self) -> Option<u32> {
        self.get_u32("vocab")
    }

    /// Number of batch slots this process was started with (`batch_slots=`, the engine's
    /// `--parallel`). Note that INFO `parallel=` is the engine's compiled maximum (64), not the
    /// configured count. Absent means one slot.
    pub fn batch_slots(&self) -> u32 {
        self.get_u32("batch_slots").unwrap_or(1).max(1)
    }

    /// `image_pad=`: the placeholder token one picture expands from.
    pub fn image_pad(&self) -> Option<i32> {
        self.get("image_pad").and_then(|v| v.parse().ok())
    }
}

/// The `READY <max_ctx> <caps...>` line: the engine is loaded and accepts requests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ready {
    /// Effective context in tokens; a prompt must be `1 .. max_ctx-1` tokens.
    pub max_ctx: u32,
    /// Flags after the context, for example `stop`, `hold`, `holdb`.
    pub caps: Vec<String>,
}

impl Ready {
    /// `true` when the READY line carried `cap`.
    pub fn has(&self, cap: &str) -> bool {
        self.caps.iter().any(|c| c == cap)
    }
}

/// INFO plus READY: everything the client needs to decide what it may send.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// The INFO line (empty if the engine printed none).
    pub info: EngineInfo,
    /// The READY line.
    pub ready: Ready,
}

impl Capabilities {
    /// Combines the two start-up lines.
    pub fn new(info: EngineInfo, ready: Ready) -> Self {
        Self { info, ready }
    }

    /// Checks `cmd` against what the engine advertised, so a refusal happens here with a typed
    /// error instead of as an untagged `ERR` line from the engine.
    ///
    /// Gated keys: `ckpt` needs `ckpt_key=1`, `slot_read` needs `slot_read=1`, `pin` needs
    /// `shared_prefix=1`, `image` needs `images=1`, `hold` needs the READY flag `hold`. Also
    /// checked: non-empty prompt shorter than `max_ctx`, BGEN/BSTOP/BCO slot in range, finite
    /// floats and a positive `pin`.
    pub fn check(&self, cmd: &Command) -> Result<(), ProtoError> {
        match cmd {
            Command::Gen { opts, ids, .. } => {
                self.check_prompt(ids)?;
                self.check_opts(opts)
            }
            Command::BGen {
                slot, opts, ids, ..
            } => {
                self.check_slot(*slot)?;
                self.check_prompt(ids)?;
                self.check_opts(opts)
            }
            Command::BStop { slot } => self.check_slot(*slot),
            Command::Bco { slot, ids } => {
                self.check_slot(*slot)?;
                self.check_prompt(ids)
            }
            Command::Stop | Command::Quit | Command::Hello | Command::Stats => Ok(()),
        }
    }

    fn check_slot(&self, slot: u32) -> Result<(), ProtoError> {
        let parallel = self.info.batch_slots();
        if slot >= parallel {
            return Err(ProtoError::SlotOutOfRange { slot, parallel });
        }
        Ok(())
    }

    fn check_prompt(&self, ids: &[i32]) -> Result<(), ProtoError> {
        if ids.is_empty() {
            return Err(ProtoError::EmptyPrompt);
        }
        let max_ctx = self.ready.max_ctx;
        if ids.len() >= max_ctx as usize {
            return Err(ProtoError::PromptTooLong {
                len: ids.len(),
                max_ctx,
            });
        }
        Ok(())
    }

    fn check_opts(&self, opts: &GenOpts) -> Result<(), ProtoError> {
        opts.validate_values()?;
        let gate = |set: bool, ok: bool, key: &'static str, capability: &'static str| {
            if set && !ok {
                Err(ProtoError::Unsupported { key, capability })
            } else {
                Ok(())
            }
        };
        gate(
            opts.ckpt.is_some(),
            self.info.flag("ckpt_key"),
            "ckpt",
            "ckpt_key=1",
        )?;
        gate(
            opts.slot_read,
            self.info.flag("slot_read"),
            "slot_read",
            "slot_read=1",
        )?;
        gate(
            opts.pin.is_some(),
            self.info.flag("shared_prefix"),
            "pin",
            "shared_prefix=1",
        )?;
        gate(
            !opts.images.is_empty(),
            self.info.flag("images"),
            "image",
            "images=1",
        )?;
        gate(opts.hold.is_some(), self.ready.has("hold"), "hold", "hold")?;
        Ok(())
    }
}
