//! A write of the ui role is refused when the call comes from below an agent the ledger knows. The agents are real
//! shells: their pid is put in the ledger through the real commands, and they run the real `bnt` below them.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Stdio};

use banto_cli::names;
use common::*;
use serde_json::Value;

/// A pid above Linux's pid_max, so no real process has it.
const OTHER_PID: u32 = 9_000_001;
const SDK_TERM: &str = "term-sdk-1";

const ANSWER: &[&str] = &["ask", "answer", "a1", "--choice", "1=1", "--json"];

/// What an agent's shell runs: the ui call itself.
const DIRECT: &str = r#"BANTO_ROLE=ui "$0" "$@""#;

#[derive(Debug, Clone, Copy)]
enum Agent {
    Lead,
    Banto,
    SdkLead,
    SdkBanto,
}

/// A job with a lead whose agent has not started.
fn with_job() -> Sandbox {
    let s = Sandbox::new();
    s.seed_job(JOB, "active");
    s.bind(JOB, "lead", None, BIND, None);
    s
}

/// Puts the open ask a1 (after [`register`]: a terminal banto that registers withdraws the open asks).
fn seed_ask(s: &Sandbox) {
    run(
        s.dev().args([
            "dev",
            "seed-ask",
            "--job",
            JOB,
            "--question",
            "Q",
            "--option",
            "A",
            "--option",
            "B",
        ]),
        None,
    )
    .ok();
}

/// Puts `pid` in the ledger as the agent `who`, with the command that does it for a real agent.
fn register(s: &Sandbox, who: Agent, pid: u32) {
    let pid = pid.to_string();
    let claim = |role: &str, job: Option<&str>| {
        s.db()
            .execute(
                "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, sock)
                 VALUES ('sid-sdk', ?1, ?2, ?3, 'sdk', 1, '/work', '/no/such.sock')",
                rusqlite::params![SDK_TERM, job, role],
            )
            .unwrap();
        run(
            s.cmd().args([
                "sdk",
                "claim",
                SDK_TERM,
                "--epoch",
                "1",
                "--pid",
                &pid,
                "--cc-version",
                "9.9.9",
            ]),
            None,
        )
        .ok();
    };
    let as_pid = |mut c: Command, args: &[&str], stdin: Option<&str>| {
        c.env(names::env_var(names::DEV), "1")
            .env(names::env_var("DEV_CLAUDE_PID"), &pid);
        run(c.args(args), stdin).ok();
    };
    match who {
        Agent::Lead => as_pid(
            s.lead(),
            &["hook", "session-start"],
            Some(r#"{"session_id":"session-lead","source":"startup"}"#),
        ),
        Agent::Banto => as_pid(s.banto(), &["banto", "register"], None),
        Agent::SdkLead => claim("lead", Some(JOB)),
        Agent::SdkBanto => claim("banto", None),
    }
}

/// Starts a shell that stands for an agent, lets `reg` write its pid in the ledger, then has it run `script` with `$0` =
/// `program` and `args`.
fn below(s: &Sandbox, program: &Path, script: &str, args: &[&str], reg: impl FnOnce(u32)) -> Out {
    let mut c = Command::new("/bin/sh");
    c.env_clear();
    for (k, v) in s.cmd().get_envs() {
        if let Some(v) = v {
            c.env(k, v);
        }
    }
    c.arg("-c")
        .arg(format!("read _; {script}; exit $?"))
        .arg(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().expect("the shell starts");
    reg(child.id());
    write_stdin(&mut child, "go\n");
    let o = child.wait_with_output().unwrap();
    Out {
        code: o.status.code().unwrap(),
        stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

fn bnt() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_bnt"))
}

fn ask_state(s: &Sandbox) -> String {
    s.db()
        .query_row("SELECT state FROM asks WHERE id=1", [], |r| r.get(0))
        .unwrap()
}

/// Exit 3 with the reason, and the ask is still open.
fn assert_answer_refused(s: &Sandbox, o: &Out, what: &str) {
    o.fails(3);
    let v: Value = serde_json::from_str(o.stdout.trim()).expect("JSON");
    assert_eq!(v["reason"], "ui-from-agent", "{what}");
    assert_eq!(ask_state(s), "open", "{what}");
}

#[test]
fn ask_answer_below_an_agent_is_refused() {
    for who in [Agent::Lead, Agent::Banto, Agent::SdkLead, Agent::SdkBanto] {
        let s = with_job();
        let o = below(&s, bnt(), DIRECT, ANSWER, |pid| {
            register(&s, who, pid);
            seed_ask(&s);
        });
        assert_answer_refused(&s, &o, &format!("{who:?}"));
    }
}

/// The hook reads only the text of the agent's command, so it does not see a role set inside a script file
#[test]
fn ask_answer_from_a_script_below_an_agent_is_refused() {
    let s = with_job();
    let script = s.dir.join("answer.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nBANTO_ROLE=ui\nexport BANTO_ROLE\n'{}' \"$@\"\nexit $?\n",
            bnt().display()
        ),
    )
    .unwrap();
    make_executable(&script);
    let o = below(&s, &script, r#""$0" "$@""#, ANSWER, |pid| {
        register(&s, Agent::Lead, pid);
        seed_ask(&s);
    });
    assert_answer_refused(&s, &o, "script");
}

/// A permission prompt that an agent could otherwise allow itself
#[test]
fn perm_answer_below_an_agent_is_refused() {
    let s = with_job();
    let args = ["perm", "answer", "p1", "--hash", "0", "--allow", "--json"];
    let o = below(&s, bnt(), DIRECT, &args, |pid| {
        register(&s, Agent::Lead, pid);
    });
    o.fails(3);
    let v: Value = serde_json::from_str(o.stdout.trim()).expect("JSON");
    assert_eq!(v["reason"], "ui-from-agent");
}

#[test]
fn pause_below_an_agent_is_refused() {
    let s = with_job();
    let o = below(&s, bnt(), DIRECT, &["pause"], |pid| {
        register(&s, Agent::Lead, pid);
    });
    o.fails(3);
    let n: i64 = s
        .db()
        .query_row("SELECT count(*) FROM pause", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn ask_answer_is_written_when_no_agent_is_above_it() {
    let s = with_job();
    register(&s, Agent::Lead, OTHER_PID);
    register(&s, Agent::Banto, OTHER_PID + 1);
    seed_ask(&s);
    below(&s, bnt(), DIRECT, ANSWER, |_| {}).ok();
    assert_eq!(ask_state(&s), "answered");
}

/// The lead's agent died and its row stayed; the system gave its pid to a shell of the user
#[test]
fn ask_answer_is_written_below_a_process_that_got_the_pid_of_a_dead_agent() {
    let s = with_job();
    below(&s, bnt(), DIRECT, ANSWER, |pid| {
        register(&s, Agent::Lead, pid);
        seed_ask(&s);
        s.db()
            .execute("UPDATE events SET at=1 WHERE ev='term'", [])
            .unwrap();
    })
    .ok();
    assert_eq!(ask_state(&s), "answered");
}

/// The ui's bnt, not allowed to start any process (so no ps).
fn ui_without_ps(s: &Sandbox, args: &[&str]) -> Out {
    let mut c = s.cmd();
    c.env(names::env_var("ROLE"), "ui").args(args);
    // SAFETY: setrlimit is async-signal-safe and changes only the child
    unsafe {
        c.pre_exec(|| {
            let none = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            match libc::setrlimit(libc::RLIMIT_NPROC, &raw const none) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            }
        });
    }
    run(&mut c, None)
}

#[test]
fn ui_write_is_refused_when_the_processes_cannot_be_read() {
    let s = with_job();
    register(&s, Agent::Lead, OTHER_PID);
    seed_ask(&s);
    let o = ui_without_ps(&s, ANSWER);
    assert_answer_refused(&s, &o, "no ps");
}

#[test]
fn ui_reads_do_not_need_the_processes() {
    let s = with_job();
    register(&s, Agent::Lead, OTHER_PID);
    for args in [
        &["ask", "list", "--json"][..],
        &["status", "--json", "--no-hc"],
        &["show", JOB, "--json"],
    ] {
        ui_without_ps(&s, args).ok();
    }
}
