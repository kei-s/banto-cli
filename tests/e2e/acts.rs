//! The steps the scenarios share (the commands a role runs). A scenario file writes only what differs (the start
//! arguments, a rework, a sync) and lists these functions in its script.
//!
//! There is one task (`TASK`). Its VERIFY is `test -f b.txt` (repo) or whether the report's artifact exists (scratch).

use std::path::PathBuf;

use crate::stage::{Who, World};

pub const TASK: &str = "t1";

/// The project of the jobs (a `[projects.<name>]` table of the config).
pub const PROJECT: &str = "app";

/// The job text (stdin of start and queue add).
const JOB_TEXT: &str = "add b.txt\n";

/// The arguments of start and queue add (with the test repository when `kind` is repo). `extra` is --mcp, --web and
/// the like.
pub fn start_args(w: &World, kind: &str, extra: &[&str]) -> Vec<String> {
    let mut a: Vec<String> = ["--project", PROJECT, "--kind", kind]
        .iter()
        .map(|s| s.to_string())
        .collect();
    a.extend(extra.iter().map(|s| s.to_string()));
    if kind == "repo" {
        a.push(w.repo().display().to_string());
    }
    a.extend(["demo".to_string(), "e2e-demo".to_string()]);
    a
}

/// The banto starts a job and the launched lead is bound.
pub fn start_with(w: &mut World, kind: &str, extra: &[&str]) {
    let mut args = vec!["start".to_string()];
    args.extend(start_args(w, kind, extra));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    w.bnt(Who::Banto, &args, Some(JOB_TEXT));
    w.boot(Who::Lead);
}

pub fn start_repo(w: &mut World) {
    start_with(w, "repo", &[]);
}

pub fn lead_inbox(w: &mut World) {
    w.bnt(Who::Lead, &["inbox"], None);
}

/// For an --mcp job, the lead runs bnt mcp check on a record that shows the tools loaded (a usable
/// deferred_tools_delta).
pub fn lead_mcp_check(w: &mut World) {
    w.write_transcript(
        &Who::Lead,
        &[
            r#"{"attachment":{"type":"deferred_tools_delta","pendingMcpServers":["x"],"failedMcpServers":[]}}"#,
            r#"{"attachment":{"type":"deferred_tools_delta","addedNames":["mcp__x__read"],"pendingMcpServers":[],"failedMcpServers":[]}}"#,
        ],
    );
    w.bnt(Who::Lead, &["mcp", "check"], None);
}

pub fn worker_inbox(w: &mut World) {
    w.bnt(Who::Worker(TASK), &["inbox"], None);
}

fn write_brief(w: &World, verify: &str, review: &str) {
    let brief = w.job_dir().join("briefs").join(format!("{TASK}.md"));
    std::fs::write(
        &brief,
        format!(
            "GOAL: add b.txt\nSCOPE: Paths: b.txt\nACCEPTANCE:\n- b.txt exists\nVERIFY: {verify}\nSETUP: none\nFORBIDDEN: Paths:\nNOTES: scenario test\nREVIEW: {review}\nWAVE: 1\n"
        ),
    )
    .unwrap();
}

/// Writes the brief (REVIEW: yes) and launches the worker.
pub fn brief_and_worker(w: &mut World) {
    write_brief(w, "test -f b.txt", "yes");
    w.bnt(Who::Lead, &["worker", TASK], None);
    w.boot(Who::Worker(TASK));
}

fn reports(w: &World) -> PathBuf {
    w.job_dir().join("reports")
}

/// Fills the (unfilled) of the report template and runs the report step
/// (`bnt slot -- <VERIFY> > <log> 2>&1; bnt report --verify-log <log>`).
pub fn report(w: &mut World, verify: &[&str]) {
    let who = Who::Worker(TASK);
    let report = reports(w).join(format!("{TASK}.md"));
    let t = std::fs::read_to_string(&report).unwrap();
    std::fs::write(&report, t.replace("(unfilled)", "none")).unwrap();
    let mut args = vec!["slot", "--"];
    args.extend(verify);
    let o = w.bnt(who, &args, None);
    let log = reports(w).join(format!("{TASK}.worker-verify.log"));
    std::fs::write(&log, format!("{}{}", o.stdout, o.stderr)).unwrap();
    w.bnt(
        who,
        &["report", "--verify-log", &log.display().to_string()],
        None,
    );
}

/// Writes `text` to `file` in the worktree and commits it.
pub fn commit(w: &World, file: &str, text: &str, msg: &str) {
    let wt = w.cwd(&Who::Worker(TASK));
    std::fs::write(wt.join(file), text).unwrap();
    w.git(&wt, &["add", "."]);
    w.git(&wt, &["commit", "-q", "-m", msg]);
}

/// The worker adds b.txt, commits and reports.
pub fn worker_work(w: &mut World) {
    commit(w, "b.txt", "b\n", "add b.txt");
    report(w, &["test", "-f", "b.txt"]);
}

pub fn verify_task(w: &mut World) {
    w.bnt(Who::Lead, &["verify", TASK], None);
}

pub fn reviewer(w: &mut World) {
    w.bnt(Who::Lead, &["reviewer", TASK], None);
    w.boot(Who::Reviewer(TASK));
}

fn reviewer_says(w: &mut World, verdict: &str) {
    let p = reports(w).join(format!("{TASK}.reviewer.md"));
    std::fs::write(&p, verdict).unwrap();
    w.bnt(Who::Reviewer(TASK), &["report"], None);
}

pub fn reviewer_ok(w: &mut World) {
    reviewer_says(w, "VERDICT: OK\nno findings\n");
}

/// The reviewer returns needs-fix with one finding.
pub fn reviewer_fix(w: &mut World) {
    reviewer_says(
        w,
        "VERDICT: needs-fix (1)\n1. b.txt has no second line fixed (ACCEPTANCE not met)\n",
    );
}

pub fn merge(w: &mut World) {
    w.bnt(Who::Lead, &["merge", TASK], None);
}

pub fn verify_integration(w: &mut World) {
    w.bnt(Who::Lead, &["verify", "--integration"], None);
}

pub fn pr_create(w: &mut World) {
    let body = w.job_dir().join("pr-body.md");
    std::fs::write(&body, "## Summary\nadd b.txt\n").unwrap();
    w.bnt(
        Who::Lead,
        &[
            "pr",
            "create",
            "--title",
            "add b.txt",
            "--file",
            &body.display().to_string(),
        ],
        None,
    );
}

pub fn sync(w: &mut World) {
    w.bnt(Who::Lead, &["sync"], None);
}

/// A final that asks for the merge approval.
pub fn final_post(w: &mut World) {
    let body = "Made the PR. May it be merged?\n\n## Decision 1: merge\n- Decide: whether to merge the PR\n- Options: A: merge (--approve merge) / B: hold\n- Recommend: A\n- Why: the integration verify passed\n- If not chosen: hold\n- Approval: merge\n\n## History\nscenario test\n";
    post_final(w, body);
}

pub fn post_final(w: &mut World, body: &str) {
    let o = w.bnt(Who::Lead, &["post", "final"], Some(body));
    w.vars.insert("final", o.message_id().to_string());
}

/// The banto approves the merge with a button. The hook puts the button answer in the ledger, and `bnt` picks the
/// approval route by checking the ledger.
pub fn approve(w: &mut World) {
    let input = serde_json::json!({
        "session_id": crate::stage::BANTO_SID, "hook_event_name": "PostToolUse",
        "tool_name": "AskUserQuestion", "tool_use_id": "toolu_e2e",
        "tool_response": {"answers": {format!("Merge {}?", w.job()): "Merge"}},
    });
    w.bnt(
        Who::Banto,
        &["hook", "ask-answer"],
        Some(&input.to_string()),
    );
    answer(w, &["--approve", "merge"]);
}

/// The banto answers the final with option 1 (`extra` is --approve and the like; no scenario tries a wait, so
/// `--no-wait`).
pub fn answer(w: &mut World, extra: &[&str]) {
    w.bnt(Who::Banto, &["inbox"], None);
    let id = w.vars["final"].clone();
    let mut args = vec!["post", "answer", &id, "--choice", "1=1", "--no-wait"];
    args.extend(extra);
    w.bnt(Who::Banto, &args, Some("go with A\n"));
}

/// The GitHub side (answers of the fake gh): auto-merge allowed, squash only, required check ci.
pub fn automerge(w: &mut World) {
    gh_file(w, "repo-view.json", r#"{"nameWithOwner":"o/r"}"#);
    gh_file(
        w,
        "api_repos_o_r.json",
        r#"{"allow_auto_merge":true,"allow_merge_commit":false,"allow_squash_merge":true,"allow_rebase_merge":false}"#,
    );
    gh_file(
        w,
        "api_repos_o_r_rules_branches_main.json",
        r#"[{"type":"required_status_checks","parameters":{"required_status_checks":[{"context":"ci"}]}}]"#,
    );
    w.bnt(Who::Lead, &["automerge", "enable"], None);
}

/// The head of the PR in the fake gh (`headRefOid`).
pub fn pr_head(w: &World) -> String {
    let pr: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(w.s.dir.join("gh/pr.json")).unwrap())
            .unwrap();
    pr["headRefOid"].as_str().unwrap().to_string()
}

/// GitHub merged the PR with auto-merge: origin's main moves to the head of the integration branch and the PR is
/// MERGED.
pub fn github_merges(w: &mut World) {
    let head = pr_head(w);
    w.git(&w.origin(), &["update-ref", "refs/heads/main", &head]);
    gh_file(
        w,
        "pr.json",
        &format!(
            r#"{{"url":"https://github.com/o/r/pull/7","number":7,"state":"MERGED","headRefOid":"{head}","mergeCommit":{{"oid":"{head}"}}}}"#
        ),
    );
}

pub fn cleanup(w: &mut World) {
    w.bnt(Who::Lead, &["cleanup", "--merged"], None);
}

pub fn finish(w: &mut World) {
    w.bnt(
        Who::Lead,
        &["finish", "done", "--result", "success"],
        Some("merged\n"),
    );
}

pub fn done(_: &mut World) {}

/// The job as the banto's `bnt show <job> --json` gives it (the `job` object).
pub fn show_job(w: &mut World) -> serde_json::Value {
    let job = w.job();
    let o = w.bnt(Who::Banto, &["show", &job, "--json"], None);
    let mut v: serde_json::Value = serde_json::from_str(&o.stdout)
        .unwrap_or_else(|e| w.fail(&format!("show --json is not JSON: {e}")));
    v["job"].take()
}

/// A file the fake gh reads.
pub fn gh_file(w: &World, name: &str, body: &str) {
    crate::common::swap_in(&w.s.dir.join("gh"), name, body);
}
