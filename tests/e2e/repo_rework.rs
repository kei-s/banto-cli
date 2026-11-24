//! Scenario 5: one rework. The reviewer returns needs-fix, the lead sends the finding back to the worker with
//! bnt post rework → the worker fixes and reports again → verify → the reviewer reviews again and says OK → merge →
//! the final of the plain scenario.

use crate::acts::*;
use crate::repo_plain::{TO_CLOSE, TO_REPORT};
use crate::stage::{Step, Who, World, play};

/// The lead sends the reviewer's finding back as it is (bnt post rework <task>).
fn rework(w: &mut World) {
    w.bnt(
        Who::Lead,
        &["post", "rework", TASK],
        Some("Reviewer: b.txt has no second line fixed (ACCEPTANCE not met). Add it and report again\n"),
    );
}

/// The worker reads the rework, fixes, commits and reports again.
fn worker_rework(w: &mut World) {
    worker_inbox(w);
    commit(w, "b.txt", "b\nfixed\n", "fix b.txt");
    report(w, &["test", "-f", "b.txt"]);
}

#[rustfmt::skip]
const SCRIPT: &[Step] = &[
    Step { name: "banto starts the job", who: Who::Banto, phase: "banto", act: start_repo },
];

#[rustfmt::skip]
const REWORK: &[Step] = &[
    Step { name: "lead launches the reviewer", who: Who::Lead, phase: "workers", act: reviewer },
    Step { name: "reviewer reports needs-fix", who: Who::Reviewer(TASK), phase: "review", act: reviewer_fix },
    Step { name: "lead reads the review", who: Who::Lead, phase: "message", act: lead_inbox },
    Step { name: "lead sends the finding back", who: Who::Lead, phase: "workers", act: rework },
    Step { name: "worker fixes and reports again", who: Who::Worker(TASK), phase: "message", act: worker_rework },
    Step { name: "lead reads the new report", who: Who::Lead, phase: "message", act: lead_inbox },
    Step { name: "lead verifies again", who: Who::Lead, phase: "workers", act: verify_task },
    Step { name: "lead launches the reviewer again", who: Who::Lead, phase: "workers", act: reviewer },
    Step { name: "reviewer reviews again and says OK", who: Who::Reviewer(TASK), phase: "review", act: reviewer_ok },
    Step { name: "lead reads the second review", who: Who::Lead, phase: "message", act: lead_inbox },
    Step { name: "lead merges into the integration branch", who: Who::Lead, phase: "workers", act: merge },
    Step { name: "lead runs the integration verify", who: Who::Lead, phase: "final-ready", act: verify_integration },
    Step { name: "lead creates the PR (pr-create is not asked)", who: Who::Lead, phase: "final-ready", act: pr_create },
    Step { name: "lead catches up with origin/main", who: Who::Lead, phase: "final-ready", act: sync },
];

#[test]
fn rework_once_then_merge_and_final() {
    let mut w = World::new();
    play(&mut w, SCRIPT);
    play(&mut w, TO_REPORT);
    play(&mut w, REWORK);
    play(&mut w, TO_CLOSE);
}
