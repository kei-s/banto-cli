//! Roles on the Codex CLI (`[agent] kind = "codex"`): what bnt starts codex with, and the starts it refuses.
//!
//! hc and codex are fakes (tests/common/fake-hc.sh, fake-codex.sh). The fake hc runs the start command from `env` on, so
//! the fake codex writes the arguments and the environment it got. No model is called; CODEX_HOME is under the throwaway
//! HOME.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::process::Command;

use banto_cli::names;
use common::*;

const SHORT: &str = "demox";
const T: &str = "t1";
const TEST_PATH: &str = "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin";

/// One job (kind) with a bound lead, a registered banto, fake hc and fake codex, and `[agent] kind = "codex"` plus
/// `extra` in the config
fn lab(kind: &str, extra: &str) -> Sandbox {
    let s = Sandbox::new();
    s.hc();
    s.codex();
    run(s.banto().args(["banto", "register"]), None).ok();
    run(s.dev().args(["dev", "seed-job", JOB, "--kind", kind]), None).ok();
    s.bind(JOB, "lead", None, BIND, Some(SID));
    s.set_status(SHORT, "idle");
    s.write_config(&format!("[agent]\nkind = \"codex\"\n{extra}"));
    // run the started command from `env` on (the login shell would read the profile of the machine)
    let p = s.dir.join("hc-on-run");
    fs::write(
        &p,
        "#!/bin/sh\nwhile [ $# -gt 0 ] && [ \"$1\" != env ]; do shift; done\nexec \"$@\"\n",
    )
    .unwrap();
    make_executable(&p);
    s
}

/// The fakes (hc, codex, the settings folder of codex, the shell, PATH) and short waits. The fake codex plays the
/// SessionStart hook of a trusted plugin
fn wire<'a>(s: &Sandbox, c: &'a mut Command) -> &'a mut Command {
    s.with_hc(c)
        .env("CODEX_HOME", s.dir.join(".codex"))
        .env("FAKE_CODEX_BNT", env!("CARGO_BIN_EXE_bnt"))
        .env(names::env_var("SHELL"), "/bin/bash")
        .env(names::env_var("TRUST_POLL_MS"), "50")
        .env(names::env_var("TRUST_WAIT_MS"), "2000")
        .env("PATH", TEST_PATH)
}

fn herd(s: &Sandbox) -> Command {
    let mut c = s.lead();
    wire(s, &mut c);
    c
}

fn fore(s: &Sandbox) -> Command {
    let mut c = s.banto();
    wire(s, &mut c);
    c
}

fn write_brief(s: &Sandbox, task: &str) {
    let d = s.root().join(names::JOBS_DIR).join(JOB).join("briefs");
    fs::create_dir_all(&d).unwrap();
    fs::write(
        d.join(format!("{task}.md")),
        "GOAL: make something\nSCOPE: src/\nACCEPTANCE:\n- it passes\nVERIFY: true\nSETUP: none\nREVIEW: no\n",
    )
    .unwrap();
}

fn start_worker(s: &Sandbox) -> Out {
    write_brief(s, T);
    run(herd(s).args(["worker", T]), None)
}

fn start_lead(s: &Sandbox, extra: &[&str]) -> Out {
    let mut c = fore(s);
    c.args(["start", "--project", "proj", "--kind", "scratch"])
        .args(extra)
        .args(["alpha", "alpha-x"]);
    run(&mut c, Some("first line of the job\ndetails"))
}

/// The arguments the fake codex got at its session start (None when it did not start)
fn codex_args(s: &Sandbox) -> Option<Vec<String>> {
    fs::read_to_string(s.dir.join("codex-run.args"))
        .ok()
        .map(|t| t.lines().map(str::to_string).collect())
}

/// The environment the fake codex got at its session start
fn codex_env(s: &Sandbox) -> Vec<String> {
    fs::read_to_string(s.dir.join("codex-run.env"))
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

fn has_pair(args: &[String], a: &str, b: &str) -> bool {
    args.windows(2).any(|w| w[0] == a && w[1] == b)
}

/// A worker on codex: codex runs the hooks with approvals off and no OS sandbox (the gate is the pre-tool hook, as for
/// Claude Code), without the hosted web search, the code mode and the user's MCP servers, and never with the bypass of
/// the hook trust. Its environment says which agent runs there.
#[test]
fn worker_on_codex_starts_codex_with_the_gate_flags() {
    let s = lab("scratch", "");
    start_worker(&s).ok();
    let a = codex_args(&s).expect("codex did not start");
    for (k, v) in [
        ("--enable", "hooks"),
        ("--ask-for-approval", "never"),
        ("--sandbox", "danger-full-access"),
        ("-c", "web_search=\"disabled\""),
        ("-c", "features.code_mode.enabled=false"),
        ("-c", "mcp_servers={}"),
    ] {
        assert!(has_pair(&a, k, v), "no {k} {v}: {a:?}");
    }
    assert!(
        !a.iter().any(|x| x.contains("dangerously")),
        "a bypass flag: {a:?}"
    );
    // no codex_model: codex's own default
    assert!(!a.iter().any(|x| x == "--model"), "{a:?}");
    let e = codex_env(&s);
    for want in [
        format!("{}=codex", names::env_var(names::AGENT)),
        format!("{}=worker", names::env_var("ROLE")),
    ] {
        assert!(e.contains(&want), "no {want}: {e:?}");
    }
}

/// codex skips hooks the user has not trusted: a worker whose SessionStart hook did not run is not taken as started
/// (its hc state alone does not count); its terminal is stopped and it is exit 13
#[test]
fn worker_on_codex_without_the_start_mark_is_stopped() {
    let s = lab("scratch", "");
    write_brief(&s, T);
    let mut c = herd(&s);
    c.env_remove("FAKE_CODEX_BNT")
        .env(names::env_var("TRUST_WAIT_MS"), "300")
        .args(["worker", T]);
    run(&mut c, None).fails(13);
    assert!(codex_args(&s).is_some(), "codex did not start");
    let term = format!("{SHORT}-{T}");
    assert!(
        s.hc_calls()
            .iter()
            .any(|c| c.starts_with("kill") && c.contains(&term)),
        "{:?}",
        s.hc_calls()
    );
}

/// A lead on codex gets `[agent] codex_model` as --model; `[models] lead` is Claude Code's and does not go to codex.
/// `--web` keeps the web search.
#[test]
fn lead_on_codex_gets_the_codex_model() {
    let s = lab("scratch", "codex_model = \"gpt-test\"\n");
    start_lead(&s, &["--web"]).ok();
    let a = codex_args(&s).expect("codex did not start");
    assert!(has_pair(&a, "--model", "gpt-test"), "{a:?}");
    assert!(!a.iter().any(|x| x == "opus"), "{a:?}");
    assert!(!a.iter().any(|x| x.starts_with("web_search")), "{a:?}");
    assert!(codex_env(&s).contains(&format!("{}=lead", names::env_var("ROLE"))));
}

/// What codex cannot run is refused before anything starts: an SDK lead (exit 2), an `--mcp` or `--artifact` job and
/// a worker of an `--mcp` job (exit 13; bnt cannot read the MCP state of codex)
#[test]
fn codex_refuses_the_sdk_host_and_mcp_jobs() {
    let s = lab("scratch", "");
    start_lead(&s, &["--surface", "sdk"]).fails(2);
    start_lead(&s, &["--mcp"]).fails(13);
    start_lead(&s, &["--artifact"]).fails(13);
    s.allow_mcp(JOB);
    start_worker(&s).fails(13);
    assert_eq!(codex_args(&s), None);
    assert!(!s.hc_calls().iter().any(|c| c.starts_with("run ")));
}
