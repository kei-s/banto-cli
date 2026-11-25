//! Roles on the Codex CLI (`[agent] kind = "codex"`): what bnt starts codex with, the starts it refuses, the check that
//! the gate is alive before a start, the doctor lines and the install of the Codex plugin.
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
    fs::create_dir_all(s.dir.join(".codex")).unwrap();
    fs::write(codex_config(&s), TRUSTED).unwrap();
    fs::write(s.dir.join("codex-plugins"), "banto@banto\n").unwrap();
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

/// The hook trust of the four bnt hooks as codex keeps it in its config.toml (`[hooks.state]`)
const TRUSTED: &str = r#"model = "x"
[hooks.state."plugin:banto@banto:session_start:0:0"]
trusted_hash = "sha256:01"
[hooks.state."plugin:banto@banto:pre_tool_use:0:0"]
trusted_hash = "sha256:02"
[hooks.state."plugin:banto@banto:user_prompt_submit:0:0"]
trusted_hash = "sha256:03"
[hooks.state."plugin:banto@banto:stop:0:0"]
trusted_hash = "sha256:04"
"#;

fn codex_config(s: &Sandbox) -> std::path::PathBuf {
    s.dir.join(".codex").join("config.toml")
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
    let o = start_worker(&s);
    o.ok();
    // the start line shows codex's own default, not the Claude Code model of [models] worker
    assert!(o.stdout.contains("(model default)"), "{}", o.stdout);
    let a = codex_args(&s).expect("codex did not start");
    for (k, v) in [
        ("--enable", "hooks"),
        ("--ask-for-approval", "never"),
        ("--sandbox", "danger-full-access"),
        ("-c", "web_search=\"disabled\""),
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

/// At a blocked screen that bnt does not answer (codex's hook review, for one), a worker on codex without the
/// SessionStart mark is not taken as started either: its terminal is stopped and it is exit 13
#[test]
fn worker_on_codex_at_an_unknown_blocked_screen_without_the_mark_is_stopped() {
    let s = lab("scratch", "");
    fs::write(s.dir.join("hc-run-status"), "blocked").unwrap();
    fs::write(
        s.dir.join("hc-run-screen"),
        "Hooks need review\n  banto: PreToolUse\n> Review hooks\n",
    )
    .unwrap();
    write_brief(&s, T);
    let mut c = herd(&s);
    c.env_remove("FAKE_CODEX_BNT")
        .env(names::env_var("TRUST_WAIT_MS"), "300")
        .args(["worker", T]);
    run(&mut c, None).fails(13);
    let term = format!("{SHORT}-{T}");
    assert!(
        s.hc_calls()
            .iter()
            .any(|c| c.starts_with("kill") && c.contains(&term)),
        "{:?}",
        s.hc_calls()
    );
}

/// codex's folder trust prompt (no state in hc) of a worker's workspace is answered with codex's own key: Enter on
/// "1. Trust and continue" (Claude Code's `down enter` would pick "Back")
#[test]
fn worker_on_codex_at_the_folder_trust_prompt_answers_it_with_enter() {
    let s = lab("scratch", "");
    fs::write(s.dir.join("hc-run-status"), "starting").unwrap();
    fs::write(
        s.dir.join("hc-run-screen"),
        "  Folder access\n  /x/wt\n\n  Trust this folder? Codex can read, edit, and run files here.\n\n› 1. Trust and continue\n  2. Back to Agent Command Center\n",
    )
    .unwrap();
    write_brief(&s, T);
    let mut c = herd(&s);
    c.env_remove("FAKE_CODEX_BNT")
        .env(names::env_var("TRUST_WAIT_MS"), "300")
        .args(["worker", T]);
    // the fake screen stays: a start stopped at a prompt
    run(&mut c, None).fails(5);
    let term = format!("{SHORT}-{T}");
    let keys: Vec<String> = s
        .hc_calls()
        .into_iter()
        .filter(|c| c.starts_with("keys"))
        .collect();
    assert!(!keys.is_empty(), "{:?}", s.hc_calls());
    assert!(
        keys.iter().all(|k| k == &format!("keys {term} enter")),
        "{keys:?}"
    );
}

/// A worker on codex with `[agent] codex_model` starts codex with it and shows it in the start line and the ledger
#[test]
fn worker_on_codex_uses_the_codex_model() {
    let s = lab("scratch", "codex_model = \"gpt-test\"\n");
    let o = start_worker(&s);
    o.ok();
    assert!(o.stdout.contains("(model gpt-test)"), "{}", o.stdout);
    assert!(has_pair(&codex_args(&s).unwrap(), "--model", "gpt-test"));
    // the worker event of the ledger keeps the model
    let m: String = s
        .db()
        .query_row(
            "SELECT json_extract(data, '$.model') FROM events
             WHERE job=?1 AND json_extract(data, '$.op')='worker' AND json_extract(data, '$.task')=?2",
            [JOB, T],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(m, "gpt-test");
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

/// Before a start bnt checks that the gate of codex is alive, and starts nothing when it is not (exit 13): codex is not
/// logged in, the bnt hooks are not trusted (one of them, or no config.toml), or the hooks feature is off
#[test]
fn codex_role_does_not_start_while_the_gate_is_not_ready() {
    let s = lab("scratch", "");
    let pre = codex_config(&s);
    let worker = |env: &[(&str, &str)]| {
        write_brief(&s, T);
        let mut c = herd(&s);
        c.envs(env.iter().copied()).args(["worker", T]);
        run(&mut c, None)
    };
    let o = worker(&[("FAKE_CODEX_LOGIN_EXIT", "1")]);
    o.fails(13);
    assert!(o.stderr.contains("codex login"), "{}", o.stderr);
    worker(&[("FAKE_CODEX_HOOKS", "false")]).fails(13);
    fs::write(&pre, TRUSTED.replace("sha256:02", "")).unwrap();
    let o = worker(&[]);
    o.fails(13);
    assert!(o.stderr.contains("/hooks"), "{}", o.stderr);
    fs::remove_file(&pre).unwrap();
    worker(&[]).fails(13);
    assert_eq!(codex_args(&s), None);
    assert!(!s.hc_calls().iter().any(|c| c.starts_with("run ")));
    // the lead too
    start_lead(&s, &[]).fails(13);
    assert_eq!(codex_args(&s), None);
}

fn doctor(s: &Sandbox, env: &[(&str, &str)]) -> Out {
    let mut c = s.cmd();
    wire(s, &mut c).envs(env.iter().copied()).arg("doctor");
    run(&mut c, None)
}

/// doctor checks the gate of codex without writing anything: the login (its output is not shown), the hooks feature,
/// the plugin and the trust of the bnt hooks, each NG with the fix. The trust cannot be matched with the current
/// definition, which doctor says in a warning
#[test]
fn doctor_reads_the_gate_of_codex() {
    let s = lab("scratch", "");
    let before = fs::read_to_string(codex_config(&s)).unwrap();
    let o = doctor(&s, &[]);
    assert!(!o.stdout.contains("NG: "), "{}", o.stdout);
    assert!(o.stdout.contains("Warning: "), "{}", o.stdout);
    // the roles' models are codex's own default, not the Claude Code models of [models]
    assert!(
        o.stdout
            .lines()
            .any(|l| l == "Default models: worker default, reviewer default, lead default"),
        "{}",
        o.stdout
    );
    // the login line's own output (an account) never shows
    let o = doctor(
        &s,
        &[
            ("FAKE_CODEX_LOGIN_EXIT", "1"),
            ("FAKE_CODEX_HOOKS", "false"),
        ],
    );
    assert!(!o.stdout.contains("someone@"), "{}", o.stdout);
    assert!(!o.stderr.contains("someone@"), "{}", o.stderr);
    let ng: Vec<&str> = o.stdout.lines().filter(|l| l.starts_with("NG: ")).collect();
    assert!(ng.iter().any(|l| l.contains("codex login")), "{ng:?}");
    assert!(ng.iter().any(|l| l.contains("--enable hooks")), "{ng:?}");
    // a plugin that is installed but disabled is NG too
    let o = doctor(&s, &[("FAKE_CODEX_PLUGIN_ENABLED", "false")]);
    let ng: Vec<&str> = o.stdout.lines().filter(|l| l.starts_with("NG: ")).collect();
    assert!(ng.iter().any(|l| l.contains("plugin list")), "{ng:?}");
    fs::write(codex_config(&s), "").unwrap();
    fs::remove_file(s.dir.join("codex-plugins")).unwrap();
    let o = doctor(&s, &[]);
    let ng: Vec<&str> = o.stdout.lines().filter(|l| l.starts_with("NG: ")).collect();
    assert!(ng.iter().any(|l| l.contains("/hooks")), "{ng:?}");
    assert!(ng.iter().any(|l| l.contains("plugin list")), "{ng:?}");
    // nothing was written in the settings of codex
    assert_eq!(fs::read_to_string(codex_config(&s)).unwrap(), "");
    assert!(!before.is_empty());
    let calls = fs::read_to_string(s.dir.join("codex-calls.log")).unwrap();
    assert!(
        calls.lines().all(|l| l.starts_with("login status")
            || l.starts_with("features list")
            || l.starts_with("plugin list")),
        "{calls}"
    );
}

/// `bnt hook install-plugin` (bnt self install runs it) adds the Codex plugin from the plugin root when codex is found,
/// besides Claude Code's for the banto; without codex it is skipped
#[test]
fn install_plugin_adds_the_codex_plugin_only_when_codex_is_there() {
    let s = Sandbox::new();
    let root = s.dir.join(".local/share/banto/plugin");
    fs::create_dir_all(root.parent().unwrap()).unwrap();
    copy_tree(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("share/plugin"),
        &root,
    );
    let install = |s: &Sandbox| {
        let mut c = s.cmd();
        c.env("CODEX_HOME", s.dir.join(".codex"))
            .args(["hook", "install-plugin"]);
        run(&mut c, None)
    };
    install(&s).ok();
    assert!(!s.dir.join("codex-calls.log").exists());
    s.codex();
    install(&s).ok();
    let calls = fs::read_to_string(s.dir.join("codex-calls.log")).unwrap();
    let calls: Vec<&str> = calls.lines().collect();
    assert!(
        calls.contains(&format!("plugin marketplace add {}", root.display()).as_str()),
        "{calls:?}"
    );
    assert!(calls.contains(&"plugin add banto@banto"), "{calls:?}");
    assert!(
        !calls.iter().any(|c| c.contains("dangerously")),
        "{calls:?}"
    );
    // installed already: the add runs again, since codex runs the hooks from its own copy that only the add refreshes
    fs::remove_file(s.dir.join("codex-calls.log")).unwrap();
    install(&s).ok();
    let calls = fs::read_to_string(s.dir.join("codex-calls.log")).unwrap();
    assert!(
        calls.lines().any(|l| l == "plugin add banto@banto"),
        "{calls}"
    );
}
