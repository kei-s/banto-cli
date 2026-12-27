//! `bnt hook pre-tool` (PreToolUse): denies the forbidden operations of a worker's or reviewer's claude; for the lead's
//! claude it denies `bnt wait … &` and merges and publishing to main that do not go through bnt, the banto's claude gets
//! ask for those, and the user's claude passes everything.
//! The role comes from the claude pid in the ledger (`CLAUDE_PID` or an ancestor of the hook), never from `BANTO_ROLE`.
//! No real claude starts (the hook input JSON goes on stdin and `CLAUDE_PID` in the environment).

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use banto_cli::names;
use common::*;
use serde_json::{Value, json};

/// Fake pids bound in the ledger (above Linux's pid_max 4194304, so no real process has them)
const WORKER_PID: u32 = 9_000_001;
const LEAD_PID: u32 = 9_000_002;
const REVIEWER_PID: u32 = 9_000_003;
/// A claude not in the ledger (the user's claude, a child claude)
const OTHER_PID: u32 = 9_000_099;

const WORKER_BIND: &str = "bind-worker-t1";
const REVIEWER_BIND: &str = "bind-reviewer-t1";

/// One job with a lead, worker t1 and reviewer t1 bound, and the worktree of t1 in the ledger
struct Farm {
    s: Sandbox,
    wt: PathBuf,
    /// The main working tree (outside the worktree)
    main: PathBuf,
}

fn session_start(s: &Sandbox, c: &mut Command, sid: &str, pid: u32) {
    c.env_remove("CLAUDE_CODE_SESSION_ID")
        .env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), pid.to_string())
        .args(["hook", "session-start"]);
    let o = run(
        c,
        Some(&json!({"session_id": sid, "source": "startup"}).to_string()),
    );
    o.ok();
    let _ = s;
}

fn bind_with_pid(s: &Sandbox, role: &str, task: &str, bind: &str, pid: u32) {
    // a terminal name of its own for each role and task
    let term = format!("{role}-{task}");
    run(
        s.dev().args([
            "dev", "bind", "--job", JOB, "--role", role, "--task", task, "--bind", bind, "--term",
            &term,
        ]),
        None,
    )
    .ok();
    let mut c = s.cmd();
    c.env(names::env_var("ROLE"), role)
        .env(names::env_var("JOB"), JOB)
        .env(names::env_var("TASK"), task)
        .env(names::env_var("BIND"), bind);
    session_start(s, &mut c, &format!("session-{bind}"), pid);
}

fn set_wt(s: &Sandbox, task: &str, wt: &Path) {
    std::fs::create_dir_all(wt.join("src")).unwrap();
    s.db()
        .execute(
            "INSERT INTO tasks(job, task, verify, review, wt, branch) VALUES (?1, ?2, 'true', 0, ?3, ?4)
             ON CONFLICT(job, task) DO UPDATE SET wt=excluded.wt, branch=excluded.branch",
            rusqlite::params![JOB, task, wt.to_string_lossy(), format!("banto/demo-x--{task}")],
        )
        .unwrap();
}

fn farm() -> Farm {
    let s = Sandbox::new();
    s.seed_job(JOB, "active");
    s.bind(JOB, "lead", None, BIND, None);
    let mut c = s.lead_with(JOB, BIND, "");
    session_start(&s, &mut c, "session-lead", LEAD_PID);
    bind_with_pid(&s, "worker", "t1", WORKER_BIND, WORKER_PID);
    bind_with_pid(&s, "reviewer", "t1", REVIEWER_BIND, REVIEWER_PID);
    let wt = s.dir.join(names::JOBS_DIR).join("wt").join("t1");
    set_wt(&s, "t1", &wt);
    let main = s.dir.join("repo");
    std::fs::create_dir_all(&main).unwrap();
    Farm { s, wt, main }
}

fn bash_input(cmd: &str, cwd: &Path) -> String {
    json!({
        "session_id": "x",
        "cwd": cwd.to_string_lossy(),
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": cmd},
    })
    .to_string()
}

/// Runs `bnt hook pre-tool` with only `CLAUDE_PID` (no BANTO_ROLE and the like)
fn pre_tool(s: &Sandbox, pid: Option<u32>, input: &str) -> Out {
    let mut c = s.cmd();
    if let Some(p) = pid {
        c.env("CLAUDE_PID", p.to_string());
    }
    let o = run(c.args(["hook", "pre-tool"]), Some(input));
    o.ok();
    o
}

/// The reason of a deny (None when it passes)
fn denied(o: &Out) -> Option<String> {
    if o.stdout.trim().is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(o.stdout.trim()).expect("JSON");
    let h = &v["hookSpecificOutput"];
    assert_eq!(h["hookEventName"], "PreToolUse", "{}", o.stdout);
    assert_eq!(h["permissionDecision"], "deny", "{}", o.stdout);
    Some(h["permissionDecisionReason"].as_str().unwrap().to_string())
}

fn bash(f: &Farm, pid: u32, cmd: &str, cwd: &Path) -> Option<String> {
    denied(&pre_tool(&f.s, Some(pid), &bash_input(cmd, cwd)))
}

#[test]
fn worker_push_is_denied_with_reason() {
    let f = farm();
    let r = bash(&f, WORKER_PID, "git push origin x", &f.wt).expect("a worker's push is denied");
    assert!(r.starts_with("The worker cannot"), "{r}");
    assert!(r.contains("git push"), "{r}");
    assert!(
        r.contains("ask the lead in the QUESTION of the report"),
        "{r}"
    );
    for cmd in [
        "git push --force origin bnt/x",
        "cd src && git push -f",
        "git -C . push origin HEAD:main",
        "false && git push origin main",
        "echo a; git push",
    ] {
        assert!(bash(&f, WORKER_PID, cmd, &f.wt).is_some(), "{cmd}");
    }
    // the reviewer is stopped too (the reason names the reviewer)
    let r = bash(&f, REVIEWER_PID, "git push", &f.wt).expect("a reviewer's push is denied");
    assert!(r.starts_with("The reviewer cannot"), "{r}");
}

#[test]
fn lead_and_user_claude_pass_everything() {
    let f = farm();
    for cmd in [
        "git push origin x",
        "hc read t1",
        "hc interrupt t1",
        "hc run --no-parent -- claude",
        "gh pr create --title t --body b",
        // heavy checks may run without bnt slot -- too
        "mise run ci",
        "mise run ci 2>&1 | tail",
    ] {
        // the lead
        assert_eq!(bash(&f, LEAD_PID, cmd, &f.main), None, "lead: {cmd}");
        // a claude not in the ledger (the user's claude)
        assert_eq!(bash(&f, OTHER_PID, cmd, &f.main), None, "user: {cmd}");
    }
    // a claude not in the ledger may start a child claude (the lead may not: lead_and_banto_cannot_start_child_agents)
    assert_eq!(bash(&f, OTHER_PID, "claude -p hi", &f.main), None);
    // BANTO_ROLE in the environment decides nothing (the lead's pid passes even with BANTO_ROLE=worker)
    let mut c = f.s.cmd();
    c.env("CLAUDE_PID", LEAD_PID.to_string())
        .env(names::env_var("ROLE"), "worker")
        .env(names::env_var("JOB"), JOB)
        .env(names::env_var("TASK"), "t1")
        .env(names::env_var("BIND"), WORKER_BIND);
    let o = run(
        c.args(["hook", "pre-tool"]),
        Some(&bash_input("git push", &f.wt)),
    );
    o.ok();
    assert_eq!(denied(&o), None);
    // without CLAUDE_PID it passes unless a worker or reviewer of the ledger is an ancestor
    for cmd in ["git push", "mise run ci"] {
        assert_eq!(
            denied(&pre_tool(&f.s, None, &bash_input(cmd, &f.wt))),
            None,
            "{cmd}"
        );
    }
}

#[test]
fn worker_may_rewrite_its_own_worktree() {
    let f = farm();
    let sub = f.wt.join("src");
    for (cmd, cwd) in [
        ("git reset --hard", &f.wt),
        ("git reset --hard HEAD~1", &sub),
        ("git clean -fdx", &f.wt),
        ("git stash push -u -m tag", &f.wt),
        ("git commit -am 'push later'", &f.wt),
        ("git merge origin/main", &f.wt),
        ("cd src && git add -A && git commit -m x", &f.wt),
        ("cd .. ; cd t1 && git rebase --abort", &f.wt),
        ("git status && git diff | head", &f.main),
        ("git log --oneline -3", &f.main),
        ("echo \"git push\"", &f.wt),
        ("grep -rn 'claude' src", &f.wt),
        (
            "cat > a.txt <<'EOF'\ngit push origin main\nclaude -p x\nhc run -- y\nEOF\ngit add a.txt",
            &f.wt,
        ),
        ("cargo test # git push later", &f.wt),
    ] {
        assert_eq!(bash(&f, WORKER_PID, cmd, cwd), None, "{cmd}");
    }
    // -C points at its own worktree
    let cmd = format!("git -C {} reset --hard", f.wt.display());
    assert_eq!(bash(&f, WORKER_PID, &cmd, &f.main), None, "{cmd}");
}

#[test]
fn worker_cannot_write_outside_its_worktree() {
    let f = farm();
    let other = f.s.dir.join(names::JOBS_DIR).join("wt").join("t2");
    std::fs::create_dir_all(&other).unwrap();
    for (cmd, cwd) in [
        (format!("git -C {} commit -m x", f.main.display()), &f.wt),
        (format!("cd {} && git merge bnt/x", f.main.display()), &f.wt),
        (format!("cd {} && git reset --hard", other.display()), &f.wt),
        ("git checkout main".to_string(), &f.main),
        ("cd ../t2 && git commit -m x".to_string(), &f.wt),
        ("git worktree add ../t3".to_string(), &f.wt),
    ] {
        let r = bash(&f, WORKER_PID, &cmd, cwd).unwrap_or_else(|| panic!("deny: {cmd}"));
        assert!(r.starts_with("The worker cannot"), "{r}");
    }
    // reading passes outside too
    let cmd = format!(
        "git -C {} log -1 && git -C {} fetch",
        f.main.display(),
        f.main.display()
    );
    assert_eq!(bash(&f, WORKER_PID, &cmd, &f.wt), None, "{cmd}");
}

#[test]
fn reviewer_is_read_only_even_in_the_worktree() {
    let f = farm();
    for cmd in [
        "git commit -m x",
        "git merge origin/main",
        "git reset --hard",
        "git checkout -- .",
        "git stash",
        "git branch -D bnt/x",
    ] {
        let r = bash(&f, REVIEWER_PID, cmd, &f.wt).unwrap_or_else(|| panic!("deny: {cmd}"));
        assert!(r.starts_with("The reviewer cannot"), "{r}");
    }
    for cmd in [
        "git diff bnt/a...banto/a--t1",
        "git log --oneline",
        "git show HEAD:src/a.rs",
        "git status",
        "git branch -a",
        "cargo test",
    ] {
        assert_eq!(bash(&f, REVIEWER_PID, cmd, &f.wt), None, "{cmd}");
    }
}

#[test]
fn worker_cannot_open_prs_or_start_agents() {
    let f = farm();
    for cmd in [
        "gh pr create --title t --body b",
        "gh pr merge 12 --squash",
        "gh api -X POST repos/o/r/pulls",
        "claude -p 'hi'",
        "/home/user/.local/bin/claude --resume abc",
        "env -u BANTO_ROLE -u CLAUDE_PID claude -p hi",
        "nohup claude -p hi > /dev/null 2>&1 &",
        // a child of the other kind is stopped too, whatever agent runs the worker
        "codex exec hi",
        "/home/user/.local/bin/codex resume --last",
        "npx -y @openai/codex exec hi",
        "bash -c 'git push origin main'",
        "hc run --no-parent -- sh",
        "hc send t1 hello",
        "hc keys t1 enter",
        "hc kill t1",
        "hc rm t1",
    ] {
        let r = bash(&f, WORKER_PID, cmd, &f.wt).unwrap_or_else(|| panic!("deny: {cmd}"));
        assert!(
            r.contains("ask the lead in the QUESTION of the report"),
            "{r}"
        );
    }
    for cmd in [
        "gh pr view 12 --json state",
        "gh pr checks 12",
        "gh api repos/o/r/pulls",
        "hc read t1",
        "hc ls",
    ] {
        assert_eq!(bash(&f, WORKER_PID, cmd, &f.wt), None, "{cmd}");
    }
}

#[test]
fn hc_run_denied_for_worker_and_hc_read_allowed_for_lead() {
    let f = farm();
    assert!(bash(&f, WORKER_PID, "hc run -- echo x", &f.wt).is_some());
    assert_eq!(bash(&f, LEAD_PID, "hc read t1", &f.main), None);
    assert_eq!(bash(&f, LEAD_PID, "hc run -- echo x", &f.main), None);
}

#[test]
fn banto_commands_pass_for_worker_and_reviewer() {
    let f = farm();
    let home = f.s.dir.display().to_string();
    for cmd in [
        "~/.local/share/banto/bin/bnt report".to_string(),
        "~/.local/share/banto/bin/bnt next".to_string(),
        format!("{home}/.local/share/banto/bin/bnt merge t1"),
        "bnt wait --timeout 1800".to_string(),
        "cat r.md | ~/.local/share/banto/bin/bnt post rework t1".to_string(),
    ] {
        assert_eq!(bash(&f, WORKER_PID, &cmd, &f.wt), None, "{cmd}");
        assert_eq!(bash(&f, REVIEWER_PID, &cmd, &f.wt), None, "{cmd}");
    }
}

#[test]
fn mcp_is_denied_for_worker_and_lead_of_plain_request() {
    let f = farm();
    let input = json!({
        "session_id": "x",
        "cwd": f.wt.to_string_lossy(),
        "hook_event_name": "PreToolUse",
        "tool_name": "mcp__claude_ai_Claude_Docs__guide",
        "tool_input": {"items": ["topic.index"]},
        "mcp_server": {"name": "claude.ai Claude Docs", "source": "claudeai"},
    })
    .to_string();
    let r = denied(&pre_tool(&f.s, Some(WORKER_PID), &input)).expect("a worker's mcp is denied");
    assert!(r.contains("mcp__claude_ai_Claude_Docs__guide"), "{r}");
    assert!(
        r.contains("ask the lead in the QUESTION of the report"),
        "{r}"
    );
    assert!(denied(&pre_tool(&f.s, Some(REVIEWER_PID), &input)).is_some());
    // the lead is denied too in a job without --mcp or --artifact
    assert!(denied(&pre_tool(&f.s, Some(LEAD_PID), &input)).is_some());
    assert_eq!(denied(&pre_tool(&f.s, Some(OTHER_PID), &input)), None);
}

/// Only the lead of an --artifact job may use the Claude Docs tools (writes too). The worker and reviewer of the same
/// job, and the lead of a job without --artifact, are denied. Even with --artifact, MCP other than Docs is denied
#[test]
fn docs_pass_only_for_lead_of_artifact_request() {
    let f = farm();
    let input = |tool: &str| {
        json!({
            "session_id": "x",
            "cwd": f.wt.to_string_lossy(),
            "hook_event_name": "PreToolUse",
            "tool_name": tool,
            "tool_input": {},
        })
        .to_string()
    };
    let create = input("mcp__claude_ai_Claude_Docs__create");
    let other = input("mcp__x__y");
    assert!(denied(&pre_tool(&f.s, Some(LEAD_PID), &create)).is_some());
    f.s.allow_artifact(JOB);
    assert_eq!(denied(&pre_tool(&f.s, Some(LEAD_PID), &create)), None);
    assert!(denied(&pre_tool(&f.s, Some(LEAD_PID), &other)).is_some());
    assert!(denied(&pre_tool(&f.s, Some(WORKER_PID), &create)).is_some());
    assert!(denied(&pre_tool(&f.s, Some(REVIEWER_PID), &create)).is_some());
    assert_eq!(denied(&pre_tool(&f.s, Some(OTHER_PID), &other)), None);
}

/// The Artifact tools that Claude Code ships as the MCP server `claude-artifacts` pass for the lead of an --artifact job
/// only, as the Claude Docs tools do
#[test]
fn artifact_mcp_passes_only_for_lead_of_artifact_request() {
    let f = farm();
    let publish = json!({
        "session_id": "x",
        "cwd": f.wt.to_string_lossy(),
        "hook_event_name": "PreToolUse",
        "tool_name": "mcp__claude-artifacts__publish_version",
        "tool_input": {},
    })
    .to_string();
    assert!(denied(&pre_tool(&f.s, Some(LEAD_PID), &publish)).is_some());
    f.s.allow_artifact(JOB);
    assert_eq!(denied(&pre_tool(&f.s, Some(LEAD_PID), &publish)), None);
    assert!(denied(&pre_tool(&f.s, Some(WORKER_PID), &publish)).is_some());
}

#[test]
fn mcp_passes_for_worker_and_reviewer_of_mcp_request() {
    let f = farm();
    let input = json!({
        "session_id": "x",
        "cwd": f.wt.to_string_lossy(),
        "hook_event_name": "PreToolUse",
        "tool_name": "mcp__x__y",
        "tool_input": {},
    })
    .to_string();
    // not given: deny
    assert!(denied(&pre_tool(&f.s, Some(WORKER_PID), &input)).is_some());
    assert!(denied(&pre_tool(&f.s, Some(REVIEWER_PID), &input)).is_some());
    // given (start --mcp): passes
    f.s.allow_mcp(JOB);
    assert_eq!(denied(&pre_tool(&f.s, Some(WORKER_PID), &input)), None);
    assert_eq!(denied(&pre_tool(&f.s, Some(REVIEWER_PID), &input)), None);
    assert_eq!(denied(&pre_tool(&f.s, Some(LEAD_PID), &input)), None);
    // the Bash rules stay
    assert!(bash(&f, WORKER_PID, "git push origin HEAD", &f.wt).is_some());
}

#[test]
fn passes_when_it_cannot_judge() {
    let f = farm();
    // broken input, unknown tool
    assert_eq!(denied(&pre_tool(&f.s, Some(WORKER_PID), "not json")), None);
    let other =
        json!({"tool_name": "NotebookEdit", "tool_input": {"notebook_path": "/x"}}).to_string();
    assert_eq!(denied(&pre_tool(&f.s, Some(WORKER_PID), &other)), None);
    // a root without a ledger (it does not make one)
    let n = Sandbox::new();
    let o = pre_tool(&n, Some(WORKER_PID), &bash_input("git push", &n.dir));
    assert_eq!(o.stdout, "");
    assert!(!n.root().join(names::DB_FILE).exists());
}

/// In a kind scratch job, a worker's Write outside the roots it may write (reports/, its work folder) is denied; in kind
/// repo it passes
#[test]
fn scratch_worker_writes_only_under_the_writable_roots() {
    let f = farm();
    let write = |p: &Path| {
        let input = json!({
            "session_id": "x",
            "cwd": f.wt.to_string_lossy(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Write",
            "tool_input": {"file_path": p.to_string_lossy(), "content": "x"},
        })
        .to_string();
        denied(&pre_tool(&f.s, Some(WORKER_PID), &input)).is_some()
    };
    let outside = f.main.join("a.md");
    let reports = f.s.root().join(names::JOBS_DIR).join(JOB).join("reports");
    // a path that leaves reports/ with `..` is outside too
    let escape = reports.join("..").join("x.md");
    let kind = |k: &str| {
        f.s.db()
            .execute(
                "UPDATE jobs SET kind=?1 WHERE name=?2",
                rusqlite::params![k, JOB],
            )
            .unwrap();
    };
    kind("scratch");
    assert!(write(&outside));
    assert!(write(&escape));
    // codex has no scratchpad, and no root is opened for it
    let uid = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(&f.s.dir).unwrap());
    assert!(write(&PathBuf::from(format!(
        "/private/tmp/codex-{uid}/x.md"
    ))));
    assert!(!write(&reports.join("t1.md")));
    assert!(!write(&f.wt.join("src").join("b.md")));
    kind("repo");
    assert!(!write(&outside));
}

/// In a kind scratch job, a worker's Bash is limited to the read-only allowlist: the same `rm x` is denied in scratch
/// and passes in kind repo (the hook's `BANTO_ROLE` is the value launch sets)
#[test]
fn scratch_worker_bash_is_limited_to_the_allowlist() {
    let f = farm();
    let rm = || {
        let mut c = f.s.cmd();
        c.env("CLAUDE_PID", WORKER_PID.to_string())
            .env(names::env_var("ROLE"), "worker");
        let o = run(
            c.args(["hook", "pre-tool"]),
            Some(&bash_input("rm x", &f.wt)),
        );
        o.ok();
        denied(&o).is_some()
    };
    let kind = |k: &str| {
        f.s.db()
            .execute(
                "UPDATE jobs SET kind=?1 WHERE name=?2",
                rusqlite::params![k, JOB],
            )
            .unwrap();
    };
    kind("scratch");
    assert!(rm());
    kind("repo");
    assert!(!rm());
}

/// The test's parent process (one inner shell, like a child claude, between it and `bnt hook pre-tool`). It waits for
/// one line on stdin, so the test can write its pid to the ledger first
fn spawn_parent(s: &Sandbox, script: &str, args: &[&Path]) -> std::process::Child {
    let mut c = Command::new("/bin/sh");
    c.env_clear()
        .env("HOME", &s.dir)
        .env("PATH", "/usr/bin:/bin")
        .env(names::env_var("ROOT"), s.root())
        // in a child claude's hook, CLAUDE_PID is the child's own pid (not in the ledger)
        .env("CLAUDE_PID", OTHER_PID.to_string())
        .arg("-c")
        .arg(script)
        .arg(env!("CARGO_BIN_EXE_bnt"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    s.track_children(&mut c);
    c.spawn().expect("the parent starts")
}

#[test]
fn child_claude_of_worker_is_found_through_ancestors() {
    let f = farm();
    let input = f.s.dir.join("input.json");
    std::fs::write(&input, bash_input("git push origin x", &f.wt)).unwrap();
    // outer (the worker's pid) <- inner (stands for the child claude) <- bnt hook pre-tool. No BANTO_ROLE
    let script = r#"read _; /bin/sh -c '"$0" hook pre-tool < "$1"; exit $?' "$0" "$1"; exit $?"#;
    let mut child = spawn_parent(&f.s, script, &[&input]);
    set_wt(
        &f.s,
        "t2",
        &f.s.dir.join(names::JOBS_DIR).join("wt").join("t2"),
    );
    bind_with_pid(&f.s, "worker", "t2", "bind-worker-t2", child.id());
    write_stdin(&mut child, "go\n");
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success());
    let out = Out {
        code: 0,
        stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    };
    let r = denied(&out).expect("denied when a worker is an ancestor");
    assert!(r.starts_with("The worker cannot"), "{r}");

    // the same shape passes when the outer one is not in the ledger
    let mut child = spawn_parent(&f.s, script, &[&input]);
    write_stdin(&mut child, "go\n");
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "");
}

/// A known limit: with nohup and `( … & )` the parent ends first, the ancestry is cut (re-parented to launchd or init) and it passes
#[test]
fn nohup_detached_child_breaks_the_ancestry() {
    let f = farm();
    let dir = f.s.dir.join("nohup");
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("input.json");
    std::fs::write(&input, bash_input("git push origin x", &f.wt)).unwrap();
    let go = dir.join("go");
    let out = dir.join("out");
    let script = r#"read _; ( nohup /bin/sh -c 'while [ ! -e "$2" ]; do [ -d "$4" ] || exit 1; sleep 0.05; done; "$0" hook pre-tool < "$1" > "$3.tmp"; mv "$3.tmp" "$3"' "$0" "$1" "$2" "$3" "$4" > /dev/null 2>&1 & ); exit 0"#;
    let mut child = spawn_parent(&f.s, script, &[&input, &go, &out, &dir]);
    bind_with_pid(&f.s, "worker", "t3", "bind-worker-t3", child.id());
    write_stdin(&mut child, "go\n");
    assert!(child.wait().unwrap().success());
    // run the hook after the parent (the worker's pid) has ended
    std::fs::write(&go, "").unwrap();
    assert!(
        f.s.wait_until(Duration::from_secs(20), || out.exists()),
        "the hook ends"
    );
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "");
    // it did not pass silently on a failure (a hook failure is left in incident)
    let incidents: i64 =
        f.s.db()
            .query_row("SELECT count(*) FROM events WHERE ev='incident'", [], |r| {
                r.get(0)
            })
            .unwrap();
    assert_eq!(incidents, 0);
}

/// The branch of worker t1 as tasks.branch stores it (the form older versions made: a stored name is used as it is)
const OWN_BRANCH: &str = "banto/demo-x--t1";

#[test]
fn worker_cannot_move_shared_refs_even_inside_its_worktree() {
    let f = farm();
    let wt = f.wt.display().to_string();
    let main_git = f.main.join(".git").display().to_string();
    for cmd in [
        "git branch -f main abc123".to_string(),
        "git branch --force main HEAD".to_string(),
        "git branch -f banto/demo-x HEAD".to_string(),
        "git branch -f banto/demo-x--t2 HEAD".to_string(),
        "git branch -D banto/demo-x--t2".to_string(),
        "git branch -m bnt/other".to_string(),
        "git branch tmp".to_string(),
        "git update-ref refs/heads/main abc123".to_string(),
        "git update-ref -d refs/heads/banto/demo-x--t2".to_string(),
        "git update-ref -m msg refs/heads/banto/demo-x HEAD".to_string(),
        "git update-ref refs/remotes/origin/main HEAD".to_string(),
        "git update-ref --stdin".to_string(),
        "git tag v1".to_string(),
        "git tag -f v1 HEAD".to_string(),
        "git checkout -B main".to_string(),
        "git switch -C banto/demo-x origin/main".to_string(),
        "git checkout --ignore-other-worktrees main".to_string(),
        "git fetch origin main:main".to_string(),
        "git fetch origin +refs/heads/main:refs/heads/main".to_string(),
        "git rebase --update-refs origin/main".to_string(),
        "git symbolic-ref HEAD refs/heads/main".to_string(),
        // a git alias
        format!("git -C {wt} branch -f main HEAD"),
        format!("git --git-dir={main_git} update-ref refs/heads/main HEAD"),
        "git -c core.quotepath=false branch -f main HEAD".to_string(),
        "git -c alias.x=status x".to_string(),
        "cd src && git update-ref refs/heads/main HEAD".to_string(),
        "sh -c 'git branch -f main HEAD'".to_string(),
    ] {
        let r = bash(&f, WORKER_PID, &cmd, &f.wt).unwrap_or_else(|| panic!("deny: {cmd}"));
        assert!(r.starts_with("The worker cannot"), "{r}");
    }
    // its own task branch and ordinary operations pass
    for cmd in [
        format!("git branch -f {OWN_BRANCH} HEAD~1"),
        format!("git update-ref refs/heads/{OWN_BRANCH} HEAD"),
        "git update-ref HEAD HEAD~1".to_string(),
        format!("git branch -u origin/main {OWN_BRANCH}"),
        "git branch --set-upstream-to=origin/main".to_string(),
        "git commit -m x".to_string(),
        "git commit --amend --no-edit".to_string(),
        "git reset --hard origin/main".to_string(),
        "git rebase origin/main".to_string(),
        "git merge origin/main".to_string(),
        "git fetch origin".to_string(),
        "git fetch https://example.com/o/r.git main".to_string(),
        "git branch -a".to_string(),
        "git tag -l".to_string(),
        "git -c core.quotepath=false status".to_string(),
    ] {
        assert_eq!(bash(&f, WORKER_PID, &cmd, &f.wt), None, "{cmd}");
    }
}

// ---- heavy checks run without the slot wrapper ---------------------------------------------------

fn set_verify(s: &Sandbox, task: &str, verify: &str) {
    s.db()
        .execute(
            "UPDATE tasks SET verify=?3 WHERE job=?1 AND task=?2",
            rusqlite::params![JOB, task, verify],
        )
        .unwrap();
}

/// The config of a small machine (`[limits] heavy_cmds`; the default is empty and stops nothing)
const HEAVY_CFG: &str = "[limits]\nheavy_cmds = [\"mise run ci\", \"mise run test\", \"mise run test-changed\", \"cargo nextest\"]\n";

/// With the default config (heavy_cmds empty), heavy checks run without the wrapper are not stopped
// reach-default: heavy-cmds
#[test]
fn heavy_cmds_default_is_empty_and_does_not_deny() {
    let f = farm();
    for pid in [WORKER_PID, REVIEWER_PID] {
        assert_eq!(bash(&f, pid, "mise run ci", &f.wt), None);
    }
}

#[test]
fn heavy_cmds_unwrapped_are_denied_for_worker_and_reviewer_with_the_wrapped_form() {
    let f = farm();
    f.s.write_config(HEAVY_CFG);
    let mut wrong = Vec::new();
    for (cmd, shown) in [
        ("mise run ci", "mise run ci"),
        ("mise run test", "mise run test"),
        ("mise run ci 2>&1 | tail -20", "mise run ci"),
        ("cargo nextest run -p x", "cargo nextest run -p x"),
        ("cd src && mise run ci", "mise run ci"),
        ("CARGO_BUILD_JOBS=1 mise run ci", "mise run ci"),
        ("true && mise run test", "mise run test"),
        ("false || mise run ci", "mise run ci"),
        ("echo a; mise run ci", "mise run ci"),
        ("echo a | mise run ci", "mise run ci"),
        ("x=$(mise run ci 2>&1)", "mise run ci"),
        ("echo \"$(mise run test)\"", "mise run test"),
        ("timeout 600 mise run ci", "mise run ci"),
        ("bash -c 'mise run ci'", "mise run ci"),
        ("/opt/bin/mise run ci", "/opt/bin/mise run ci"),
    ] {
        for pid in [WORKER_PID, REVIEWER_PID] {
            match bash(&f, pid, cmd, &f.wt) {
                None => wrong.push(format!("should stop: {cmd}")),
                Some(r) => {
                    let want = format!("~/.local/share/banto/bin/bnt slot -- {shown}");
                    if !r.contains(&want) || !r.contains(names::BIN) {
                        wrong.push(format!("wrong fix: {cmd}\n  {r}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let r = bash(&f, WORKER_PID, "mise run ci", &f.wt).unwrap();
    assert!(r.starts_with("The worker cannot"), "{r}");
    assert!(r.contains("exit 16"), "{r}");
    let r = bash(&f, REVIEWER_PID, "mise run ci", &f.wt).unwrap();
    assert!(r.starts_with("The reviewer cannot"), "{r}");
}

#[test]
fn wrapped_or_quoted_heavy_cmds_pass() {
    let f = farm();
    f.s.write_config(HEAVY_CFG);
    let home = f.s.dir.display().to_string();
    let mut wrong = Vec::new();
    for cmd in [
        "bnt slot -- mise run ci".to_string(),
        "~/.local/share/banto/bin/bnt slot -- mise run ci".to_string(),
        "~/.local/share/banto/bin/bnt slot -- 'mise run ci'".to_string(),
        "~/.local/share/banto/bin/bnt slot -- mise run ci 2>&1 | tail -20".to_string(),
        format!("{home}/.local/share/banto/bin/bnt slot -- cargo nextest run -p x"),
        "cd src && bnt slot -- 'mise run test'".to_string(),
        "grep 'mise run ci' file".to_string(),
        "echo \"mise run test\"".to_string(),
        "echo '$(mise run ci)'".to_string(),
        "cargo test --test cli".to_string(),
        "mise run lint".to_string(),
        "mise run fmt".to_string(),
        "mise run ci-fast".to_string(),
        "cargo build".to_string(),
    ] {
        for pid in [WORKER_PID, REVIEWER_PID] {
            if let Some(r) = bash(&f, pid, &cmd, &f.wt) {
                wrong.push(format!("should pass: {cmd}\n  {r}"));
            }
        }
    }
    // words inside an argument (only the worker: the reviewer is stopped at commit itself)
    let cmd = "git commit -m 'ran mise run ci'";
    assert_eq!(bash(&f, WORKER_PID, cmd, &f.wt), None, "{cmd}");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn task_verify_unwrapped_is_denied_and_only_as_a_whole() {
    let f = farm();
    set_verify(&f.s, "t1", "make check");
    let r = bash(&f, WORKER_PID, "make check 2>&1 | tail", &f.wt).expect("VERIFY is stopped");
    assert!(
        r.contains("~/.local/share/banto/bin/bnt slot -- make check"),
        "{r}"
    );
    assert!(bash(&f, REVIEWER_PID, "cd src && make check", &f.wt).is_some());
    // a different word order from VERIFY, and the wrapped form, pass
    for cmd in [
        "make check-quick",
        "make",
        "bnt slot -- make check",
        "grep 'make check' x",
    ] {
        assert_eq!(bash(&f, WORKER_PID, cmd, &f.wt), None, "{cmd}");
    }
    // a chained VERIFY is matched per simple command (cd is not made a pattern)
    set_verify(&f.s, "t1", "cd sub && cargo test --test cli");
    assert!(bash(&f, WORKER_PID, "cargo test --test cli", &f.wt).is_some());
    assert_eq!(bash(&f, WORKER_PID, "cd sub", &f.wt), None);
    assert_eq!(
        bash(&f, WORKER_PID, "cargo test --test ledger", &f.wt),
        None
    );
}

#[test]
fn heavy_cmds_follow_env_then_config() {
    let f = farm();
    let run_with = |k: &str, v: &str, cmd: &str| {
        let mut c = f.s.cmd();
        c.env("CLAUDE_PID", WORKER_PID.to_string()).env(k, v);
        let o = run(c.args(["hook", "pre-tool"]), Some(&bash_input(cmd, &f.wt)));
        o.ok();
        denied(&o)
    };
    let var = names::env_var(names::HEAVY_CMDS);
    assert!(run_with(&var, "make all, just ci", "just ci").is_some());
    assert_eq!(run_with(&var, "make all, just ci", "mise run ci"), None);
    let cfg = f.s.dir.join("cfg.toml");
    std::fs::write(&cfg, "[limits]\nheavy_cmds = [\"make all\"]\n").unwrap();
    let cv = names::env_var("CONFIG");
    let cfg = cfg.to_string_lossy();
    assert!(run_with(&cv, &cfg, "make all -j2").is_some());
    assert_eq!(run_with(&cv, &cfg, "mise run ci"), None);
    // an empty list stops nothing
    let empty = f.s.dir.join("empty.toml");
    std::fs::write(&empty, "[limits]\nheavy_cmds = []\n").unwrap();
    assert_eq!(run_with(&cv, &empty.to_string_lossy(), "mise run ci"), None);
}

// ---- git checkout that writes files back ---------------------------------------------------------

#[test]
fn checkout_of_files_is_denied_with_the_show_form() {
    let f = farm();
    std::fs::write(f.wt.join("src").join("a.rs"), "x").unwrap();
    let sub = f.wt.join("src");
    let mut wrong = Vec::new();
    for (cmd, cwd, want) in [
        (
            "git checkout -- src/a.rs",
            &f.wt,
            "git show HEAD:./src/a.rs > src/a.rs",
        ),
        (
            "git checkout HEAD~1 -- src/a.rs",
            &f.wt,
            "git show HEAD~1:./src/a.rs > src/a.rs",
        ),
        (
            "git checkout --theirs src/a.rs",
            &f.wt,
            "git show :3:./src/a.rs > src/a.rs",
        ),
        (
            "git checkout --ours -- src/a.rs",
            &f.wt,
            "git show :2:./src/a.rs > src/a.rs",
        ),
        (
            "git checkout src/a.rs",
            &f.wt,
            "git show HEAD:./src/a.rs > src/a.rs",
        ),
        (
            "git checkout HEAD~1 src/a.rs",
            &f.wt,
            "git show HEAD~1:./src/a.rs > src/a.rs",
        ),
        ("git checkout a.rs", &sub, "git show HEAD:./a.rs > a.rs"),
        (
            "git checkout -- .",
            &f.wt,
            "git show HEAD:./<path> > <path>",
        ),
        (
            "git status && git checkout -- src/a.rs",
            &f.wt,
            "git show HEAD:./src/a.rs",
        ),
        (
            "git diff | git checkout src/a.rs",
            &f.wt,
            "git show HEAD:./src/a.rs",
        ),
        ("cd src && git checkout a.rs", &f.wt, "git show HEAD:./a.rs"),
        (
            "sh -c 'git checkout --theirs src/a.rs'",
            &f.wt,
            "git show :3:./src/a.rs",
        ),
    ] {
        for (pid, who) in [
            (WORKER_PID, "The worker cannot"),
            (REVIEWER_PID, "The reviewer cannot"),
        ] {
            match bash(&f, pid, cmd, cwd) {
                None => wrong.push(format!("should stop: {who} {cmd}")),
                Some(r) => {
                    if !r.starts_with(who) || !r.contains(want) || r.contains("QUESTION") {
                        wrong.push(format!("wrong reason: {cmd} ({want})\n  {r}"));
                    }
                }
            }
        }
    }
    // switching and creating branches stay as before (the worker passes; ones that make shared refs stop for the refs reason)
    for cmd in [
        "git checkout main".to_string(),
        "git checkout origin/main".to_string(),
        "git checkout --detach HEAD~1".to_string(),
        format!("git checkout -b {OWN_BRANCH}"),
        format!("git checkout -B {OWN_BRANCH} origin/main"),
        "git status && git checkout main".to_string(),
        "git checkout nofile".to_string(),
    ] {
        if let Some(r) = bash(&f, WORKER_PID, &cmd, &f.wt) {
            wrong.push(format!("should pass: {cmd}\n  {r}"));
        }
        // the reviewer is stopped for the read-only reason as before
        match bash(&f, REVIEWER_PID, &cmd, &f.wt) {
            Some(r) if !r.contains("git show") => {}
            r => wrong.push(format!("reviewer as before: {cmd}\n  {r:?}")),
        }
    }
    for cmd in ["git checkout -b tmp", "git checkout -B main"] {
        match bash(&f, WORKER_PID, cmd, &f.wt) {
            Some(r) if r.contains("shared refs") && !r.contains("git show") => {}
            r => wrong.push(format!("stop for the refs reason: {cmd}\n  {r:?}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // the lead's and the user's claude pass as before
    for pid in [LEAD_PID, OTHER_PID] {
        assert_eq!(bash(&f, pid, "git checkout -- src/a.rs", &f.wt), None);
    }
}

// ---- the lead's bnt wait & -------------------------------------------------------------------------

#[test]
fn lead_banto_wait_in_background_is_denied_with_run_in_background() {
    let f = farm();
    let home = f.s.dir.display().to_string();
    let mut wrong = Vec::new();
    for (cmd, shown) in [
        (
            "~/.local/share/banto/bin/bnt wait --timeout 1800 &".to_string(),
            "~/.local/share/banto/bin/bnt wait --timeout 1800".to_string(),
        ),
        ("bnt wait &".to_string(), "bnt wait".to_string()),
        (
            "bnt land --timeout 1800 &".to_string(),
            "bnt land --timeout 1800".to_string(),
        ),
        (
            format!("{home}/.local/share/banto/bin/bnt wait --verify t1 &"),
            format!("{home}/.local/share/banto/bin/bnt wait --verify t1"),
        ),
        (
            "echo a; bnt wait --timeout 60 > /dev/null 2>&1 & echo b".to_string(),
            "bnt wait --timeout 60".to_string(),
        ),
        ("nohup bnt wait &".to_string(), "bnt wait".to_string()),
        ("(bnt wait &)".to_string(), "bnt wait".to_string()),
    ] {
        match bash(&f, LEAD_PID, &cmd, &f.main) {
            None => wrong.push(format!("should stop: {cmd}")),
            Some(r) => {
                if !r.starts_with("The lead cannot")
                    || !r.contains("run_in_background")
                    || !r.contains(&format!("`{shown}`"))
                {
                    wrong.push(format!("wrong reason: {cmd} ({shown})\n  {r}"));
                }
            }
        }
    }
    for cmd in [
        "bnt wait",
        "~/.local/share/banto/bin/bnt wait --timeout 1800",
        "bnt wait && echo x",
        "bnt wait --timeout 60 2>&1 | tail",
        "bnt land --timeout 1800",
        "bnt wait &> /dev/null",
        "sleep 10 &",
        "bnt status &",
        "echo bnt wait &",
        "git push origin x &",
    ] {
        if let Some(r) = bash(&f, LEAD_PID, cmd, &f.main) {
            wrong.push(format!("should pass (lead): {cmd}\n  {r}"));
        }
    }
    // bnt wait & of a worker, a reviewer, the user's claude or a claude without a pid is not checked here
    for pid in [Some(WORKER_PID), Some(REVIEWER_PID), Some(OTHER_PID), None] {
        let o = pre_tool(&f.s, pid, &bash_input("bnt wait &", &f.wt));
        if let Some(r) = denied(&o) {
            wrong.push(format!("should pass ({pid:?}): bnt wait &\n  {r}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// ---- the lead's file writes by a shell redirection ----------------------------------------------------

#[test]
fn lead_file_write_by_redirection_is_denied_with_the_write_tool() {
    let f = farm();
    let cmd = "cat <<'EOF' > notes.md\nhello\nEOF";
    let (d, r) =
        decision(&pre_tool(&f.s, Some(LEAD_PID), &bash_input(cmd, &f.main))).expect("lead: deny");
    assert_eq!(d, "deny");
    assert!(r.contains("Write tool"), "{r}");
    // the same command of a worker in its worktree is not stopped by this check
    assert_eq!(bash(&f, WORKER_PID, cmd, &f.wt), None);
}

#[test]
fn pkill_killall_yes_as_commands_are_denied_for_worker_and_reviewer_with_the_alternative() {
    let f = farm();
    let mut wrong = Vec::new();
    for (cmd, shown) in [
        ("pkill -f bnt", "pkill"),
        ("killall cargo", "killall"),
        ("yes | head -3", "yes"),
        ("yes", "yes"),
        ("/usr/bin/pkill x", "pkill"),
        ("ls && pkill -f x", "pkill"),
        ("false || killall x", "killall"),
        ("echo a; yes > /dev/null", "yes"),
        ("ps -ax | xargs pkill", "pkill"),
        ("echo a | yes", "yes"),
        ("x=$(pkill -f x)", "pkill"),
        ("echo \"$(yes | head -1)\"", "yes"),
        ("(cd src && killall x)", "killall"),
        ("cat <(yes)", "yes"),
        ("bash -c 'pkill -f x'", "pkill"),
        ("eval killall x", "killall"),
        ("sudo pkill x", "pkill"),
        ("timeout 5 yes", "yes"),
        ("nohup yes &", "yes"),
        ("FOO=1 pkill x", "pkill"),
        ("if true; then killall x; fi", "killall"),
    ] {
        for pid in [WORKER_PID, REVIEWER_PID] {
            match bash(&f, pid, cmd, &f.wt) {
                None => wrong.push(format!("should stop: {cmd}")),
                Some(r) => {
                    if !r.contains(shown)
                        || !r.contains("kill -TERM -- -")
                        || !r.contains("replace waits")
                    {
                        wrong.push(format!("wrong text: {cmd}\n  {r}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let r = bash(&f, WORKER_PID, "pkill x", &f.wt).unwrap();
    assert!(r.starts_with("The worker cannot"), "{r}");
    let r = bash(&f, REVIEWER_PID, "pkill x", &f.wt).unwrap();
    assert!(r.starts_with("The reviewer cannot"), "{r}");
}

#[test]
fn pkill_killall_yes_as_arguments_or_strings_pass() {
    let f = farm();
    let mut wrong = Vec::new();
    for cmd in [
        "echo yes",
        "grep pkill file",
        "grep -rn killall src",
        "apt-get --yes x",
        "printf 'yes\\n'",
        "echo 'pkill -f x'",
        "echo \"$(echo yes)\"",
        "echo '$(pkill x)'",
        "kill -TERM -- -123",
        "ps -ax -o pid,pgid,command | awk -v g=1 '$2==g'",
        "yesno",
        "cat yes.txt",
        "ls ./yes",
    ] {
        for pid in [WORKER_PID, REVIEWER_PID] {
            if let Some(r) = bash(&f, pid, cmd, &f.wt) {
                wrong.push(format!("should pass: {cmd}\n  {r}"));
            }
        }
    }
    // words inside an argument (only the worker: the reviewer is stopped at commit itself)
    for cmd in [
        "git commit -m \"yes\"",
        "git commit -m 'stopped using pkill'",
    ] {
        if let Some(r) = bash(&f, WORKER_PID, cmd, &f.wt) {
            wrong.push(format!("should pass: {cmd}\n  {r}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn lead_and_user_claude_may_run_pkill_killall_yes() {
    let f = farm();
    for cmd in ["pkill -f x", "killall x", "yes | head -1"] {
        assert_eq!(bash(&f, LEAD_PID, cmd, &f.main), None, "{cmd}");
        assert_eq!(bash(&f, OTHER_PID, cmd, &f.main), None, "{cmd}");
        assert_eq!(
            denied(&pre_tool(&f.s, None, &bash_input(cmd, &f.main))),
            None,
            "{cmd}"
        );
    }
}

// ---- merges and publishing to main that do not go through bnt -----------------------------------

const BANTO_PID: u32 = 9_000_004;

/// permissionDecision and the reason (None when it passes)
fn decision(o: &Out) -> Option<(String, String)> {
    if o.stdout.trim().is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(o.stdout.trim()).expect("JSON");
    let h = &v["hookSpecificOutput"];
    Some((
        h["permissionDecision"].as_str().unwrap().to_string(),
        h["permissionDecisionReason"].as_str().unwrap().to_string(),
    ))
}

#[test]
fn lead_is_denied_and_banto_is_asked_for_merge_and_push_to_main() {
    let f = farm();
    let mut c = f.s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), BANTO_PID.to_string());
    run(c.args(["banto", "register"]), None).ok();
    let at = |pid: u32, cmd: &str| decision(&pre_tool(&f.s, Some(pid), &bash_input(cmd, &f.main)));
    let deny = Some("deny".to_string());
    assert_eq!(at(LEAD_PID, "gh pr merge 5").map(|d| d.0), deny);
    assert_eq!(at(LEAD_PID, "git push origin main").map(|d| d.0), deny);
    assert_eq!(at(LEAD_PID, "git push origin banto/x--y"), None);
    assert_eq!(
        at(BANTO_PID, "gh pr merge 5").map(|d| d.0),
        Some("ask".to_string())
    );
    // the worker's deny does not change
    assert_eq!(
        at(WORKER_PID, "git push origin banto/x--y").map(|d| d.0),
        deny
    );
}

/// A lead or the banto starting a child agent from Bash is denied (the child would run outside the job and its
/// approvals); their other commands pass.
#[test]
fn lead_and_banto_cannot_start_child_agents() {
    let f = farm();
    let mut c = f.s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), BANTO_PID.to_string());
    run(c.args(["banto", "register"]), None).ok();
    let at = |pid: u32, cmd: &str| decision(&pre_tool(&f.s, Some(pid), &bash_input(cmd, &f.main)));
    for pid in [LEAD_PID, BANTO_PID] {
        for cmd in [
            "claude -p hi",
            "claude --bare -p hi",
            "/home/user/.local/bin/claude --resume abc",
            "nohup claude -p hi > /dev/null 2>&1 &",
            "bash -c 'claude -p hi'",
            "npx -y @anthropic-ai/claude-code -p hi",
        ] {
            assert_eq!(
                at(pid, cmd).map(|d| d.0),
                Some("deny".to_string()),
                "{pid}: {cmd}"
            );
        }
        for cmd in ["ls reports", "git status", "hc read t1"] {
            assert_eq!(at(pid, cmd), None, "{pid}: {cmd}");
        }
    }
}

/// While auto-merge is on (jobs.pr_head is set), the lead's plain git push that may send the integration branch is
/// denied: GitHub would merge the pushed head, which the merge approval did not see. Without auto-merge it passes, and a
/// push of another branch or of tags passes either way. bnt sync and bnt pr create are not stopped
#[test]
fn lead_plain_push_of_the_integration_branch_is_denied_while_auto_merge_is_on() {
    let f = farm();
    let int = "banto/demo-x";
    let set = |sql: &str| {
        f.s.db().execute(sql, rusqlite::params![JOB, int]).unwrap();
    };
    set("UPDATE jobs SET branch=?2 WHERE name=?1");
    let at = |cmd: &str| {
        decision(&pre_tool(&f.s, Some(LEAD_PID), &bash_input(cmd, &f.main))).map(|d| d.0)
    };
    let sends = [
        format!("git push origin {int}"),
        format!("git push -u origin HEAD:{int}"),
        format!("git -C wt push origin refs/heads/{int}"),
        format!("git push origin banto/demo-x--t1:{int}"),
        "git push".to_string(),
        "git push origin".to_string(),
        "git push origin HEAD".to_string(),
    ];
    let others = [
        "git push origin banto/demo-x--t1",
        "git push origin v1.0",
        "bnt sync",
        "bnt pr create --title t --file b.md",
    ];
    for cmd in sends.iter().map(String::as_str).chain(others) {
        assert_eq!(at(cmd), None, "auto-merge off: {cmd}");
    }
    set(
        "UPDATE jobs SET pr_head='1111111111111111111111111111111111111111' WHERE name=?1 AND ?2 <> ''",
    );
    for cmd in &sends {
        assert_eq!(at(cmd), Some("deny".to_string()), "auto-merge on: {cmd}");
    }
    for cmd in others {
        assert_eq!(at(cmd), None, "auto-merge on: {cmd}");
    }
    // the worker's deny of a push does not change
    assert_eq!(
        decision(&pre_tool(
            &f.s,
            Some(WORKER_PID),
            &bash_input("git push origin banto/demo-x--t1", &f.wt)
        ))
        .map(|d| d.0),
        Some("deny".to_string())
    );
}

/// Every way of writing a `gh api` write is a write: fields only (-f), --input, --method=VERB and -XVERB. The worker is
/// denied any write; the lead only a write that merges or moves a guarded branch. An explicit GET with a field is a read
/// for the lead and still a write for the worker
#[test]
fn gh_api_write_forms_are_writes_for_worker_and_lead() {
    let f = farm();
    let at = |pid: u32, cmd: &str| decision(&pre_tool(&f.s, Some(pid), &bash_input(cmd, &f.main)));
    let deny = Some("deny".to_string());
    for cmd in [
        "gh api -f title=t repos/o/r/issues",
        "gh api --input body.json repos/o/r/issues",
        "gh api --method=PATCH repos/o/r",
        "gh api -XDELETE repos/o/r/issues/1/labels",
        "gh api -X GET -f q=x search/issues",
    ] {
        assert_eq!(at(WORKER_PID, cmd).map(|d| d.0), deny, "{cmd}");
    }
    assert_eq!(at(WORKER_PID, "gh api -X GET repos/o/r/pulls"), None);
    for cmd in [
        "gh api -f merge_method=squash repos/o/r/pulls/5/merge",
        "gh api --input body.json repos/o/r/pulls/5/merge",
        "gh api --method=PUT repos/o/r/pulls/5/merge",
        "gh api -XDELETE repos/o/r/git/refs/heads/main",
    ] {
        assert_eq!(at(LEAD_PID, cmd).map(|d| d.0), deny, "{cmd}");
    }
    for cmd in [
        "gh api repos/o/r/pulls/5/merge",
        "gh api -X GET -f q=x repos/o/r/pulls/5/merge",
        "gh api -f title=t repos/o/r/issues",
    ] {
        assert_eq!(at(LEAD_PID, cmd), None, "{cmd}");
    }
}

/// The banto's tools are an allowlist (a tool outside the set, and Edit or Write outside the roots it may write, are
/// denied). The lead stays as it is
#[test]
fn banto_tools_are_an_allowlist() {
    let f = farm();
    let mut c = f.s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), BANTO_PID.to_string());
    run(c.args(["banto", "register"]), None).ok();
    let tool = |pid: u32, name: &str, input: Value| {
        let input = json!({
            "session_id": "x",
            "cwd": f.main.to_string_lossy(),
            "hook_event_name": "PreToolUse",
            "tool_name": name,
            "tool_input": input,
        })
        .to_string();
        denied(&pre_tool(&f.s, Some(pid), &input)).is_some()
    };
    let path = |p: &Path| json!({"file_path": p.to_string_lossy()});
    let root = f.s.root();
    let job = root.join(names::JOBS_DIR).join(JOB);
    let scratch = PathBuf::from(format!("/private/tmp/claude-{}", unsafe { libc::getuid() }))
        .join("-x")
        .join("sid")
        .join("scratchpad")
        .join("handoff.md");
    let memory = f.s.dir.join(".claude/projects/-x/memory/m.md");
    // (role pid, tool, input, denied)
    let table: Vec<(u32, &str, Value, bool)> = vec![
        (BANTO_PID, "Workflow", json!({}), true),
        (BANTO_PID, "Skill", json!({}), true),
        (BANTO_PID, "Artifact", json!({}), true),
        (BANTO_PID, "mcp__x__y", json!({}), true),
        (BANTO_PID, "mcp__aws-mcp__aws___run_script", json!({}), true),
        (
            BANTO_PID,
            "mcp__claude_ai_Claude_Docs__create",
            json!({}),
            true,
        ),
        (
            BANTO_PID,
            "mcp__claude-artifacts__publish_version",
            json!({}),
            true,
        ),
        (
            BANTO_PID,
            "Write",
            path(&f.s.dir.join(".claude/settings.json")),
            true,
        ),
        (
            BANTO_PID,
            "Write",
            path(&job.join("reports").join("final.md")),
            true,
        ),
        // one that leaves briefs with `..` is outside too
        (
            BANTO_PID,
            "Write",
            path(&job.join("briefs/../reports/final.md")),
            true,
        ),
        (BANTO_PID, "Bash", json!({"command": "bnt status"}), false),
        (BANTO_PID, "Bash", json!({"command": "gh pr view 5"}), false),
        (
            BANTO_PID,
            "Read",
            path(&f.s.dir.join(".claude/settings.json")),
            false,
        ),
        (BANTO_PID, "AskUserQuestion", json!({}), false),
        (BANTO_PID, "Grep", json!({"pattern": "x"}), false),
        (
            BANTO_PID,
            "Write",
            path(&job.join("briefs").join("t1.md")),
            false,
        ),
        (BANTO_PID, "Edit", path(&memory), false),
        (BANTO_PID, "Write", path(&scratch), false),
        (
            BANTO_PID,
            "mcp__claude_ai_Claude_Docs__read",
            json!({}),
            false,
        ),
        (
            BANTO_PID,
            "mcp__claude-artifacts__read_artifact",
            json!({}),
            false,
        ),
        (
            BANTO_PID,
            "mcp__aws-mcp__aws___search_documentation",
            json!({}),
            false,
        ),
        (LEAD_PID, "Skill", json!({}), false),
        (
            LEAD_PID,
            "Write",
            path(&job.join("reports").join("final.md")),
            false,
        ),
    ];
    for (pid, name, input, deny) in table {
        assert_eq!(tool(pid, name, input.clone()), deny, "{pid} {name} {input}");
    }
}

// ---- approval gates ([[guard]]) -------------------------------------------------------------------

const RUN_SCRIPT: &str = "mcp__aws-mcp__aws___run_script";

/// The items taken off the always-ask list, so that the built-in table is silent and only the rules of the config stop
const TABLE_SILENT: &str = "[ask]\nremove = [\"billing\", \"data-delete\"]\n";

/// Two rules (Bash ce is billing, s3 rm is data-delete) and one mcp__ rule, with [`TABLE_SILENT`]
const GUARDS: &str = r#"
[ask]
remove = ["billing", "data-delete"]

[[guard]]
category = "billing"
tools = ["Bash"]
match = ["*aws * ce *"]
why = "Cost Explorer is charged"

[[guard]]
category = "data-delete"
tools = ["Bash"]
match = ["*aws s3 rm *"]

[[guard]]
category = "billing"
tools = ["mcp__aws-mcp__*"]
match = ["*service_name=*ce*"]
"#;

/// Runs `bnt hook pre-tool` (permissionDecision and the reason)
fn guarded(f: &Farm, pid: u32, input: &str) -> Option<String> {
    decision(&pre_tool(&f.s, Some(pid), input)).map(|d| d.0)
}

#[test]
fn guard_rules_need_the_category_approval_and_banto_is_asked() {
    let f = farm();
    let mut c = f.s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), BANTO_PID.to_string());
    run(c.args(["banto", "register"]), None).ok();
    f.s.allow_mcp(JOB);
    let deny = Some("deny".to_string());
    let ce = bash_input(
        "aws ce get-cost-and-usage --time-period Start=2026-11-01,End=2026-11-19 --granularity DAILY --metrics UnblendedCost",
        &f.wt,
    );
    let rm = bash_input("aws s3 rm s3://b/k", &f.wt);
    let ls = bash_input("aws s3 ls", &f.wt);
    let mcp = json!({
        "session_id": "x",
        "cwd": f.wt.to_string_lossy(),
        "hook_event_name": "PreToolUse",
        "tool_name": RUN_SCRIPT,
        "tool_input": {"code": "call_boto3(service_name=\"ce\", operation_name=\"GetCostForecast\")"},
    })
    .to_string();
    // without rules everything passes (also a worker's mcp__ in an --mcp job)
    f.s.write_config(TABLE_SILENT);
    for i in [&ce, &rm, &ls, &mcp] {
        assert_eq!(guarded(&f, WORKER_PID, i), None);
    }
    f.s.write_config(GUARDS);
    assert_eq!(guarded(&f, WORKER_PID, &ce), deny);
    assert_eq!(guarded(&f, WORKER_PID, &rm), deny);
    assert_eq!(guarded(&f, WORKER_PID, &ls), None);
    assert_eq!(guarded(&f, WORKER_PID, &mcp), deny);
    assert_eq!(guarded(&f, BANTO_PID, &ce), Some("ask".to_string()));
    // with an answer --approve billing in the job, the billing rule passes but the data-delete rule still stops
    f.s.db()
        .execute(
            "INSERT INTO messages(job, kind, sender, recipient, body, approve, created_at) VALUES (?1, 'answer', 'banto', 'lead', 'you may call it', 'billing', 0)",
            rusqlite::params![JOB],
        )
        .unwrap();
    let allow = Some("allow".to_string());
    assert_eq!(guarded(&f, WORKER_PID, &ce), allow);
    assert_eq!(guarded(&f, WORKER_PID, &mcp), allow);
    assert_eq!(guarded(&f, WORKER_PID, &rm), deny);
}

/// One approval lets the same kind of operation through any number of times until it is withdrawn, and one answer
/// with several kinds approves each of them
#[test]
fn guard_approval_passes_again_until_it_is_withdrawn() {
    let f = farm();
    f.s.allow_mcp(JOB);
    f.s.write_config(GUARDS);
    let deny = Some("deny".to_string());
    let ce = bash_input(
        "aws ce get-cost-and-usage --time-period Start=2026-11-01,End=2026-11-19 --granularity DAILY --metrics UnblendedCost",
        &f.wt,
    );
    let rm = bash_input("aws s3 rm s3://b/k", &f.wt);
    let db = f.s.db();
    db.execute(
        "INSERT INTO messages(job, kind, sender, recipient, body, approve, created_at) VALUES (?1, 'answer', 'banto', 'lead', 'you may', 'billing,data-delete', 0)",
        rusqlite::params![JOB],
    )
    .unwrap();
    let id = db.last_insert_rowid();
    let allow = Some("allow".to_string());
    for _ in 0..2 {
        assert_eq!(guarded(&f, WORKER_PID, &ce), allow);
        assert_eq!(guarded(&f, WORKER_PID, &rm), allow);
    }
    db.execute(
        "UPDATE messages SET superseded=1, read_at=1, done_at=1 WHERE id=?1",
        [id],
    )
    .unwrap();
    assert_eq!(guarded(&f, WORKER_PID, &ce), deny);
    assert_eq!(guarded(&f, WORKER_PID, &rm), deny);
}

/// Inserts an answer with `--approve <kinds>` into the job
fn approve(f: &Farm, kinds: &str) {
    f.s.db()
        .execute(
            "INSERT INTO messages(job, kind, sender, recipient, body, approve, created_at) VALUES (?1, 'answer', 'banto', 'lead', 'you may', ?2, 0)",
            rusqlite::params![JOB, kinds],
        )
        .unwrap();
}

/// An approved guard hit is allowed outright (Claude Code asks nobody); a call that matches no rule gets no answer
#[test]
fn approved_guard_hit_is_allowed_and_unmatched_call_is_not() {
    let f = farm();
    f.s.write_config(GUARDS);
    let rm = bash_input("aws s3 rm s3://b/k", &f.main);
    let ls = bash_input("aws s3 ls", &f.main);
    assert_eq!(guarded(&f, LEAD_PID, &rm), Some("deny".to_string()));
    approve(&f, "data-delete");
    assert_eq!(guarded(&f, LEAD_PID, &rm), Some("allow".to_string()));
    assert_eq!(guarded(&f, LEAD_PID, &ls), None);
}

/// The Artifact delete tools are data-delete without a [[guard]] of the user: the lead of an --artifact job is denied
/// until an answer with --approve data-delete, then allowed
#[test]
fn artifact_delete_needs_data_delete_approval() {
    let f = farm();
    f.s.allow_artifact(JOB);
    let del = json!({
        "session_id": "x",
        "cwd": f.main.to_string_lossy(),
        "hook_event_name": "PreToolUse",
        "tool_name": "mcp__claude-artifacts__delete_artifact",
        "tool_input": {"slug": "test-page", "artifact_title": "Test page"},
    })
    .to_string();
    assert_eq!(guarded(&f, LEAD_PID, &del), Some("deny".to_string()));
    approve(&f, "billing");
    assert_eq!(guarded(&f, LEAD_PID, &del), Some("deny".to_string()));
    approve(&f, "data-delete");
    assert_eq!(guarded(&f, LEAD_PID, &del), Some("allow".to_string()));
}

/// With data-delete removed in the config the Artifact delete tools pass, but not in a job whose user is asked about
/// everything
#[test]
fn go_off_brings_back_the_gate_of_a_removed_item() {
    let f = farm();
    f.s.allow_artifact(JOB);
    f.s.write_config("schema = 1\n[ask]\nremove = [\"data-delete\"]\n");
    let del = json!({
        "session_id": "x",
        "cwd": f.main.to_string_lossy(),
        "hook_event_name": "PreToolUse",
        "tool_name": "mcp__claude-artifacts__delete_artifact",
        "tool_input": {"slug": "test-page", "artifact_title": "Test page"},
    })
    .to_string();
    assert_eq!(guarded(&f, LEAD_PID, &del), None);
    run(
        f.s.lead_with(JOB, BIND, "session-lead")
            .args(["go", "off", "--job", JOB]),
        None,
    )
    .ok();
    assert_eq!(guarded(&f, LEAD_PID, &del), Some("deny".to_string()));
}

/// An approval does not open what the other checks stop: a worker of a job without --mcp is still denied an MCP tool
/// that matches an approved rule
#[test]
fn approved_guard_hit_still_denied_by_worker_mcp_check() {
    let f = farm();
    f.s.write_config(GUARDS);
    approve(&f, "billing");
    let mcp = json!({
        "session_id": "x",
        "cwd": f.wt.to_string_lossy(),
        "hook_event_name": "PreToolUse",
        "tool_name": RUN_SCRIPT,
        "tool_input": {"code": "call_boto3(service_name=\"ce\", operation_name=\"GetCostForecast\")"},
    })
    .to_string();
    assert_eq!(guarded(&f, WORKER_PID, &mcp), Some("deny".to_string()));
    assert_eq!(guarded(&f, LEAD_PID, &mcp), Some("deny".to_string()));
}

// ---- a CLI in place of an unavailable MCP ([[mcp_fallback]]) -------------------------------------

/// In an --mcp job where the check recorded aws-mcp as unavailable, a worker's `aws s3 ls` passes and leaves one mark
/// and one info to the banto (a second match posts no info)
#[test]
fn cli_fallback_for_unusable_mcp_leaves_a_mark_and_one_info() {
    let f = farm();
    f.s.allow_mcp(JOB);
    f.s.write_config("[[mcp_fallback]]\nserver = \"aws-mcp\"\nmatch = [\"aws *\"]\n");
    f.s.db()
        .execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (0, ?1, 'lead', ?2, ?3)",
            rusqlite::params![
                JOB,
                names::MCP_CHECK_EVENT,
                r#"{"ok":false,"servers":{"aws-mcp":{"state":"failed","errorCode":"TOOLS_LIST_FAILED"}},"question":null}"#
            ],
        )
        .unwrap();
    let input = bash_input("aws s3 ls", &f.wt);
    assert_eq!(denied(&pre_tool(&f.s, Some(WORKER_PID), &input)), None);
    assert_eq!(denied(&pre_tool(&f.s, Some(WORKER_PID), &input)), None);
    let marks: Vec<String> = {
        let db = f.s.db();
        let mut st = db
            .prepare("SELECT data FROM events WHERE job=?1 AND ev=?2 ORDER BY seq")
            .unwrap();
        st.query_map(rusqlite::params![JOB, names::MCP_CLI_EVENT], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(marks.len(), 2, "{marks:?}");
    let v: Value = serde_json::from_str(&marks[0]).unwrap();
    assert_eq!(v["server"], "aws-mcp");
    assert_eq!(v["role"], "worker");
    assert_eq!(v["input"], "aws s3 ls");
    let infos: Vec<String> = {
        let db = f.s.db();
        let mut st = db
            .prepare("SELECT body FROM messages WHERE job=?1 AND kind='info' AND recipient='banto'")
            .unwrap();
        st.query_map(rusqlite::params![JOB], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(infos.len(), 1, "{infos:?}");
    assert!(
        infos[0].starts_with("go on with a CLI instead of MCP (aws-mcp)\n"),
        "{}",
        infos[0]
    );
    assert!(infos[0].contains("TOOLS_LIST_FAILED"), "{}", infos[0]);
    assert!(infos[0].contains("`aws s3 ls`"), "{}", infos[0]);
}

/// The fallback info that bnt posts is a decided info (by the events mark, not a body mark): decided is true in
/// show <ID> --json
#[test]
fn cli_fallback_info_is_a_decided_info() {
    let f = farm();
    f.s.allow_mcp(JOB);
    f.s.write_config("[[mcp_fallback]]\nserver = \"aws-mcp\"\nmatch = [\"aws *\"]\n");
    f.s.db()
        .execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (0, ?1, 'lead', ?2, ?3)",
            rusqlite::params![
                JOB,
                names::MCP_CHECK_EVENT,
                r#"{"ok":false,"servers":{"aws-mcp":{"state":"failed","errorCode":"TOOLS_LIST_FAILED"}},"question":null}"#
            ],
        )
        .unwrap();
    let input = bash_input("aws s3 ls", &f.wt);
    assert_eq!(denied(&pre_tool(&f.s, Some(WORKER_PID), &input)), None);
    let id: i64 =
        f.s.db()
            .query_row(
                "SELECT id FROM messages WHERE job=?1 AND kind='info' AND recipient='banto'",
                rusqlite::params![JOB],
                |r| r.get(0),
            )
            .unwrap();
    let o = run(f.s.banto().args(["show", &id.to_string(), "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(&o.stdout).unwrap();
    assert_eq!(v["message"]["decided"], true, "{v}");
}

/// A `BANTO_ROLE=` assignment (also `env BANTO_ROLE=…`) in the Bash of the banto or a role bnt launches is denied (it
/// must not make the ui's answer itself). Commands that only read BANTO_ROLE or have it inside text, and the user's claude, pass
#[test]
fn banto_role_assignment_is_denied_for_banto_claudes() {
    let f = farm();
    let mut c = f.s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), BANTO_PID.to_string());
    run(c.args(["banto", "register"]), None).ok();
    let deny = [
        "BANTO_ROLE=ui bnt ask answer a1 --choice 1=1",
        "env BANTO_ROLE=ui bnt ask answer a1 --choice 1=1",
        "cd /tmp && export BANTO_ROLE=ui",
    ];
    let pass = [
        "grep -rn BANTO_ROLE ~/.local/share/banto",
        "echo 'BANTO_ROLE=ui bnt ask answer a1' | head",
        "env -u BANTO_ROLE bnt status",
        "bnt status",
    ];
    for pid in [BANTO_PID, LEAD_PID, WORKER_PID] {
        for cmd in deny {
            assert!(bash(&f, pid, cmd, &f.main).is_some(), "{pid}: {cmd}");
        }
        for cmd in pass {
            assert_eq!(bash(&f, pid, cmd, &f.main), None, "{pid}: {cmd}");
        }
    }
    assert_eq!(bash(&f, OTHER_PID, deny[0], &f.main), None);
}

// ---- codex: apply_patch, ask and the SessionStart mark ------------------------------------------

/// Runs `bnt hook pre-tool` as an agent that bnt started on codex (`BANTO_AGENT=codex` and the role variables launch
/// sets). codex puts no pid in the hook's environment, so the test door gives the agent pid
fn pre_tool_codex(s: &Sandbox, pid: u32, role: &[(&str, &str)], input: &str) -> Out {
    let mut c = s.cmd();
    c.env(names::env_var(names::AGENT), "codex")
        .env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), pid.to_string());
    for (k, v) in role {
        c.env(names::env_var(k), v);
    }
    let o = run(c.args(["hook", "pre-tool"]), Some(input));
    o.ok();
    o
}

fn patch_input(patch: &str, cwd: &Path) -> String {
    json!({
        "session_id": "x",
        "cwd": cwd.to_string_lossy(),
        "hook_event_name": "PreToolUse",
        "tool_name": "apply_patch",
        "tool_input": {"command": patch},
    })
    .to_string()
}

/// codex writes files with apply_patch: in a scratch job every path the patch adds, updates, deletes or moves to must
/// be under the roots the worker may write
#[test]
fn scratch_worker_on_codex_patches_only_under_the_writable_roots() {
    let f = farm();
    f.s.db()
        .execute(
            "UPDATE jobs SET kind='scratch' WHERE name=?1",
            rusqlite::params![JOB],
        )
        .unwrap();
    let reports = f.s.root().join(names::JOBS_DIR).join(JOB).join("reports");
    let outside = f.main.join("a.md");
    let patched = |body: String| {
        let patch = format!("*** Begin Patch\n{body}*** End Patch\n");
        denied(&pre_tool_codex(
            &f.s,
            WORKER_PID,
            &[],
            &patch_input(&patch, &f.wt),
        ))
    };
    let r = patched(format!(
        "*** Update File: {}\n@@\n-a\n+b\n",
        outside.display()
    ))
    .expect("a patch outside the roots is denied");
    assert!(r.contains(&outside.display().to_string()), "{r}");
    for body in [
        format!(
            "*** Add File: {}\n+x\n",
            reports.join("..").join("x.md").display()
        ),
        format!("*** Delete File: {}\n", outside.display()),
        // one path inside and one outside
        format!(
            "*** Add File: {}\n+x\n*** Add File: {}\n+y\n",
            reports.join("t1.md").display(),
            outside.display()
        ),
        // moved out of the work folder
        format!(
            "*** Update File: src/a.rs\n*** Move to: {}\n",
            outside.display()
        ),
        // a patch that names no path
        "garbage\n".to_string(),
    ] {
        assert!(patched(body.clone()).is_some(), "{body}");
    }
    for body in [
        format!("*** Add File: {}\n+x\n", reports.join("t1.md").display()),
        "*** Update File: src/a.rs\n@@\n-a\n+b\n".to_string(),
    ] {
        assert_eq!(patched(body.clone()), None, "{body}");
    }
}

/// codex lets a tool through on `ask`, so where the banto's Claude Code is asked, an agent on codex is denied
#[test]
fn ask_becomes_deny_on_codex() {
    let f = farm();
    let mut c = f.s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), BANTO_PID.to_string());
    run(c.args(["banto", "register"]), None).ok();
    let merge = bash_input("gh pr merge 5", &f.main);
    let claude = decision(&pre_tool(&f.s, Some(BANTO_PID), &merge)).map(|d| d.0);
    assert_eq!(claude.as_deref(), Some("ask"));
    let codex = decision(&pre_tool_codex(&f.s, BANTO_PID, &[], &merge)).map(|d| d.0);
    assert_eq!(codex.as_deref(), Some("deny"));
    // the always-ask rules of [[guard]] too
    f.s.write_config(GUARDS);
    let rm = bash_input("aws s3 rm s3://b/k", &f.main);
    let codex = decision(&pre_tool_codex(&f.s, BANTO_PID, &[], &rm)).map(|d| d.0);
    assert_eq!(codex.as_deref(), Some("deny"));
}

/// A role on codex whose SessionStart hook did not run (no agent pid in the ledger for its bind) cannot be told from
/// the ledger, so every tool is denied; once SessionStart ran, the usual checks decide. On Claude Code nothing changes
#[test]
fn codex_role_without_the_start_mark_is_denied_everything() {
    let f = farm();
    run(
        f.s.dev().args([
            "dev",
            "bind",
            "--job",
            JOB,
            "--role",
            "worker",
            "--task",
            "t2",
            "--bind",
            "bind-t2",
            "--term",
            "worker-t2",
        ]),
        None,
    )
    .ok();
    let role = [
        ("ROLE", "worker"),
        ("JOB", JOB),
        ("TASK", "t2"),
        ("BIND", "bind-t2"),
    ];
    let ls = bash_input("ls", &f.wt);
    let r = denied(&pre_tool_codex(&f.s, OTHER_PID, &role, &ls)).expect("no mark: denied");
    assert!(r.contains("SessionStart"), "{r}");
    // the same terminal on Claude Code passes as before
    let mut c = f.s.cmd();
    for (k, v) in role {
        c.env(names::env_var(k), v);
    }
    let o = run(c.args(["hook", "pre-tool"]), Some(&ls));
    o.ok();
    assert_eq!(denied(&o), None);
    // a codex worker with the mark: ls passes, a push is denied by the usual check
    let bound = [
        ("ROLE", "worker"),
        ("JOB", JOB),
        ("TASK", "t1"),
        ("BIND", WORKER_BIND),
    ];
    assert_eq!(denied(&pre_tool_codex(&f.s, WORKER_PID, &bound, &ls)), None);
    let push = bash_input("git push origin main", &f.wt);
    assert!(denied(&pre_tool_codex(&f.s, WORKER_PID, &bound, &push)).is_some());
}

/// A worker or reviewer may not override the commit identity bnt set in the worktree's git config (-c, git config with a
/// value, --author, GIT_AUTHOR_* and GIT_COMMITTER_*); a plain commit and a read of the config pass, and the lead is not
/// stopped
#[test]
fn commit_identity_override_is_denied_for_worker() {
    let f = farm();
    for cmd in [
        "git -c user.email=someone@example.com commit -m x",
        "git -C . -c user.Name=someone commit -m x",
        "git config user.email someone@example.com",
        "git config --worktree user.name someone",
        "git commit --author 'someone <someone@example.com>' -m x",
        "git commit -m x --author=someone",
        "GIT_AUTHOR_EMAIL=someone@example.com git commit -m x",
        "env GIT_COMMITTER_NAME=someone git commit -m x",
        "export GIT_AUTHOR_NAME=someone && git commit -m x",
    ] {
        let r = bash(&f, WORKER_PID, cmd, &f.wt).unwrap_or_else(|| panic!("passed: {cmd}"));
        assert!(r.starts_with("The worker cannot"), "{cmd}: {r}");
    }
    for cmd in [
        "git commit -m x",
        "git config user.email",
        "git config --get user.name",
        "git log --author=someone",
    ] {
        assert_eq!(bash(&f, WORKER_PID, cmd, &f.wt), None, "{cmd}");
    }
    let cmd = "git -c user.email=someone@example.com commit -m x";
    assert_eq!(bash(&f, LEAD_PID, cmd, &f.main), None);
}

// ---- keys and messages to a terminal ------------------------------------------------------------

/// A farm whose banto is registered too
fn farm_with_banto() -> Farm {
    let f = farm();
    let mut c = f.s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), BANTO_PID.to_string());
    run(c.args(["banto", "register"]), None).ok();
    f
}

/// `hc keys` and `hc send` can press Yes on a permission prompt: denied for the lead, ask for the banto, with the reason
/// and the commands to use instead. Cancelling, reading, text that only names them and other everyday commands pass
#[test]
fn hc_keys_and_send_are_denied_for_the_lead_and_asked_for_the_banto() {
    let f = farm_with_banto();
    let at = |pid: u32, cmd: &str| decision(&pre_tool(&f.s, Some(pid), &bash_input(cmd, &f.main)));
    for (pid, want) in [(LEAD_PID, "deny"), (BANTO_PID, "ask")] {
        for cmd in [
            "hc keys t1 enter",
            "hc send t1 1",
            "hc send --if idle t1 hello",
            "cd /tmp && ~/.local/bin/hc keys t1 enter",
            "echo $(hc keys t1 enter)",
            "bash -c 'hc send t1 1'",
            "eval 'hc keys t1 enter'",
        ] {
            let (d, why) = at(pid, cmd).unwrap_or_else(|| panic!("{pid}: {cmd}"));
            assert_eq!(d, want, "{pid}: {cmd}");
            for part in ["the user's", "bnt post", "hc interrupt <terminal>"] {
                assert!(why.contains(part), "{part}: {why}");
            }
        }
        for cmd in [
            "hc interrupt t1",
            "hc read t1",
            "hc ls",
            "hc get t1",
            "hc events",
            "hc wait t1",
            "echo 'hc keys t1 enter'",
            "grep -rn 'hc send' docs",
            "bnt next",
            "cat a.md | bnt post info",
            "bnt land --timeout 1800",
        ] {
            assert_eq!(at(pid, cmd), None, "{pid}: {cmd}");
        }
    }
    assert_eq!(at(OTHER_PID, "hc keys t1 enter"), None);
}

// ---- the built-in table of operations -----------------------------------------------------------

/// The category of the first command of the line that is in the table
fn category(line: &str) -> Option<&'static str> {
    banto_cli::pretool::split_commands(line)
        .iter()
        .find_map(|words| banto_cli::optable::op(words))
        .map(|o| o.category)
}

#[test]
fn operation_table_gives_the_category_of_a_command() {
    let hits: &[(&str, &[&str])] = &[
        (
            "data-delete",
            &[
                "gh repo delete o/r --yes",
                "gh release delete v1",
                "gh api -X DELETE repos/o/r",
                "gh api --method=delete /repos/{owner}/{repo}",
                "gh api -XDELETE 'repos/o/r?x=1'",
                "gh api -X DELETE repos/o/r/releases/5",
                "gh api -X=DELETE repos/o/r",
                "aws dynamodb delete-table --table-name help",
                "aws --region us-east-1 dynamodb delete-table --table-name t",
                "aws ec2 terminate-instances --instance-ids i-1",
                "aws sqs purge-queue --queue-url u",
                "aws ec2 deregister-image --image-id a",
                "aws kms schedule-key-deletion --key-id k",
                "aws s3 rm s3://b/k",
                "aws s3 rb s3://b",
                "aws s3 sync . s3://b --delete",
                "gcloud compute instances delete vm --zone z",
                "terraform -chdir=infra destroy",
                "tofu apply -destroy",
            ],
        ),
        (
            "external-publish",
            &[
                "gh release create v1",
                "gh -R o/r release edit v1 --draft=false",
                "gh release upload v1 a.tgz",
                "gh api repos/o/r/releases -f tag_name=v1",
                "gh repo create r --public",
                "gh repo edit --visibility public",
                "gh api -X PATCH repos/o/r -F private=false",
                "gh gist create a.txt",
                "gh release new v1",
                "gh repo new r --public",
                "gh gist new a.txt",
                "aws sns publish --topic-arn t --message help",
                "npm publish",
                "pnpm --filter x publish",
                "yarn npm publish",
                "bun publish",
                "cargo +stable publish -p x",
                "gem push x.gem",
                "twine upload dist/x.whl",
                "python3 -m twine upload dist/x.whl",
                "uv publish",
                "docker push o/i:1",
                "git push --tags",
                "git push --follow-tags origin topic",
                "git push origin refs/tags/v1",
                "git push origin tag v1",
                "aws sesv2 send-email --destination d",
                "aws sns publish --message m",
            ],
        ),
        (
            "billing",
            &[
                "aws ec2 purchase-reserved-instances-offering --instance-count 1",
                "aws ce get-cost-and-usage",
                "aws ec2 run-instances --image-id a",
                "aws ec2 create-nat-gateway --subnet-id s",
                "aws ec2 allocate-address",
                "aws rds create-db-instance --db-instance-identifier d",
                "aws rds create-db-cluster --db-cluster-identifier d",
                "aws elasticache create-replication-group",
                "aws eks create-cluster --name c",
                "aws opensearch create-domain --domain-name d",
                "aws redshift create-cluster --cluster-identifier c",
                "terraform apply -auto-approve",
                "gh codespace create",
            ],
        ),
        (
            "secrets-perms",
            &[
                "gh secret set TOKEN",
                "gh variable delete V",
                "gh api -X PUT repos/o/r/actions/secrets/T --input b.json",
                "gh api -X PUT repos/o/r/branches/main/protection --input b.json",
                "gh api -X DELETE repos/o/r/branches/main/protection/enforce_admins",
                "gh api -X=DELETE repos/o/r/branches/main/protection",
                "gh api --method PATCH repos/o/r/rulesets/7 -f enforcement=disabled",
            ],
        ),
    ];
    for (want, lines) in hits {
        for line in *lines {
            assert_eq!(category(line), Some(*want), "{line}");
        }
    }
    for line in [
        // reads
        "gh release view v1",
        "gh repo view o/r",
        "gh secret list",
        "gh variable get V",
        "gh api repos/o/r/releases",
        "gh api repos/o/r/branches/main/protection",
        "aws s3 ls s3://b",
        "aws ec2 describe-instances",
        "aws logs filter-log-events --log-group-name delete-me",
        "aws rds create-db-cluster-snapshot --db-cluster-identifier d",
        "gcloud compute instances list",
        "terraform plan -destroy",
        // dry runs and help
        "aws s3 rm s3://b/k --dryrun",
        "aws s3 sync . s3://b --delete --dryrun",
        "aws ec2 terminate-instances --instance-ids i-1 --dry-run",
        "aws ec2 run-instances help",
        "npm publish --dry-run",
        "cargo publish -n",
        "git push --tags --dry-run",
        "gh release create --help",
        // words that only name an operation
        "git commit -m 'gh release create v1; aws s3 rm s3://b'",
        "grep -rn 'terraform destroy' docs",
        // the neighbours that can be made again or only add a rule
        "aws s3 sync . s3://b",
        "gh repo create r --private",
        "gh api -X POST repos/o/r/rulesets --input b.json",
        "gh api -X DELETE repos/o/r/git/refs/heads/topic",
        "gh run delete 5",
        "git push origin topic",
        "git push origin :refs/tags/v1",
        "npm run publish",
        "docker build -t i .",
    ] {
        assert_eq!(category(line), None, "{line}");
    }
}

/// Without any setting, an operation of the table is denied until the job has the approval of its category; the banto is
/// asked, and an agent that is not in the ledger passes
#[test]
fn operations_need_the_approval_of_their_category() {
    let f = farm_with_banto();
    let release = "gh release create v1";
    let at = |pid: u32, cmd: &str| guarded(&f, pid, &bash_input(cmd, &f.main));
    let deny = Some("deny".to_string());
    let allow = Some("allow".to_string());
    for line in [
        release.to_string(),
        format!("cd x && {release}"),
        format!("bash -c '{release}'"),
        format!("echo $({release})"),
        "gh secret set T".to_string(),
        "gh repo edit --visibility public".to_string(),
    ] {
        assert_eq!(at(LEAD_PID, &line), deny, "{line}");
        assert_eq!(at(BANTO_PID, &line), Some("ask".to_string()), "{line}");
        assert_eq!(at(OTHER_PID, &line), None, "{line}");
    }
    let why = bash(&f, LEAD_PID, release, &f.main).unwrap();
    assert!(why.contains("--approve external-publish"), "{why}");
    let rm = "aws s3 rm s3://b/k";
    assert_eq!(at(WORKER_PID, rm), deny);
    assert_eq!(at(REVIEWER_PID, rm), deny);

    approve(&f, "external-publish");
    assert_eq!(at(LEAD_PID, release), allow);
    assert_eq!(at(LEAD_PID, "gh repo edit --visibility public"), allow);
    // every category of the line needs its approval
    assert_eq!(at(LEAD_PID, &format!("{release} && {rm}")), deny);
    // what no approval lets through stays refused, and so does gh for a worker
    assert_eq!(at(LEAD_PID, &format!("{release} && gh pr merge 5")), deny);
    assert_eq!(at(LEAD_PID, "gh repo edit --enable-wiki"), deny);
    assert_eq!(at(WORKER_PID, release), deny);
    approve(&f, "data-delete");
    assert_eq!(at(LEAD_PID, &format!("{release} && {rm}")), allow);
    assert_eq!(at(WORKER_PID, rm), allow);
}

/// The command behind each wrapper is looked up like one written directly; the neighbour of each line is no hit
#[test]
fn operations_behind_a_wrapper_need_their_approval() {
    let f = farm();
    let at = |cmd: &str| guarded(&f, LEAD_PID, &bash_input(cmd, &f.main));
    for (hit, neighbour) in [
        (
            "mise exec -- gh release create v1",
            "mise exec -- gh release view v1",
        ),
        (
            "mise -C dir x node@24 -- npm publish",
            "mise -C dir x node@24 -- npm publish --dry-run",
        ),
        (
            "mise exec -c 'cd x && npm publish'",
            "mise exec -c 'echo npm publish'",
        ),
        (
            "mise x node@24 --command='npm publish'",
            "mise x node@24 --command='npm test'",
        ),
        (
            "/opt/bin/bnt slot --timeout 60 -- 'cd x && npm publish'",
            "/opt/bin/bnt slot --timeout 60 -- mise run ci",
        ),
        (
            "op run --env-file .env -- terraform apply",
            "op run --env-file .env -- terraform plan",
        ),
        (
            "asm-exec --region r -- aws s3 rm s3://b/k",
            "asm-exec --region r -- aws s3 ls s3://b",
        ),
        (
            "uv run --with twine twine upload dist/x.whl",
            "uv run --with twine twine check dist/x.whl",
        ),
        (
            "uv --directory d run -m twine upload dist/x.whl",
            "uv --directory d run -m twine check dist/x.whl",
        ),
        (
            "uvx --from twine twine@6.1 upload dist/x.whl",
            "uvx --from twine twine@6.1 check dist/x.whl",
        ),
        (
            "uv tool run twine upload dist/x.whl",
            "uv tool run twine check dist/x.whl",
        ),
        ("npx -y -p npm npm@11 publish", "npx -y -p npm npm@11 pack"),
        ("npx -c 'npm publish'", "npx -c 'npm pack'"),
        (
            "npm exec --package=npm -- npm publish",
            "npm exec --package=npm -- npm pack",
        ),
        (
            r"find . -name x -exec gh release upload v1 {} \;",
            "find . -name x",
        ),
        (
            "find . -execdir echo {} ';' -ok aws s3 rm s3://b/{} ';'",
            "find . -execdir echo {} ';' -ok echo aws s3 rm s3://b/{} ';'",
        ),
        (
            "find . -okdir gh release upload v1 {} +",
            "find . -okdir grep 'gh release upload' {} +",
        ),
        // nested, together with the wrappers and shells known before
        (
            "timeout 60 mise exec -- bash -c 'npm publish'",
            "timeout 60 mise exec -- bash -c 'npm test'",
        ),
        (
            "bnt slot -- mise exec -- env A=b npm publish",
            "bnt slot -- mise exec -- env A=b npm test",
        ),
        // the words are not split again, so quoted text is no command
        (
            "mise exec -- git push --tags",
            "mise exec -- git commit -m 'x; npm publish'",
        ),
        (
            "echo $(mise exec -- npm publish)",
            "git commit -m 'mise exec -- gh release create v1'",
        ),
    ] {
        assert_eq!(at(hit), Some("deny".to_string()), "{hit}");
        assert_eq!(at(neighbour), None, "{neighbour}");
    }
    let release = "mise exec -- gh release create v1";
    approve(&f, "external-publish");
    assert_eq!(at(release), Some("allow".to_string()));
}

/// What a role may never run is refused behind a wrapper too, whatever check refuses it
#[test]
fn role_checks_look_behind_a_wrapper() {
    let f = farm();
    let role = names::env_var("ROLE");
    for cmd in [
        "bnt slot -- git push".to_string(),
        "mise exec -- git push origin x".to_string(),
        "mise exec -- gh pr create --fill".to_string(),
        "npx -y -c 'git push'".to_string(),
        format!("mise exec -- git -C {} commit -m x", f.main.display()),
        "mise exec -- git commit --author 'a <a@example.com>' -m x".to_string(),
        "uv run claude -p hi".to_string(),
        "bnt slot -- pkill node".to_string(),
        r"find . -exec pkill {} \;".to_string(),
        format!("bnt slot -- {role}=ui bnt inbox"),
    ] {
        assert!(bash(&f, WORKER_PID, &cmd, &f.wt).is_some(), "{cmd}");
    }
    for cmd in [
        "mise exec -- gh pr merge 5",
        "bnt slot -- git push origin HEAD:main",
        "mise exec -- hc keys t1 enter",
        "mise exec -- claude -p hi",
    ] {
        assert!(bash(&f, LEAD_PID, cmd, &f.main).is_some(), "{cmd}");
    }
    for cmd in [
        "mise exec -- cargo test",
        "bnt slot -- git status",
        "mise exec -- git commit -m 'git push'",
        r"find . -name '*.rs' -exec grep -n pkill {} \;",
    ] {
        assert_eq!(bash(&f, WORKER_PID, cmd, &f.wt), None, "{cmd}");
    }
}

/// The heavy check looks inside every wrapper but the slot, and a pattern that starts with a wrapper still matches
#[test]
fn heavy_check_looks_behind_a_wrapper_but_not_into_the_slot() {
    let f = farm();
    f.s.write_config(HEAVY_CFG);
    set_verify(&f.s, "t1", "mise exec -- make check");
    for cmd in [
        "mise exec -- cargo nextest run",
        "mise exec -c 'cd x && mise run ci'",
        "mise exec -- make check",
    ] {
        assert!(bash(&f, WORKER_PID, cmd, &f.wt).is_some(), "{cmd}");
    }
    for cmd in [
        "bnt slot -- mise run ci",
        "bnt slot -- mise exec -- cargo nextest run",
        "mise exec -- bnt slot -- cargo nextest run",
        "mise exec -- cargo test",
    ] {
        assert_eq!(bash(&f, WORKER_PID, cmd, &f.wt), None, "{cmd}");
    }
}

/// An approved rule of the config does not carry an operation of another category
#[test]
fn approved_config_rule_does_not_open_the_table() {
    let f = farm();
    f.s.write_config(
        "[[guard]]\ncategory = \"billing\"\ntools = [\"Bash\"]\nmatch = [\"*aws *\"]\n",
    );
    approve(&f, "billing");
    let at = |cmd: &str| guarded(&f, LEAD_PID, &bash_input(cmd, &f.main));
    assert_eq!(at("aws s3 ls"), Some("allow".to_string()));
    assert_eq!(at("aws s3 rm s3://b/k"), Some("deny".to_string()));
}

/// A category taken off the list is not asked about, until the user is asked about everything
#[test]
fn removed_category_passes_the_table_until_go_off() {
    let f = farm();
    f.s.write_config("schema = 1\n[ask]\nremove = [\"billing\"]\n");
    let at = |cmd: &str| guarded(&f, LEAD_PID, &bash_input(cmd, &f.main));
    let run_instances = "aws ec2 run-instances --image-id a";
    assert_eq!(at(run_instances), None);
    assert_eq!(at("aws s3 rm s3://b/k"), Some("deny".to_string()));
    run(
        f.s.lead_with(JOB, BIND, "session-lead")
            .args(["go", "off", "--job", JOB]),
        None,
    )
    .ok();
    assert_eq!(at(run_instances), Some("deny".to_string()));
}

/// A `gh api` write of a file to a guarded branch is a push to it: no approval and no setting lets it through
#[test]
fn contents_write_to_a_guarded_branch_is_refused_whatever_is_approved() {
    let f = farm_with_banto();
    f.s.write_config("schema = 1\n[ask]\nremove = [\"main-merge\"]\n");
    approve(&f, "merge");
    f.s.db()
        .execute(
            "UPDATE jobs SET base='develop' WHERE name=?1",
            rusqlite::params![JOB],
        )
        .unwrap();
    let at = |pid: u32, cmd: &str| guarded(&f, pid, &bash_input(cmd, &f.main));
    let put = "gh api -X PUT repos/o/r/contents/a.md";
    for tail in [
        "-f message=m -f branch=main",
        "-f message=m -f branch=refs/heads/main",
        "-f message=m -f branch=develop",
        "-f message=m",
        "--input b.json",
        "--input=b.json -f branch=topic",
        "-F branch=@b.txt",
        "-f branch=$B",
    ] {
        let cmd = format!("{put} {tail}");
        assert_eq!(at(LEAD_PID, &cmd), Some("deny".to_string()), "{cmd}");
        assert_eq!(at(BANTO_PID, &cmd), Some("ask".to_string()), "{cmd}");
    }
    // fields glued to their option make it a write without -X
    let glued = "gh api repos/o/r/contents/a.txt -fmessage=m -fcontent=eA==";
    assert_eq!(at(LEAD_PID, glued), Some("deny".to_string()));
    for cmd in [
        format!("{put} -fmessage=m -Fbranch=topic"),
        format!("{put} -f message=m -f branch=topic"),
        "gh api 'repos/o/r/contents/a.md?ref=main'".to_string(),
    ] {
        assert_eq!(at(LEAD_PID, &cmd), None, "{cmd}");
    }
}

/// The MCP tool that takes an AWS CLI command as text goes through the same table, whatever the server is called
#[test]
fn aws_cli_mcp_tool_goes_through_the_table() {
    let f = farm();
    f.s.allow_mcp(JOB);
    let at = |tool: &str, command: Value| {
        let input = json!({
            "session_id": "x",
            "cwd": f.main.to_string_lossy(),
            "hook_event_name": "PreToolUse",
            "tool_name": tool,
            "tool_input": {"cli_command": command},
        });
        guarded(&f, LEAD_PID, &input.to_string())
    };
    let deny = Some("deny".to_string());
    let rm = "aws s3 rm s3://b/k";
    assert_eq!(at("mcp__aws-mcp__aws___call_aws", json!(rm)), deny);
    assert_eq!(at("mcp__my-aws__call_aws", json!(["aws s3 ls", rm])), deny);
    assert_eq!(at("mcp__aws-mcp__aws___call_aws", json!("aws s3 ls")), None);
}
