//! The command line: version, help, the context (role, bind, banto registration), the hidden commands and the exit
//! code guards.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use banto_cli::context::{self, BindOutcome, ModeSeen, Role};
use banto_cli::ledger::Ledger;
use banto_cli::names::{self, BIN};
use common::*;

/// git run in a test (by bnt or by the test) must not find the outer clone and its refs, so a sandbox is in no repository
#[test]
fn sandbox_is_not_inside_a_git_repository() {
    let s = Sandbox::new();
    let o = std::process::Command::new("git")
        .env_clear()
        .env("HOME", &s.dir)
        .env("PATH", path_with_git())
        .args(["rev-parse", "--git-dir"])
        .current_dir(&s.dir)
        .output()
        .unwrap();
    // the git dir it found is not printed: it is a path of the machine that runs the test
    assert!(
        !o.status.success(),
        "the sandbox is inside a git repository"
    );
}

/// The base of the test folders of a checkout that is gone (its owner target dir does not exist) is removed with what a
/// killed test left in it; a base whose checkout exists, a base with no owner record and other `bnt-` folders stay.
#[test]
fn stale_test_bases_are_removed_and_live_ones_kept() {
    let s = Sandbox::new();
    let tmp = s.dir.join("tmp");
    let base = |hash: &str, owner: Option<&std::path::Path>| {
        let d = tmp.join(format!("{}{hash}", base_prefix()));
        std::fs::create_dir_all(d.join("bnt-test-1-0-0/root")).unwrap();
        if let Some(o) = owner {
            std::fs::write(d.join(OWNER_FILE), o.as_os_str().as_encoded_bytes()).unwrap();
        }
        d
    };
    let live_target = s.dir.join("live/target/tmp");
    std::fs::create_dir_all(&live_target).unwrap();
    let stale = base("00000000000000aa", Some(&s.dir.join("gone/target/tmp")));
    let live = base("00000000000000bb", Some(&live_target));
    let unowned = base("00000000000000cc", None);
    let other = tmp.join(format!("{BIN}-latency.x"));
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join(OWNER_FILE), "/no/such/dir").unwrap();
    remove_stale_bases(&tmp);
    assert!(!stale.exists());
    assert!(live.join("bnt-test-1-0-0/root").is_dir());
    assert!(unowned.is_dir());
    assert!(other.is_dir());
}

/// In a base, the folders of a test process that is gone are removed (what a killed test or a process it left behind
/// wrote there); those of a live process, the templates and the owner record stay.
#[test]
fn dead_test_dirs_in_a_base_are_removed() {
    let s = Sandbox::new();
    let base = s.dir.join("base");
    let mut gone = std::process::Command::new("/usr/bin/true")
        .env_clear()
        .spawn()
        .unwrap();
    let dead = gone.id();
    gone.wait().unwrap();
    let me = std::process::id();
    let dirs = [
        format!("{BIN}-test-{dead}-0-1"),
        format!("{BIN}-release-test-{dead}-0"),
        format!("{BIN}-test-{me}-0-1"),
        format!("{BIN}-release-test-{me}-0"),
        format!("{BIN}-tpl"),
    ];
    for d in &dirs {
        std::fs::create_dir_all(base.join(d).join("root")).unwrap();
    }
    std::fs::write(base.join(OWNER_FILE), "/no/such/dir").unwrap();
    remove_dead_test_dirs(&base);
    let left: Vec<bool> = dirs.iter().map(|d| base.join(d).is_dir()).collect();
    assert_eq!(left, [false, false, true, true, true]);
    assert!(base.join(OWNER_FILE).is_file());
}

#[test]
fn version_includes_git_short_hash() {
    let s = Sandbox::new();
    let o = run(s.cmd().arg("version"), None);
    o.ok();
    let line = o.stdout.trim();
    let (_, hash) = line
        .strip_prefix(&format!("{BIN} "))
        .and_then(|v| v.split_once('+'))
        .unwrap_or_else(|| panic!("not of the form <bin> <version>+<hash>: {line}"));
    assert!(!hash.is_empty(), "empty hash: {line}");
    assert!(
        hash == "unknown" || hash.chars().all(|c| c.is_ascii_hexdigit()),
        "hash is not hex: {line}"
    );
    // version does not open the ledger
    assert!(!s.root().exists());
}

#[test]
fn dev_commands_need_banto_dev() {
    let s = Sandbox::new();
    run(s.cmd().args(["dev", "seed-job", JOB]), None).fails(2);
    run(s.dev().args(["dev", "seed-job", "bad/name"]), None).fails(2);
    run(s.dev().args(["dev", "seed-job", JOB]), None).ok();
}

#[test]
fn whoami_for_each_role() {
    let s = Sandbox::seeded();
    let o = run(s.lead().arg("whoami"), None);
    o.ok();
    assert!(
        o.stdout
            .contains(&format!("role=lead job={JOB} short=demox state=active")),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("binding=yes"));
    let o = run(s.banto().arg("whoami"), None);
    o.ok();
    assert!(
        o.stdout
            .contains(&format!("role=banto terminal={BANTO_TERM}"))
    );
    let o = run(s.cmd().arg("whoami"), None);
    o.fails(3);
    assert!(o.stdout.contains("role=none"));
    // a worker has a task too
    s.bind(
        JOB,
        "worker",
        Some("ledger"),
        "bind-worker",
        Some("sid-worker"),
    );
    let mut c = s.cmd();
    c.env(names::env_var("ROLE"), "worker")
        .env(names::env_var("JOB"), JOB)
        .env(names::env_var("TASK"), "ledger")
        .env(names::env_var("BIND"), "bind-worker")
        .env("CLAUDE_CODE_SESSION_ID", "sid-worker")
        .arg("whoami");
    let o = run(&mut c, None);
    o.ok();
    assert!(
        o.stdout.contains("role=worker") && o.stdout.contains("task=ledger"),
        "{}",
        o.stdout
    );
}

#[test]
fn unbound_bind_can_read_but_not_write() {
    let s = Sandbox::new();
    s.seed_job(JOB, "active");
    s.bind(JOB, "lead", None, BIND, None); // no SessionStart yet
    let o = run(s.lead().arg("whoami"), None);
    o.ok();
    assert!(o.stdout.contains("binding=no"));
    run(s.lead().arg("status"), None).ok();
    let o = run(s.lead().args(["post", "info"]), Some("x"));
    o.fails(3);
    assert!(o.stderr.contains("no binding"), "{}", o.stderr);
    run(s.lead().arg("inbox"), None).fails(3);
}

#[test]
fn child_session_cannot_write() {
    let s = Sandbox::seeded();
    let o = run(
        s.lead_with(JOB, BIND, "child-session")
            .args(["post", "info"]),
        Some("x"),
    );
    o.fails(3);
    assert!(o.stderr.contains("child agent"), "{}", o.stderr);
    // no writing without a session ID either
    let mut c = s.lead();
    c.env_remove("CLAUDE_CODE_SESSION_ID");
    run(c.args(["post", "info"]), Some("x")).fails(3);
}

#[test]
fn unknown_bind_and_job_and_role_are_exit_3() {
    let s = Sandbox::seeded();
    run(
        s.lead_with(JOB, "no-such-bind", SID).args(["post", "info"]),
        Some("x"),
    )
    .fails(3);
    run(s.lead_with("20261116-nope", BIND, SID).arg("whoami"), None).fails(3);
    // the bind of another job
    s.seed_job("20261116-other", "active");
    run(s.lead_with("20261116-other", BIND, SID).arg("whoami"), None).fails(3);
    let mut c = s.lead();
    c.env(names::env_var("ROLE"), "cowboy");
    run(c.arg("whoami"), None).fails(3);
    let mut c = s.lead();
    c.env(names::env_var("ROLE"), "banto");
    run(c.arg("whoami"), None).fails(3);
}

#[test]
fn roles_are_limited_per_post_kind() {
    let s = Sandbox::seeded();
    // a lead cannot run answer or request; the banto cannot run info
    run(s.lead().args(["post", "request", JOB]), Some("x")).fails(3);
    run(s.lead().args(["post", "answer", "1"]), Some("x")).fails(3);
    run(s.banto().args(["post", "info"]), Some("x")).fails(3);
    // an unregistered terminal is not the banto
    let mut c = s.cmd();
    c.env("HC_TERMINAL_ID", "someone-else");
    run(c.args(["post", "request", JOB]), Some("x")).fails(3);
    // a worker cannot run question
    s.bind(JOB, "worker", Some("t1"), "bind-worker", Some("sid-worker"));
    let mut c = s.cmd();
    c.env(names::env_var("ROLE"), "worker")
        .env(names::env_var("JOB"), JOB)
        .env(names::env_var("TASK"), "t1")
        .env(names::env_var("BIND"), "bind-worker")
        .env("CLAUDE_CODE_SESSION_ID", "sid-worker");
    run(
        c.args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .fails(3);
}

#[test]
fn banto_register_rules() {
    let s = Sandbox::new();
    run(s.cmd().args(["banto", "register"]), None).fails(3);
    let mut c = s.banto();
    c.env(names::env_var("ROLE"), "lead");
    run(c.args(["banto", "register"]), None).fails(3);
    let o = run(s.banto().args(["banto", "register"]), None);
    o.ok();
    assert!(o.stdout.contains("Unanswered: 0"));
    // the same terminal overwrites; another terminal takes over
    run(s.banto().args(["banto", "register"]), None).ok();
    let mut c = s.cmd();
    c.env("HC_TERMINAL_ID", "term-banto-2");
    let o = run(c.args(["banto", "register"]), None);
    o.ok();
    assert!(
        o.stdout
            .contains(&format!("previous banto terminal {BANTO_TERM}"))
    );
    run(s.banto().arg("inbox"), None).fails(3);
    // a terminal banto takes over with register, not start
    run(
        s.cmd()
            .args(["banto", "start", &format!("--{}", names::TAKE_OVER_FLAG)]),
        None,
    )
    .fails(2);
}

/// Another claude that inherited the banto's terminal ID (a pid other than the registered one) cannot run --approve.
#[test]
fn banto_write_needs_registered_claude_pid() {
    // seeded registers with the test process (alive), so start from the state before registration
    let s = Sandbox::new();
    s.seed_job(JOB, "active");
    s.bind(JOB, "lead", None, BIND, Some(SID));
    let as_pid = |pid: &str| {
        let mut c = s.banto();
        c.env(names::env_var(names::DEV), "1")
            .env(names::env_var("DEV_CLAUDE_PID"), pid);
        c
    };
    run(as_pid("41001").args(["banto", "register"]), None).ok();
    let body = "Background\n\n## Decision 1: Merge\n- Decide: whether to merge\n- Options: merge / do not\n- Recommend: merge\n- Why: done\n- If not chosen: merge\n- Approval: merge\n";
    let q = run(s.lead().args(["post", "question"]), Some(body)).message_id();
    let answer = |pid: &str| {
        run(
            as_pid(pid).args(["post", "answer", &q.to_string(), "--approve", "merge"]),
            Some("go on"),
        )
    };
    let o = answer("41002");
    o.fails(3);
    assert!(o.stderr.contains("banto register"), "{}", o.stderr);
    s.approve_button(JOB);
    answer("41001").ok();
}

/// While the banto's claude (this test process) is alive, register from another claude is exit 7. With --take-over it
/// passes and the registration changes; events keep a mark and the previous pid.
#[test]
fn banto_register_refuses_live_other_unless_take_over() {
    let s = Sandbox::new();
    run(s.banto().args(["banto", "register"]), None).ok();
    let me = std::process::id().to_string();
    let other = |extra: &[&str]| {
        let mut c = s.banto();
        c.env(names::env_var(names::DEV), "1")
            .env(names::env_var("DEV_CLAUDE_PID"), "41003")
            .args(["banto", "register"])
            .args(extra);
        run(&mut c, None)
    };
    let o = other(&[]);
    o.fails(7);
    assert!(o.stderr.contains("--take-over"), "{}", o.stderr);
    let pid_of = || -> String {
        s.db()
            .query_row(
                "SELECT value FROM meta WHERE key=?1",
                [format!("term_pid:{BANTO_TERM}")],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(pid_of(), me);
    other(&["--take-over"]).ok();
    assert_eq!(pid_of(), "41003");
    let ev: String = s
        .db()
        .query_row(
            "SELECT data FROM events WHERE ev='term' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let ev: serde_json::Value = serde_json::from_str(&ev).unwrap();
    assert_eq!(ev["take_over"], true);
    assert_eq!(ev["prev_pid"].to_string(), me);
}

#[test]
fn usage_errors_are_exit_2() {
    let s = Sandbox::seeded();
    run(s.banto().arg("post"), None).fails(2);
    run(s.banto().args(["post", "answer"]), Some("x")).fails(2);
    run(s.banto().args(["post", "answer", "abc"]), Some("x")).fails(2);
    run(s.lead().args(["post", "info", "--wait-ok"]), Some("x")).fails(2);
    run(s.lead().args(["post", "rework"]), Some("x")).fails(2);
    run(s.banto().arg("done"), None).fails(2);
    run(s.cmd().args(["status", "--nope"]), None).fails(2);
    run(s.cmd().arg("no-such-command"), None).fails(2);
    // help of an unknown phase
    run(s.cmd().args(["help", "nope"]), None).fails(2);
    // argument errors of the integration and PR tools
    for args in [
        &["merge"][..],
        &["merge", "--to-base", "t1"],
        &["cleanup"],
        &["cleanup", "nope"],
    ] {
        let o = run(s.lead().args(args), None);
        assert_eq!(o.code, 2, "{args:?}: {}", o.stderr);
    }
}

/// Each wrong start argument (an owner/repo, a long short, a Japanese theme) is exit 2 with a Fix line of its own, not
/// the whole usage (the wording is not looked at).
#[test]
fn start_argument_errors_each_have_their_own_fix() {
    let s = Sandbox::seeded();
    let fix = |args: &[&str]| -> String {
        let o = run(
            s.banto()
                .args(["start", "--project", "p", "--kind", "repo"])
                .args(args),
            Some("x"),
        );
        o.fails(2);
        o.stderr
            .lines()
            .find(|l| l.starts_with(names::FIX_MARK))
            .unwrap()
            .to_string()
    };
    let dir = s.dir.to_string_lossy().to_string();
    let fixes = [
        fix(&["owner/repo", "ok", "fine-theme"]),
        fix(&[&dir, "conv-handoff-stale-cursor", "fine-theme"]),
        fix(&[&dir, "ok", "日本語"]),
    ];
    let usage = fix(&[&dir, "ok"]);
    for (i, f) in fixes.iter().enumerate() {
        assert_ne!(f, &usage, "{f}");
        for g in &fixes[i + 1..] {
            assert_ne!(f, g);
        }
    }
}

#[test]
fn bind_session_rules_from_lib() {
    let s = Sandbox::new();
    s.seed_job(JOB, "active");
    let mut l = Ledger::open(&s.root()).unwrap();
    let r = l
        .write(|tx| {
            context::register_term(tx, "demox", JOB, &Role::Lead, "b-1")?;
            let first = context::bind_session(
                tx,
                "b-1",
                "sid-1",
                "startup",
                None,
                Some(100),
                ModeSeen::Unknown,
            )?;
            // startup does not bind again (a child claude)
            let child = context::bind_session(
                tx,
                "b-1",
                "sid-child",
                "startup",
                None,
                Some(200),
                ModeSeen::Unknown,
            )?;
            // clear binds again only from the same terminal and the same claude (pid) as at startup
            let other = context::bind_session(
                tx,
                "b-1",
                "sid-2",
                "clear",
                Some("elsewhere"),
                Some(100),
                ModeSeen::Unknown,
            )?;
            let child_clear = context::bind_session(
                tx,
                "b-1",
                "sid-2",
                "clear",
                Some("demox"),
                Some(200),
                ModeSeen::Unknown,
            )?;
            assert!(matches!(child_clear, BindOutcome::Ignored(_)));
            let same = context::bind_session(
                tx,
                "b-1",
                "sid-2",
                "clear",
                Some("demox"),
                Some(100),
                ModeSeen::Unknown,
            )?;
            let none = context::bind_session(
                tx,
                "no-bind",
                "sid",
                "startup",
                None,
                None,
                ModeSeen::Unknown,
            )?;
            // anything but startup does not bind a bind that is not bound yet
            context::register_term(tx, "demox-2", JOB, &Role::Lead, "b-2")?;
            let resume_unbound = context::bind_session(
                tx,
                "b-2",
                "sid-child",
                "resume",
                Some("demox-2"),
                None,
                ModeSeen::Unknown,
            )?;
            Ok((first, child, other, same, none, resume_unbound))
        })
        .unwrap();
    assert_eq!(r.0, BindOutcome::Bound);
    assert!(matches!(r.1, BindOutcome::Ignored(_)));
    assert!(matches!(r.2, BindOutcome::Ignored(_)));
    assert_eq!(r.3, BindOutcome::Rebound);
    assert!(matches!(r.4, BindOutcome::Ignored(_)));
    assert!(matches!(r.5, BindOutcome::Ignored(_)), "{:?}", r.5);
    let unbound: Option<String> = s
        .db()
        .query_row("SELECT session_id FROM terms WHERE bind='b-2'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(unbound, None);
    let sid: String = s
        .db()
        .query_row("SELECT session_id FROM terms WHERE bind='b-1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(sid, "sid-2");
}

/// A bind marked for the resume of a saved session binds only that session's `resume`: a resume of another session
/// (a child `claude --resume`) and a startup are refused, and the marked one binds
#[test]
fn marked_resume_binds_only_its_own_session() {
    let s = Sandbox::new();
    s.seed_job(JOB, "active");
    let mut l = Ledger::open(&s.root()).unwrap();
    let r = l
        .write(|tx| {
            context::register_term(tx, "demox", JOB, &Role::Lead, "b-1")?;
            context::mark_resume(tx, "b-1", "sid-saved")?;
            let other = context::bind_session(
                tx,
                "b-1",
                "sid-other",
                "resume",
                Some("demox"),
                Some(200),
                ModeSeen::Unknown,
            )?;
            let startup = context::bind_session(
                tx,
                "b-1",
                "sid-new",
                "startup",
                None,
                Some(200),
                ModeSeen::Unknown,
            )?;
            let own = context::bind_session(
                tx,
                "b-1",
                "sid-saved",
                "resume",
                Some("demox"),
                Some(100),
                ModeSeen::Same,
            )?;
            Ok((other, startup, own))
        })
        .unwrap();
    assert!(matches!(r.0, BindOutcome::Ignored(_)), "{:?}", r.0);
    assert!(matches!(r.1, BindOutcome::Ignored(_)), "{:?}", r.1);
    assert_eq!(r.2, BindOutcome::Bound);
    let sid: String = s
        .db()
        .query_row("SELECT session_id FROM terms WHERE bind='b-1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(sid, "sid-saved");
}

#[test]
fn forged_task_is_exit_3() {
    let s = Sandbox::seeded();
    s.bind(JOB, "worker", Some("a"), "bind-worker", Some("sid-worker"));
    let worker = |task: &str| {
        let mut c = s.cmd();
        c.env(names::env_var("ROLE"), "worker")
            .env(names::env_var("JOB"), JOB)
            .env(names::env_var("TASK"), task)
            .env(names::env_var("BIND"), "bind-worker")
            .env("CLAUDE_CODE_SESSION_ID", "sid-worker");
        c
    };
    run(worker("a").arg("whoami"), None).ok();
    let o = run(worker("zzz").arg("whoami"), None);
    o.fails(3);
    assert!(
        o.stderr.contains("worker:a") && o.stderr.contains("worker:zzz"),
        "{}",
        o.stderr
    );
    run(worker("zzz").arg("inbox"), None).fails(3);
    run(worker("zzz").args(["done", "1"]), None).fails(3);
}

#[test]
fn show_job_prints_project_records_line() {
    let s = Sandbox::seeded();
    // project none (the default of seed-job): not shown
    let o = run(s.banto().args(["show", JOB]), None);
    o.ok();
    assert!(!o.stdout.contains(names::PROJECT_PITFALLS), "{}", o.stdout);
    s.db()
        .execute("UPDATE jobs SET project='claude-home' WHERE name=?1", [JOB])
        .unwrap();
    let dir = s.root().join(names::PROJECTS_DIR).join("claude-home");
    let pit = dir.join(names::PROJECT_PITFALLS);
    let mem = dir.join(names::PROJECT_MEMORY);
    let o = run(s.banto().args(["show", JOB]), None);
    o.ok();
    let lines: Vec<&str> = o
        .stdout
        .lines()
        .filter(|l| l.contains(names::PROJECT_PITFALLS))
        .collect();
    assert_eq!(lines.len(), 1, "{}", o.stdout);
    assert!(
        lines[0].contains(&format!("{} (missing)", pit.display())),
        "{}",
        lines[0]
    );
    assert!(
        lines[0].contains(&format!("{} (missing)", mem.display())),
        "{}",
        lines[0]
    );
    assert!(!dir.exists(), "bnt made projects/");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&mem, "- decided\n").unwrap();
    let o = run(s.banto().args(["show", JOB]), None);
    o.ok();
    assert!(
        o.stdout.contains(&format!("{} (exists)", mem.display())),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.contains(&format!("{} (missing)", pit.display())),
        "{}",
        o.stdout
    );
}

#[test]
fn show_job_is_a_summary_unless_full() {
    // the default is a summary (the task table and messages not done); events and done messages only with --full
    let s = Sandbox::seeded();
    let db = s.db();
    db.execute(
        "INSERT INTO tasks(job, task, wave, verify, review) VALUES (?1, 'a', 1, 'true', 0)",
        [JOB],
    )
    .unwrap();
    db.execute(
        "INSERT INTO events(at, job, actor, ev, data) VALUES (1, ?1, 'lead', 'note', '{\"op\":\"hand-written mark\"}')",
        [JOB],
    )
    .unwrap();
    s.insert_message("info", "lead", "banto", "unread info\n");
    let done = s.insert_message("info", "lead", "banto", "closed info\n");
    db.execute(
        "UPDATE messages SET read_at=1, done_at=1 WHERE id=?1",
        [done],
    )
    .unwrap();

    let o = run(s.banto().args(["show", JOB, "--no-hc"]), None);
    o.ok();
    assert!(
        o.stdout
            .lines()
            .any(|l| l == "  a wave=1 review=no verify=true"),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.lines().any(|l| l.contains("[unread] unread info")),
        "{}",
        o.stdout
    );
    assert!(!o.stdout.contains("closed info"), "{}", o.stdout);
    assert!(!o.stdout.contains("hand-written mark"), "{}", o.stdout);

    let o = run(s.banto().args(["show", JOB, "--no-hc", "--full"]), None);
    o.ok();
    assert!(o.stdout.contains("hand-written mark"), "{}", o.stdout);
    assert!(o.stdout.contains("[done] closed info"), "{}", o.stdout);
}

/// The fakes of the tests (hc, herdr-app, the hc wrapper, gh) have the same text in every test (they find their
/// directory from their own path). macOS checks a new executable by its content on the first exec, so embedding the
/// Sandbox path would make every first call (mostly hc --version of next) wait about 0.2 s.
#[test]
fn fake_tools_do_not_embed_sandbox_paths() {
    let a = Sandbox::new();
    let b = Sandbox::new();
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).unwrap();
    assert_eq!(read(a.hc()), read(b.hc()));
    assert_eq!(read(a.herdr_app()), read(b.herdr_app()));
    assert_eq!(
        read(a.fake_hc("hc 0.1.21", &["terminal.send"])),
        read(b.fake_hc("hc 0.1.21", &["terminal.send"]))
    );
    for (name, text) in [
        ("fake-hc.sh", FAKE_HC),
        ("fake-herdr-app.sh", FAKE_HERDR_APP),
        ("hc-wrap.sh", include_str!("common/hc-wrap.sh")),
        ("fake-gh.sh", include_str!("common/fake-gh.sh")),
    ] {
        assert!(
            !text.contains("@DIR@"),
            "{name} holds a mark of the Sandbox path"
        );
    }
}

// --- pause and resume ---

/// A box with a fake hc and a fake claude (one job, its bound lead, a registered banto).
fn pause_box() -> Sandbox {
    let s = Sandbox::seeded();
    s.hc();
    let p = s.dir.join("claude");
    std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
    make_executable(&p);
    s
}

/// The banto with the fake hc and the fake claude.
fn banto_with_fakes(s: &Sandbox) -> std::process::Command {
    let mut c = s.banto();
    s.with_hc(&mut c)
        .env(Tool::Claude.var(), s.dir.join("claude"));
    c
}

/// The UI (only BANTO_ROLE=ui).
fn pui(s: &Sandbox) -> std::process::Command {
    let mut c = s.cmd();
    s.as_ui(s.with_hc(&mut c))
        .env(Tool::Claude.var(), s.dir.join("claude"));
    c
}

const PSTART: &[&str] = &[
    "start",
    "--project",
    "p",
    "--kind",
    "scratch",
    "pz",
    "pz-theme",
];

fn jobs_with_short(s: &Sandbox, short: &str) -> i64 {
    s.db()
        .query_row("SELECT count(*) FROM jobs WHERE short=?1", [short], |r| {
            r.get(0)
        })
        .unwrap()
}

fn hc_runs(s: &Sandbox) -> usize {
    std::fs::read_to_string(s.dir.join("fake-hc.log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with("run"))
        .count()
}

fn status_json(s: &Sandbox) -> serde_json::Value {
    let o = run(s.banto().args(["status", "--json", "--no-hc"]), None);
    o.ok();
    serde_json::from_str(o.stdout.trim()).unwrap()
}

#[test]
fn pause_blocks_start_until_resume() {
    let s = pause_box();
    let o = run(
        banto_with_fakes(&s).args(["pause", "--reason", "check"]),
        None,
    );
    o.ok();
    let runs = hc_runs(&s);
    let o = run(banto_with_fakes(&s).args(PSTART), Some("job"));
    o.fails(12);
    assert!(o.stderr.contains("paused (check, "), "{}", o.stderr);
    assert!(
        o.stderr.contains(&format!("Resume with {BIN} resume")),
        "{}",
        o.stderr
    );
    // no terminal and no job were made
    assert_eq!(jobs_with_short(&s, "pz"), 0);
    assert_eq!(hc_runs(&s), runs);
    // the human status has a paused line
    let st = run(s.banto().args(["status", "--no-hc"]), None);
    st.ok();
    assert!(st.stdout.contains("paused (check, "), "{}", st.stdout);
    run(banto_with_fakes(&s).arg("resume"), None).ok();
    let st = run(s.banto().args(["status", "--no-hc"]), None);
    assert!(!st.stdout.contains("paused ("), "{}", st.stdout);
    run(banto_with_fakes(&s).args(PSTART), Some("job")).ok();
    assert_eq!(jobs_with_short(&s, "pz"), 1);
}

#[test]
fn pause_is_idempotent_and_resume_without_pause_is_ok() {
    let s = pause_box();
    let o = run(banto_with_fakes(&s).arg("resume"), None);
    o.ok();
    assert!(o.stdout.contains("Not paused"), "{}", o.stdout);
    run(
        banto_with_fakes(&s).args(["pause", "--reason", "one"]),
        None,
    )
    .ok();
    let o = run(
        banto_with_fakes(&s).args(["pause", "--reason", "two"]),
        None,
    );
    o.ok();
    assert!(o.stdout.contains("Already paused"), "{}", o.stdout);
    assert_eq!(status_json(&s)["paused"]["reason"], "one");
    // a pause without a reason
    run(banto_with_fakes(&s).arg("resume"), None).ok();
    run(banto_with_fakes(&s).arg("pause"), None).ok();
    let o = run(banto_with_fakes(&s).args(PSTART), Some("job"));
    o.fails(12);
    assert!(o.stderr.contains("paused (no reason, "), "{}", o.stderr);
    // an extra argument or --reason without a value is exit 2
    run(banto_with_fakes(&s).args(["pause", "x"]), None).fails(2);
    run(banto_with_fakes(&s).args(["resume", "x"]), None).fails(2);
}

#[test]
fn pause_blocks_start_from_queue_but_not_queue_add() {
    let s = pause_box();
    run(
        banto_with_fakes(&s).args(["pause", "--reason", "check"]),
        None,
    )
    .ok();
    let o = run(
        banto_with_fakes(&s).args([
            "queue",
            "add",
            "--project",
            "p",
            "--kind",
            "scratch",
            "pq",
            "pq-theme",
        ]),
        Some("queued job"),
    );
    o.ok();
    let o = run(
        banto_with_fakes(&s).args(["start", "--from-queue", "1"]),
        None,
    );
    o.fails(12);
    assert!(o.stderr.contains("paused (check, "), "{}", o.stderr);
    let started: Option<String> = s
        .db()
        .query_row("SELECT started FROM queue WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(started, None);
    assert_eq!(jobs_with_short(&s, "pq"), 0);
    // the text of queue next says paused
    let o = run(banto_with_fakes(&s).args(["queue", "next"]), None);
    assert!(o.stdout.contains("paused (check, "), "{}", o.stdout);
    assert!(
        o.stdout.contains(&format!("start after {BIN} resume")),
        "{}",
        o.stdout
    );
    assert!(!o.stdout.contains("start --from-queue"), "{}", o.stdout);
    // bnt next (the banto) does not suggest start either
    let o = run(banto_with_fakes(&s).arg("next"), None);
    o.ok();
    assert!(o.stdout.contains("paused (check, "), "{}", o.stdout);
    assert!(!o.stdout.contains("queue next"), "{}", o.stdout);
    run(banto_with_fakes(&s).arg("resume"), None).ok();
    run(
        banto_with_fakes(&s).args(["start", "--from-queue", "1"]),
        None,
    )
    .ok();
    assert_eq!(jobs_with_short(&s, "pq"), 1);
}

#[test]
fn pause_roles_ui_and_banto_only() {
    let s = pause_box();
    // the ui can run pause and resume (by is ui)
    run(pui(&s).args(["pause", "--reason", "from the UI"]), None).ok();
    let v = status_json(&s);
    assert_eq!(v["paused"]["by"], context::UI);
    run(pui(&s).arg("resume"), None).ok();
    // start from the ui is exit 3 (paused or not)
    let o = run(pui(&s).args(PSTART), Some("job"));
    o.fails(3);
    assert_eq!(jobs_with_short(&s, "pz"), 0);
    assert_eq!(hc_runs(&s), 0);
    // a lead or no role is exit 3
    run(s.lead().arg("pause"), None).fails(3);
    run(s.lead().arg("resume"), None).fails(3);
    run(s.cmd().arg("pause"), None).fails(3);
    assert!(status_json(&s)["paused"].is_null());
}

#[test]
fn status_json_paused_shape_and_events() {
    let s = pause_box();
    let v = status_json(&s);
    assert!(v.as_object().unwrap().contains_key("paused"));
    assert!(v["paused"].is_null());
    let before = banto_cli::timefmt::now_ms();
    run(
        banto_with_fakes(&s).args(["pause", "--reason", "check"]),
        None,
    )
    .ok();
    let v = status_json(&s);
    let p = v["paused"].as_object().unwrap();
    assert_eq!(p.len(), 3, "{p:?}");
    assert!(p["since"].as_i64().unwrap() >= before);
    assert_eq!(p["reason"], "check");
    assert_eq!(p["by"], "banto");
    run(banto_with_fakes(&s).arg("resume"), None).ok();
    run(banto_with_fakes(&s).arg("pause"), None).ok();
    assert!(status_json(&s)["paused"]["reason"].is_null());
    run(banto_with_fakes(&s).arg("resume"), None).ok();
    let v = status_json(&s);
    assert!(v.as_object().unwrap().contains_key("paused"));
    assert!(v["paused"].is_null());
    // events: ev=pause (op tells pause from resume)
    let db = s.db();
    let mut st = db
        .prepare("SELECT actor, data FROM events WHERE ev='pause' ORDER BY seq")
        .unwrap();
    let rows: Vec<(String, serde_json::Value)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))
        .unwrap()
        .map(|x| {
            let (a, d) = x.unwrap();
            (a, serde_json::from_str(&d).unwrap())
        })
        .collect();
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert_eq!(rows[0].0, "banto");
    assert_eq!(rows[0].1["op"], "pause");
    assert_eq!(rows[0].1["reason"], "check");
    assert_eq!(rows[1].1["op"], "resume");
    assert_eq!(rows[2].1["op"], "pause");
    assert!(rows[2].1["reason"].is_null());
    assert_eq!(rows[3].1["op"], "resume");
}

// ---- queue hold and unhold --------------------------------------------------------------------------------------

#[test]
fn queue_hold_and_unhold_mark_items_for_list_json_and_next() {
    let s = pause_box();
    for short in ["qa", "qb"] {
        run(
            banto_with_fakes(&s).args([
                "queue",
                "add",
                "--project",
                "p",
                "--kind",
                "scratch",
                short,
                &format!("{short}-theme"),
            ]),
            Some("queued job"),
        )
        .ok();
    }
    // only the banto can run it (the same role check as queue add and cancel)
    for sub in ["hold", "unhold"] {
        run(s.lead().args(["queue", sub, "1"]), None).fails(3);
        run(pui(&s).args(["queue", sub, "1"]), None).fails(3);
    }
    let o = run(
        banto_with_fakes(&s).args(["queue", "hold", "1", "--reason", "waiting for an answer"]),
        None,
    );
    o.ok();
    assert!(o.stdout.contains("queue 1"), "{}", o.stdout);
    // a second time, and an ID that does not exist
    run(banto_with_fakes(&s).args(["queue", "hold", "1"]), None).fails(7);
    run(banto_with_fakes(&s).args(["queue", "hold", "9"]), None).fails(2);
    run(banto_with_fakes(&s).args(["queue", "unhold", "2"]), None).fails(7);
    // list shows it
    let o = run(banto_with_fakes(&s).args(["queue", "list"]), None);
    o.ok();
    assert!(
        o.stdout.contains("hold=waiting for an answer"),
        "{}",
        o.stdout
    );
    let v: serde_json::Value = serde_json::from_str(
        &run(banto_with_fakes(&s).args(["queue", "list", "--json"]), None).stdout,
    )
    .unwrap();
    let q = v["queue"].as_array().unwrap();
    assert_eq!(q[0]["held"], true);
    assert_eq!(q[0]["hold_reason"], "waiting for an answer");
    assert_eq!(q[1]["held"], false);
    assert_eq!(q[1]["hold_reason"], serde_json::Value::Null);
    // next skips held items
    let o = run(banto_with_fakes(&s).args(["queue", "next"]), None);
    o.ok();
    assert!(o.stdout.contains("Skipped: queue 1 (hold"), "{}", o.stdout);
    assert!(o.stdout.contains("Can start: 2 "), "{}", o.stdout);
    // with only held items there is nothing to start (exit 12)
    run(banto_with_fakes(&s).args(["queue", "hold", "2"]), None).ok();
    let o = run(banto_with_fakes(&s).args(["queue", "next"]), None);
    o.fails(12);
    assert!(!o.stdout.contains("start --from-queue"), "{}", o.stdout);
    // unhold puts it back
    let o = run(banto_with_fakes(&s).args(["queue", "unhold", "1"]), None);
    o.ok();
    let o = run(banto_with_fakes(&s).args(["queue", "next"]), None);
    o.ok();
    assert!(o.stdout.contains("Can start: 1 "), "{}", o.stdout);
    let o = run(banto_with_fakes(&s).args(["queue", "list"]), None);
    assert!(
        !o.stdout.contains("hold=waiting for an answer"),
        "{}",
        o.stdout
    );
    // a started or cancelled item cannot be held (exit 7)
    run(
        banto_with_fakes(&s).args(["queue", "cancel", "1", "--reason", "not needed"]),
        None,
    )
    .ok();
    run(banto_with_fakes(&s).args(["queue", "hold", "1"]), None).fails(7);
    // help lists it
    let h = run(s.cmd().arg("help"), None);
    assert!(h.stdout.contains("hold <ID>"), "{}", h.stdout);
    let h = run(s.cmd().args(["help", "queue"]), None);
    assert!(h.stdout.contains("queue hold"), "{}", h.stdout);
    assert!(h.stdout.contains("queue unhold"), "{}", h.stdout);
}

/// The last stderr line of a non-zero exit starts with the fix mark: leads and workers decide whether to stop by it.
fn last_line_is_fix(o: &Out) -> String {
    let last = o
        .stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default()
        .to_string();
    assert!(
        last.starts_with(names::FIX_MARK) && last.len() > names::FIX_MARK.len(),
        "the last line is not a fix (exit {}):\n{}",
        o.code,
        o.stderr
    );
    last
}

/// For each kind of failure (usage, context, an outside command's exit code, I/O, panic), a non-zero exit ends stderr
/// with a fix line.
#[test]
fn every_failure_kind_ends_with_fix_line() {
    let s = Sandbox::new();
    // a usage error (exit 2)
    let o = run(s.cmd().arg("no-such-command"), None);
    o.fails(2);
    last_line_is_fix(&o);
    // the context cannot be decided (exit 3)
    let o = run(s.cmd().args(["banto", "register"]), None);
    o.fails(3);
    last_line_is_fix(&o);
    // the exit code of the command slot ran (exit 3 as it is). The shell comes from BANTO_SHELL (/bin/bash), not the
    // default /bin/zsh, which ubuntu does not have
    let o = run(
        s.cmd()
            .env(names::env_var("SHELL"), "/bin/bash")
            .args(["slot", "--", "exit 3"]),
        None,
    );
    o.fails(3);
    last_line_is_fix(&o);
}

/// A failure whose cause cannot be told (I/O) shows the common fix (check the state with doctor); the exit code stays 1.
#[test]
fn unexpected_io_failure_gets_common_fix() {
    let s = Sandbox::new();
    std::fs::write(s.root(), "a file where the root goes").unwrap();
    let o = run(s.cmd().arg("status"), None);
    o.fails(1);
    let fix = last_line_is_fix(&o);
    assert!(fix.contains(&format!("{BIN} doctor")), "{fix}");
}

/// A panic in a command other than hook also ends stderr with the common fix (the exit code stays Rust's 101).
#[test]
fn panic_in_command_ends_with_common_fix() {
    let s = Sandbox::new();
    let o = run(
        s.dev()
            .env(names::env_var("DEV_PANIC"), "version")
            .arg("version"),
        None,
    );
    assert_eq!(o.code, 101, "{}", o.stderr);
    assert!(o.stderr.contains("panic"), "{}", o.stderr);
    let fix = last_line_is_fix(&o);
    assert!(fix.contains(&format!("{BIN} doctor")), "{fix}");
}

/// When the reader of stdout closed first, it ends quietly by SIGPIPE instead of a panic. The reader is closed before
/// the spawn, so the first write always gets EPIPE whatever the output size.
#[test]
fn closed_stdout_ends_quietly_by_sigpipe() {
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::process::ExitStatusExt;
    use std::process::Stdio;

    let s = Sandbox::new();
    let mut fds = [0; 2];
    // SAFETY: fds is an array of two; on success only the OwnedFds of this function own both ends
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    // SAFETY: wraps an open fd that pipe returned, once
    let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    drop(r);
    let o = s
        .cmd()
        .arg("help")
        .stdin(Stdio::null())
        .stdout(Stdio::from(w))
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        !err.contains("panicked") && !err.contains("Broken pipe"),
        "{err}"
    );
    assert_eq!(
        o.status.signal(),
        Some(libc::SIGPIPE),
        "{:?}\n{err}",
        o.status
    );
}

/// Without `$HOME/.local/bin/hc` the hc on PATH is used; `BANTO_HC_BIN` wins over both.
#[test]
fn hc_falls_back_to_path_and_env_wins() {
    let s = Sandbox::new();
    assert!(!s.dir.join(names::HC_BIN_REL).exists());
    let pathbin = s.dir.join("pathbin");
    std::fs::create_dir_all(&pathbin).unwrap();
    let on_path = pathbin.join("hc");
    std::fs::write(&on_path, FAKE_HC).unwrap();
    make_executable(&on_path);
    let path = format!("{}:/usr/bin:/bin", pathbin.display());
    let calls = |d: &std::path::Path| {
        std::fs::read_to_string(d.join("hc-calls.log"))
            .map(|t| t.lines().count())
            .unwrap_or(0)
    };

    let o = run(s.cmd().env("PATH", &path).arg("doctor"), None);
    o.ok();
    assert!(
        o.stdout.contains(&on_path.display().to_string()),
        "{}",
        o.stdout
    );
    assert_eq!(calls(&pathbin), 2, "--version and schema");

    let env_hc = s.hc();
    let o = run(
        s.cmd()
            .env("PATH", &path)
            .env(Tool::Hc.var(), &env_hc)
            .arg("doctor"),
        None,
    );
    o.ok();
    assert_eq!(calls(&pathbin), 2, "called the hc on PATH");
    assert_eq!(calls(&s.dir), 2, "{}", o.stdout);
}

// ---------------------------------------------------------------- the banto home

/// `bnt banto home` rewrites only its two files (a file the user put there stays; the guide copy follows the installed
/// guide) and lists each project once, by the latest job whose repo is a git work tree.
#[test]
fn banto_home_rewrites_only_its_files() {
    let s = Sandbox::new();
    let guide = s.dir.join(names::DOCS_DIR_REL).join(names::BANTO_DOC);
    std::fs::create_dir_all(guide.parent().unwrap()).unwrap();
    std::fs::write(&guide, "guide one\n").unwrap();
    let repo = s.dir.join("repo-a");
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .find(|d| d.join("git").is_file())
        .expect("git is on PATH");
    init_repo(
        &s.dir,
        &format!("{}:/usr/bin:/bin", git.display()),
        &repo,
        "main",
    );
    let plain = s.dir.join("plain-a");
    std::fs::create_dir_all(&plain).unwrap();
    s.seed_job(JOB, "active");
    s.db()
        .execute(
            "UPDATE jobs SET project='alpha', repo=?1 WHERE name=?2",
            rusqlite::params![repo.display().to_string(), JOB],
        )
        .unwrap();
    s.db()
        .execute(
            "INSERT INTO jobs(name, short, theme, project, kind, repo, model, state, created_at)
             VALUES ('20991231-gone', 'gone', 't', 'beta', 'repo', '/no/such/repo', 'opus', 'done', 0)",
            [],
        )
        .unwrap();
    s.db()
        .execute(
            "INSERT INTO jobs(name, short, theme, project, kind, repo, model, state, created_at)
             VALUES ('20991231-plain', 'plain', 't', 'alpha', 'machine', ?1, 'opus', 'done', 4102444800000)",
            [plain.display().to_string()],
        )
        .unwrap();

    run(s.cmd().args(["banto", "home"]), None).ok();
    let home = s.root().join("banto/home");
    std::fs::write(home.join("notes.md"), "mine\n").unwrap();
    std::fs::write(&guide, "guide two\n").unwrap();
    run(s.cmd().args(["banto", "home"]), None).ok();

    assert_eq!(
        std::fs::read_to_string(home.join("notes.md")).unwrap(),
        "mine\n"
    );
    assert_eq!(
        std::fs::read_to_string(home.join("banto.md")).unwrap(),
        "guide two\n"
    );
    let md = std::fs::read_to_string(home.join("CLAUDE.md")).unwrap();
    assert!(md.lines().any(|l| l == "@banto.md"), "{md}");
    assert!(
        md.lines()
            .any(|l| l == format!("- alpha: {}", repo.display())),
        "{md}"
    );
    assert!(!md.contains("beta"), "{md}");
}

/// doctor warns (not NG) when the banto's last conversation ran outside the banto home, and not when it ran in the
/// home.
#[test]
fn doctor_warns_for_a_banto_cwd_outside_the_home() {
    let s = Sandbox::new();
    s.hc();
    let home = s.root().join("banto/home");
    let warn = |cwd: &std::path::Path| {
        s.db()
            .execute(
                "INSERT OR REPLACE INTO convs(session_id, term, role, surface, epoch, cwd, state_at)
                 VALUES ('s1', 't1', 'banto', 'sdk', 1, ?1, 1)",
                [cwd.display().to_string()],
            )
            .unwrap();
        let mut c = s.cmd();
        s.with_hc(&mut c);
        let o = run(c.arg("doctor"), None);
        o.stdout
            .lines()
            .filter(|l| l.starts_with("Warning:") && l.contains(&home.display().to_string()))
            .count()
    };
    run(s.cmd().args(["banto", "home"]), None).ok();
    run(s.cmd().arg("status"), None).ok();
    assert_eq!(warn(&s.dir), 1);
    assert_eq!(warn(&home), 0);
}

/// doctor warns when nothing gives a hand-started terminal banto the variable that stops the built-in nudge (neither
/// the environment nor the personal settings.json), and not when either one has it.
#[test]
fn doctor_warns_when_the_nudge_is_not_stopped() {
    let var = "CLAUDE_CODE_SILENT_TURN_REMINDER";
    let s = Sandbox::new();
    s.hc();
    let warn = |extra: Option<(&str, &str)>| {
        let mut c = s.cmd();
        s.with_hc(&mut c);
        if let Some((k, v)) = extra {
            c.env(k, v);
        }
        let o = run(c.arg("doctor"), None);
        o.stdout
            .lines()
            .filter(|l| l.starts_with("Warning:") && l.contains(var))
            .count()
    };
    let settings = s.dir.join(".claude/settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, r#"{"env": {"OTHER": "1"}}"#).unwrap();
    assert_eq!(warn(None), 1);
    assert_eq!(warn(Some((var, "0"))), 0);
    std::fs::write(
        &settings,
        r#"{"env": {"CLAUDE_CODE_SILENT_TURN_REMINDER": "0"}}"#,
    )
    .unwrap();
    assert_eq!(warn(None), 0);
}

// --- asking about everything (bnt go) ---

/// A lead turns it on only for its own job, the UI for any; a worker and another job's lead do not. While it is on, next
/// of the banto and status --brief show one line with the scope
#[test]
fn go_off_by_role_and_its_line() {
    let s = Sandbox::seeded();
    let shown = |scope: &str| {
        for args in [&["next"][..], &["status", "--brief", "--no-hc"][..]] {
            let o = run(s.banto().args(args), None);
            let n = o
                .stdout
                .lines()
                .filter(|l| l.starts_with("Asking about everything: ") && l.contains(scope))
                .count();
            assert_eq!(n, usize::from(!scope.is_empty()), "{args:?} {}", o.stdout);
        }
    };
    run(s.lead().args(["go", "off"]), None).fails(3);
    run(
        s.lead().args(["go", "off", "--job", "20261116-other-y"]),
        None,
    )
    .fails(3);
    let mut worker = s.cmd();
    worker
        .env(names::env_var("ROLE"), "worker")
        .env(names::env_var("JOB"), JOB)
        .env(names::env_var("TASK"), "t1");
    run(worker.args(["go", "off", "--job", JOB]), None).fails(3);
    shown("");
    run(s.lead().args(["go", "off", "--job", JOB]), None).ok();
    shown(&format!("job {JOB} since "));
    let mut ui = s.cmd();
    run(s.as_ui(&mut ui).args(["go", "off"]), None).ok();
    shown("all jobs since ");
    let mut ui = s.cmd();
    run(s.as_ui(&mut ui).args(["go", "on", "--said", "x"]), None).fails(3);
}
