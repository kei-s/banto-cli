//! Scenario 1: a plain job (kind repo). start → worker → report → verify → reviewer → merge → integration verify →
//! PR → final → approval answer (the hook puts the button answer in the ledger, then `--approve merge`) → automerge →
//! GitHub merges → cleanup → finish done.
//!
//! The approval comes from the banto's answer, not from a `[[delegate]]` of the config, so the result does not
//! depend on the delegation's end date. The test repository is not banto-cli itself (no Cargo.toml), so after the
//! merge the job goes to base-merged (clean up and close), not to install.
//! The scenarios that start with --mcp, --web or from the queue use the same tables after start.

use crate::acts::*;
use crate::stage::{Step, Who, World, play};

/// After start, up to the worker's report.
#[rustfmt::skip]
pub const TO_REPORT: &[Step] = &[
    Step { name: "lead reads the job", who: Who::Lead, phase: "message", act: lead_inbox },
    Step { name: "lead writes the brief and launches the worker", who: Who::Lead, phase: "start", act: brief_and_worker },
    Step { name: "worker finishes and reports", who: Who::Worker(TASK), phase: "work", act: worker_work },
    Step { name: "lead reads the report", who: Who::Lead, phase: "message", act: lead_inbox },
    Step { name: "lead verifies", who: Who::Lead, phase: "workers", act: verify_task },
];

/// After verify: the reviewer's OK, the integration, the PR and catching up with origin/main (before the final).
#[rustfmt::skip]
pub const TO_SYNC: &[Step] = &[
    Step { name: "lead launches the reviewer", who: Who::Lead, phase: "workers", act: reviewer },
    Step { name: "reviewer reviews and reports", who: Who::Reviewer(TASK), phase: "review", act: reviewer_ok },
    Step { name: "lead reads the review", who: Who::Lead, phase: "message", act: lead_inbox },
    Step { name: "lead merges into the integration branch", who: Who::Lead, phase: "workers", act: merge },
    Step { name: "lead runs the integration verify", who: Who::Lead, phase: "final-ready", act: verify_integration },
    Step { name: "lead creates the PR (pr-create is not asked)", who: Who::Lead, phase: "final-ready", act: pr_create },
    Step { name: "lead catches up with origin/main", who: Who::Lead, phase: "final-ready", act: sync },
];

/// From the final's approval to the close.
#[rustfmt::skip]
pub const TO_CLOSE: &[Step] = &[
    Step { name: "lead posts the final", who: Who::Lead, phase: "final-ready", act: final_post },
    Step { name: "banto approves with a button", who: Who::Lead, phase: "awaiting-final", act: approve },
    Step { name: "lead reads the answer", who: Who::Lead, phase: "message", act: lead_inbox },
    Step { name: "lead turns on auto-merge", who: Who::Lead, phase: "approved", act: automerge },
    Step { name: "GitHub merges the PR", who: Who::Lead, phase: "merge-wait", act: github_merges },
    Step { name: "lead cleans up", who: Who::Lead, phase: "base-merged", act: cleanup },
    Step { name: "lead closes the job", who: Who::Lead, phase: "base-merged", act: finish },
    Step { name: "closed", who: Who::Lead, phase: "closed", act: done },
];

/// The plain scenario after start.
pub fn after_start(w: &mut World) {
    play(w, TO_REPORT);
    play(w, TO_SYNC);
    play(w, TO_CLOSE);
}

#[rustfmt::skip]
const START: &[Step] = &[
    Step { name: "banto starts the job", who: Who::Banto, phase: "banto", act: start_repo },
];

#[test]
fn plain_repo_job_runs_to_finish() {
    let mut w = World::new();
    play(&mut w, START);
    after_start(&mut w);
}
