//! Scenario 7 (scratch): a job that does not touch code (kind scratch: no repo, integration branch or worktree).
//! start → worker → the worker writes the artifact in reports/ and reports → verify (no integration, so final-ready
//! after verify) → cleanup <task> → the pitfalls and memory notes → final → answer → finish.

use crate::acts::*;
use crate::stage::{Step, Who, World, play};

/// The artifact (under reports/).
fn artifact(w: &World) -> std::path::PathBuf {
    w.job_dir().join("reports").join(format!("{TASK}.out.md"))
}

fn start_scratch(w: &mut World) {
    start_with(w, "scratch", &[]);
}

/// Writes the brief (VERIFY is whether the artifact exists; REVIEW: no) and launches the worker.
fn brief_and_worker_scratch(w: &mut World) {
    let brief = w.job_dir().join("briefs").join(format!("{TASK}.md"));
    let art = artifact(w).display().to_string();
    std::fs::write(
        &brief,
        format!(
            "GOAL: write the findings to reports/{TASK}.out.md\nSCOPE: Paths: none\nACCEPTANCE:\n- the artifact is in reports/\nVERIFY: test -s {art}\nSETUP: none\nFORBIDDEN: Paths:\nNOTES: scenario test\nREVIEW: no\nWAVE: 1\n"
        ),
    )
    .unwrap();
    w.bnt(Who::Lead, &["worker", TASK], None);
    w.boot(Who::Worker(TASK));
}

/// The worker writes the artifact in reports/ and reports (no commit on any branch).
fn worker_work_scratch(w: &mut World) {
    let art = artifact(w);
    std::fs::write(&art, "# Findings\n- there is no b.txt\n").unwrap();
    let art = art.display().to_string();
    report(w, &["test", "-s", &art]);
}

fn cleanup_task(w: &mut World) {
    w.bnt(Who::Lead, &["cleanup", TASK], None);
}

/// A job other than repo writes one line to the project's pitfalls.md and memory.md before the final (next shows the
/// paths; forgetting only gives a note).
fn final_scratch(w: &mut World) {
    let proj = w.root().join(banto_cli::names::PROJECTS_DIR).join(PROJECT);
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(
        proj.join(banto_cli::names::PROJECT_PITFALLS),
        "- no artifact — cause: forgot to write it — avoid: VERIFY checks it exists\n",
    )
    .unwrap();
    std::fs::write(
        proj.join(banto_cli::names::PROJECT_MEMORY),
        "- a scratch artifact goes in reports/\n",
    )
    .unwrap();
    let body = "Put the findings in reports/t1.out.md. May the job close with this artifact?\n\n## Decision 1: artifact\n- Decide: whether to close with the artifact\n- Options: A: close / B: look again\n- Recommend: A\n- Why: verify passed\n- If not chosen: look again\n- Approval: none\n\n## Work\n- changed a thing\n\n## Checks\n- ran the tests\n\n## History\nscenario test\n";
    post_final(w, body);
}

fn answer_close(w: &mut World) {
    answer(w, &[]);
}

#[rustfmt::skip]
const SCRIPT: &[Step] = &[
    Step { name: "banto starts the scratch job", who: Who::Banto, phase: "banto", act: start_scratch },
    Step { name: "lead reads the job", who: Who::Lead, phase: "message", act: lead_inbox },
    Step { name: "lead writes the brief and launches the worker", who: Who::Lead, phase: "start", act: brief_and_worker_scratch },
    Step { name: "worker writes the artifact and reports", who: Who::Worker(TASK), phase: "work", act: worker_work_scratch },
    Step { name: "lead reads the report", who: Who::Lead, phase: "message", act: lead_inbox },
    Step { name: "lead verifies", who: Who::Lead, phase: "workers", act: verify_task },
    Step { name: "lead closes the task", who: Who::Lead, phase: "final-ready", act: cleanup_task },
    Step { name: "lead posts the final", who: Who::Lead, phase: "final-ready", act: final_scratch },
    Step { name: "banto answers", who: Who::Lead, phase: "awaiting-final", act: answer_close },
    Step { name: "lead reads the answer", who: Who::Lead, phase: "message", act: lead_inbox },
    Step { name: "lead closes the job", who: Who::Lead, phase: "final-ready", act: finish },
    Step { name: "closed", who: Who::Lead, phase: "closed", act: done },
];

#[test]
fn scratch_job_runs_to_finish() {
    let mut w = World::new();
    play(&mut w, SCRIPT);
}
