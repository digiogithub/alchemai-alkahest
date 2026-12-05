//! The `--serve` line protocol: commands written to the engine, events read from it, and the
//! capability gate between them.
//!
//! Framing: one line per message, fields separated by single spaces, no quoting. The engine
//! strips a trailing `\r`; outputs are at most 1024 bytes per line.

mod caps;
mod command;
mod error;
mod event;

pub use caps::{Capabilities, EngineInfo, Ready};
pub use command::{Command, GenOpts, Hold, percent_encode_path};
pub use error::ProtoError;
pub use event::{BDone, Badm, DONE_MAX_POSITIONAL, DoneStats, Event, FinishReason, Image, Pp};
