//! `strata-mock-engine`: a stand-in for `strata-inkling --serve` with deterministic output.
//!
//! The implementation lives in `alkahest_strata::mock`, so other crates' tests (the HTTP bridge)
//! can build the same engine as a binary of their own; see that module for the flags.

fn main() -> std::process::ExitCode {
    alkahest_strata::mock::run()
}
