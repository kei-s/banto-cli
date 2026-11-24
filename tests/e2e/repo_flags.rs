//! Scenarios 2 and 3: a repo job with --mcp or --web. It runs like the plain scenario (repo_plain), and the job in the
//! ledger keeps the flag that start got.

use crate::acts::*;
use crate::repo_plain::{TO_CLOSE, TO_REPORT, TO_SYNC, after_start};
use crate::stage::{Step, Who, World, play};

fn start_mcp(w: &mut World) {
    start_with(w, "repo", &["--mcp"]);
}

fn start_web(w: &mut World) {
    start_with(w, "repo", &["--web"]);
}

/// The job in the ledger keeps the flag that start got (`mcp` or `web` of show --json is true).
fn flag_kept(w: &mut World, key: &str) {
    let job = show_job(w);
    if job[key] != true {
        w.fail(&format!("{key} of the job is not true: {job}"));
    }
}

fn mcp_kept(w: &mut World) {
    flag_kept(w, "mcp");
}

fn web_kept(w: &mut World) {
    flag_kept(w, "web");
}

#[rustfmt::skip]
const START_MCP: &[Step] = &[
    Step { name: "banto starts the job with --mcp", who: Who::Banto, phase: "banto", act: start_mcp },
    Step { name: "the job keeps --mcp", who: Who::Lead, phase: "message", act: mcp_kept },
    Step { name: "lead reads the job", who: Who::Lead, phase: "message", act: lead_inbox },
    Step { name: "lead checks the MCP tools", who: Who::Lead, phase: "mcp-check", act: lead_mcp_check },
];

#[rustfmt::skip]
const START_WEB: &[Step] = &[
    Step { name: "banto starts the job with --web", who: Who::Banto, phase: "banto", act: start_web },
    Step { name: "the job keeps --web", who: Who::Lead, phase: "message", act: web_kept },
];

#[test]
fn mcp_repo_job_runs_to_finish() {
    let mut w = World::new();
    play(&mut w, START_MCP);
    // START_MCP already read the job: an --mcp job runs bnt mcp check after reading and before the brief
    play(&mut w, &TO_REPORT[1..]);
    play(&mut w, TO_SYNC);
    play(&mut w, TO_CLOSE);
}

#[test]
fn web_repo_job_runs_to_finish() {
    let mut w = World::new();
    play(&mut w, START_WEB);
    after_start(&mut w);
}
