//! Scenario 6: the approval carried over a sync. After the merge approval, origin/main moves on (another clone pushes
//! a commit of another file to the bare origin; no conflict), and the lead takes it in with bnt sync → the PR head on
//! GitHub becomes the synced head → automerge enable carries the approval over (no new final) → GitHub merges →
//! cleanup → finish.
//!
//! The approval is carried only to a head that differs from the approved one by the sync merge alone.

use crate::acts::*;
use crate::repo_plain::{TO_REPORT, TO_SYNC};
use crate::stage::{Step, Who, World, play};

/// Someone else adds another file (c.txt) on main and pushes it to origin (no conflict with the integration branch).
fn main_advances(w: &mut World) {
    let other = w.s.dir.join("other");
    w.git(
        &w.s.dir.clone(),
        &[
            "clone",
            "-q",
            &w.origin().display().to_string(),
            &other.display().to_string(),
        ],
    );
    crate::common::set_git_ident(&w.s.dir, &crate::common::path_with_git(), &other);
    std::fs::write(other.join("c.txt"), "c\n").unwrap();
    w.git(&other, &["add", "."]);
    w.git(&other, &["commit", "-q", "-m", "add c.txt (another PR)"]);
    w.git(&other, &["push", "-q", "origin", "main"]);
    // seen from GitHub, the PR head is one commit behind main (the compare answer of the fake gh)
    gh_file(
        w,
        "compare.json",
        r#"{"status":"diverged","ahead_by":1,"behind_by":1}"#,
    );
    w.vars
        .insert("other", w.git(&other, &["rev-parse", "HEAD"]));
}

/// The job's integration branch (`branch` of show --json).
fn int_branch(w: &mut World) -> String {
    let job = show_job(w);
    job["branch"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| w.fail(&format!("the job has no branch: {job}")))
}

/// The lead syncs, and the PR head on GitHub becomes the pushed head of the integration branch.
fn sync_after_approval(w: &mut World) {
    let approved = pr_head(w);
    sync(w);
    let branch = int_branch(w);
    let head = w.git(&w.origin(), &["rev-parse", &format!("refs/heads/{branch}")]);
    if head == approved {
        w.fail("sync did not push the synced head to origin");
    }
    let other = w.vars["other"].clone();
    let contains = crate::common::git_cmd(&w.s.dir, &crate::common::path_with_git())
        .arg("-C")
        .arg(w.origin())
        .args(["merge-base", "--is-ancestor", &other, &head])
        .status()
        .unwrap()
        .success();
    if !contains {
        w.fail("the pushed head of the integration branch does not contain the new main");
    }
    gh_file(
        w,
        "pr.json",
        &format!(
            r#"{{"url":"https://github.com/o/r/pull/7","number":7,"state":"OPEN","headRefOid":"{head}"}}"#
        ),
    );
    gh_file(
        w,
        "compare.json",
        r#"{"status":"ahead","ahead_by":2,"behind_by":0}"#,
    );
}

/// Turned on by carrying the approval over (the last automerge event in the ledger has op=enable and carried).
fn automerge_carried(w: &mut World) {
    automerge(w);
    let db = w.root().join(banto_cli::names::DB_FILE);
    let data: String = rusqlite::Connection::open(db)
        .unwrap()
        .query_row(
            "SELECT data FROM events WHERE ev='automerge' ORDER BY seq DESC LIMIT 1",
            [],
            |x| x.get(0),
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&data).unwrap();
    if v["op"] != "enable" || v["carried"].is_null() {
        w.fail(&format!("not turned on by carrying the approval over: {v}"));
    }
}

#[rustfmt::skip]
const SCRIPT: &[Step] = &[
    Step { name: "banto starts the job", who: Who::Banto, phase: "banto", act: start_repo },
];

#[rustfmt::skip]
const CARRY: &[Step] = &[
    Step { name: "lead posts the final", who: Who::Lead, phase: "final-ready", act: final_post },
    Step { name: "banto approves with a button", who: Who::Lead, phase: "awaiting-final", act: approve },
    Step { name: "lead reads the answer", who: Who::Lead, phase: "message", act: lead_inbox },
    Step { name: "origin/main moves on (another PR merged)", who: Who::Lead, phase: "approved", act: main_advances },
    Step { name: "lead syncs", who: Who::Lead, phase: "approved", act: sync_after_approval },
    Step { name: "lead turns on auto-merge with the carried approval", who: Who::Lead, phase: "approved", act: automerge_carried },
    Step { name: "GitHub merges the PR", who: Who::Lead, phase: "merge-wait", act: github_merges },
    Step { name: "lead cleans up", who: Who::Lead, phase: "base-merged", act: cleanup },
    Step { name: "lead closes the job", who: Who::Lead, phase: "base-merged", act: finish },
    Step { name: "closed", who: Who::Lead, phase: "closed", act: done },
];

#[test]
fn approval_carries_over_sync_merge_of_advanced_main() {
    let mut w = World::new();
    play(&mut w, SCRIPT);
    play(&mut w, TO_REPORT);
    play(&mut w, TO_SYNC);
    play(&mut w, CARRY);
}
