//! Typed client for the `strata-inkling --serve` stdio line protocol.
//!
//! The Strata Inkling engine is token-in, token-out: the front writes one ASCII command per
//! line on the engine's stdin (`GEN <max_new> [k=v ...] <ids>`) and reads one event per line
//! from its stdout (`T <id>`, `DONE ...`). This crate is the Rust side of that wire:
//!
//! - [`proto`]: typed [`Command`]s with their encoders, typed [`Event`]s with a parser that
//!   never fails (unknown lines become [`Event::Unknown`] so a newer engine does not break an
//!   older client), and capability gating ([`Capabilities`]) so the client never sends a key the
//!   engine did not advertise (the engine answers `ERR unsupported key X` otherwise).
//! - [`codec`]: a bounded async line reader and the command writer.
//! - [`client`]: [`EngineProcess`], which spawns the engine, waits for `INFO` and `READY`, sends
//!   commands, streams events, runs a solo generation with cancel, and shuts the process down.
//!
//! The crate also ships `strata-mock-engine`, a small binary that speaks the same protocol with
//! deterministic output, used by the tests here and by the bridge's tests; its code is the
//! [`mock`] module, so the bridge crate builds the same engine as a binary of its own.
//!
//! Protocol reference: `docs/research/strata-engine-protocol-and-bridge-design.md`, section 1.

pub mod client;
pub mod codec;
pub mod mock;
pub mod proto;

pub use client::{ClientError, EngineProcess, Generation, SpawnConfig, StderrTarget};
pub use proto::{
    BDone, Badm, Capabilities, Command, DoneStats, EngineInfo, Event, FinishReason, GenOpts, Hold,
    Image, Pp, ProtoError, Ready,
};
