//! Errors raised while building a command for a given engine.

/// A command that must not be sent to this engine as it stands.
///
/// These are caught before the line reaches the engine because the engine's own answer is an
/// untagged `ERR` line, which in batch mode cannot be attributed to a request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtoError {
    /// The command uses a request key the engine did not advertise; an engine that does not
    /// know a key refuses the whole request with `ERR unsupported key <key>`.
    #[error("the engine does not support the `{key}` key (needs `{capability}` in INFO/READY)")]
    Unsupported {
        /// The request key, for example `ckpt`.
        key: &'static str,
        /// The INFO key (`ckpt_key=1`) or READY flag (`hold`) that enables it.
        capability: &'static str,
    },
    /// The prompt has no token; the engine refuses an empty id list.
    #[error("the prompt has no token")]
    EmptyPrompt,
    /// The prompt does not leave room for one generated token (`1 .. max_ctx-1` tokens).
    #[error("prompt of {len} tokens does not fit the engine context of {max_ctx}")]
    PromptTooLong {
        /// Prompt length in tokens.
        len: usize,
        /// Effective context from the READY line.
        max_ctx: u32,
    },
    /// The batch slot is outside `0 .. parallel-1`.
    #[error("slot {slot} is out of range for an engine with {parallel} slot(s)")]
    SlotOutOfRange {
        /// Requested slot.
        slot: u32,
        /// Slot count from INFO `parallel=` (or `batch_slots=`).
        parallel: u32,
    },
    /// A key carries a value the engine would misread (non-finite float, zero `pin`).
    #[error("invalid value for `{key}`: {reason}")]
    InvalidValue {
        /// The request key.
        key: &'static str,
        /// Why the value is refused.
        reason: &'static str,
    },
}
