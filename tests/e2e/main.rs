//! Scenario tests (e2e): each runs a job from start to finish with the config in `config.toml`, playing every role.
//! Built only with the feature `e2e` (`mise run test-e2e`), because one scenario takes seconds and the unit and
//! integration tests already cover each command.
//!
//! `stage` is the shared setup and the way a script is played, `acts` the shared steps, one scenario per file.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../common/mod.rs"]
mod common;

mod acts;
mod stage;

mod repo_carry;
mod repo_flags;
mod repo_plain;
mod repo_queue;
mod repo_rework;
mod scratch;
