//! Test-only engine for the bridge's HTTP tests: the `alkahest-strata` mock engine
//! (`alkahest_strata::mock`), built as a binary of this crate so the tests can find it through
//! `CARGO_BIN_EXE_strata-bridge-mock-engine`.

fn main() -> std::process::ExitCode {
    alkahest_strata::mock::run()
}
