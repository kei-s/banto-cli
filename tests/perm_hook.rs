//! `bnt hook permission` and `bnt hook tool-done`: a permission prompt of a role waits for `bnt perm answer`. The inputs are
//! made up in the shape of Claude Code 2.1.346; the agent is a process that only lives, and hc is the fake one.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use banto_cli::names;
use banto_cli::perm::ToldWhy;
use banto_cli::sys::group_alive;
use common::*;
use serde_json::{Value, json};

/// The longest wait for a state (only a failing test waits this long).
const MAX: Duration = Duration::from_secs(20);
const TERM: &str = "bnt-demox-api";
const WORKER_BIND: &str = "bind-api";
const WORKER_SID: &str = "session-api";
const KEY_ON: &str = "[permission]\nui = true\n";

/// The worker `api` of [`JOB`] with the key on. `agent` stands for its Claude Code.
struct Rig {
    s: Sandbox,
    agent: Child,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.end_agent();
    }
}

/// A hook that runs in its own process group.
struct Hook {
    bg: Bg,
    pid: u32,
}

impl Drop for Hook {
    fn drop(&mut self) {
        if let Ok(g) = libc::pid_t::try_from(self.pid)
            && group_alive(self.pid)
        {
            // SAFETY: the group of a child this test started
            unsafe { libc::kill(-g, libc::SIGKILL) };
        }
    }
}

impl Hook {
    fn start(c: &mut Command, input: &Value) -> Hook {
        let bg = Bg::spawn(
            c.args(["hook", "permission"]).process_group(0),
            &input.to_string(),
        );
        let pid = bg.pid();
        Hook { bg, pid }
    }

    fn signal(&self, sig: libc::c_int) {
        // SAFETY: the pid of a child this test started and has not waited for
        unsafe { libc::kill(libc::pid_t::try_from(self.pid).unwrap(), sig) };
    }

    /// What it printed, once it ended by itself with exit 0 and left no process.
    fn end(mut self, s: &Sandbox) -> String {
        let o = self.bg.wait_for(MAX).expect("the hook ends");
        o.ok();
        assert!(
            s.wait_until(MAX, || !group_alive(self.pid)),
            "a child of the hook is left"
        );
        o.stdout.trim().to_string()
    }
}

fn input(command: &str) -> Value {
    json!({
        "session_id": WORKER_SID, "cwd": "/work", "permission_mode": "auto",
        "hook_event_name": "PermissionRequest", "tool_name": "Bash",
        "tool_input": {"command": command, "description": "does it"}, "permission_suggestions": [],
    })
}

/// The same for a call of a subagent.
fn of_child(mut v: Value) -> Value {
    v["agent_id"] = json!("a0001");
    v["agent_type"] = json!("general-purpose");
    v
}

fn allow() -> String {
    json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": {"behavior": "allow"}}})
        .to_string()
}

/// The message of a printed deny.
fn denied(out: &str) -> String {
    let v: Value = serde_json::from_str(out).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    let d = &v["hookSpecificOutput"]["decision"];
    assert_eq!(
        v["hookSpecificOutput"]["hookEventName"],
        "PermissionRequest"
    );
    assert_eq!(d["behavior"], "deny", "{out}");
    d["message"].as_str().unwrap().to_string()
}

impl Rig {
    fn new() -> Rig {
        let s = Sandbox::seeded();
        s.hc();
        std::fs::write(s.dir.join("hc-events.live"), "").unwrap();
        s.set_status(TERM, "working");
        s.bind(JOB, "worker", Some("api"), WORKER_BIND, Some(WORKER_SID));
        // the Bash of a scratch job is an allowlist of reads
        s.db().execute("UPDATE jobs SET kind='repo'", []).unwrap();
        s.write_config(KEY_ON);
        let agent = Command::new("/bin/cat")
            .env_clear()
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        set_term_pid(&s, TERM, agent.id());
        Rig { s, agent }
    }

    fn end_agent(&mut self) {
        drop(self.agent.stdin.take());
        self.agent.wait().unwrap();
    }

    /// A `bnt` in the environment of the worker's hooks.
    fn worker(&self) -> Command {
        let mut c = self.s.worker("api", WORKER_BIND, WORKER_SID);
        c.env("CLAUDE_PID", self.agent.id().to_string())
            .env("HC_TERMINAL_ID", TERM);
        self.s.with_hc(&mut c);
        c
    }

    /// Starts the hook with more variables and waits for its row.
    fn ask_with(&self, input: &Value, env: &[(&str, &str)]) -> (Hook, i64) {
        let before = self.rows();
        let mut c = self.worker();
        c.envs(env.iter().map(|(k, v)| (names::env_var(k), v)));
        let h = Hook::start(&mut c, input);
        assert!(
            self.s.wait_until(MAX, || self.rows() > before),
            "no row: {:?}",
            self.incidents()
        );
        let id = self
            .s
            .db()
            .query_row("SELECT max(id) FROM perms", [], |r| r.get(0))
            .unwrap();
        (h, id)
    }

    fn ask(&self, input: &Value) -> (Hook, i64) {
        self.ask_with(input, &[])
    }

    fn rows(&self) -> i64 {
        self.s
            .db()
            .query_row("SELECT count(*) FROM perms", [], |r| r.get(0))
            .unwrap()
    }

    fn incidents(&self) -> Vec<String> {
        let db = self.s.db();
        let mut st = db
            .prepare("SELECT data FROM events WHERE ev='incident'")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn col<T: rusqlite::types::FromSql>(&self, id: i64, c: &str) -> T {
        self.s
            .db()
            .query_row(&format!("SELECT {c} FROM perms WHERE id=?1"), [id], |r| {
                r.get(0)
            })
            .unwrap()
    }

    /// `state`, or `closed_why` of a closed row.
    fn state(&self, id: i64) -> String {
        self.col(id, "coalesce(closed_why, state)")
    }

    /// The screen's `bnt perm answer`; its JSON.
    fn answer(&self, id: i64, how: &str, reason: Option<&str>) -> Value {
        let hash: String = self.col(id, "hash");
        let mut c = self.s.cmd();
        self.s.as_ui(&mut c).args([
            "perm",
            "answer",
            &format!("p{id}"),
            "--json",
            "--hash",
            &hash,
            how,
        ]);
        let o = run(&mut c, reason);
        serde_json::from_str(o.ok().stdout.trim()).unwrap()
    }

    /// A short hook of the worker (one that waits by mistake ends at once).
    fn run_hook(&self, name: &str, input: &Value) -> Out {
        let o = run(
            self.worker()
                .env(names::env_var(names::PERM_MAX_MS), "1")
                .args(["hook", name]),
            Some(&input.to_string()),
        );
        o.ok();
        o
    }

    /// The hook of a tool that ended, for the call of `input`.
    fn tool_done(&self, input: &Value) {
        let mut v = input.clone();
        v["hook_event_name"] = json!("PostToolUse");
        v["tool_response"] = json!({"stdout": "x".repeat(2 << 20)});
        v["tool_use_id"] = json!("toolu_1");
        assert_eq!(self.run_hook("tool-done", &v).stdout, "");
    }

    fn turn_end(&self, hook: &str) {
        self.run_hook(
            hook,
            &json!({"session_id": WORKER_SID, "stop_hook_active": false, "prompt": "go on"}),
        );
    }

    /// Lines of `hc events`: the states of the worker's terminal.
    fn push(&self, states: &[&str]) {
        let mut lines = vec![hc_created("t9", TERM, json!({"state": states[0]}))];
        lines.extend(
            states[1..]
                .iter()
                .map(|s| hc_event("t9", "status", json!({"status": {"state": s}}))),
        );
        swap_in(
            &self.s.dir,
            "hc-events.push",
            &format!("{}\n", lines.join("\n")),
        );
        assert!(
            self.s
                .wait_until(MAX, || !self.s.dir.join("hc-events.push").exists()),
            "nobody listens to hc"
        );
    }

    fn open_perms(&self) -> Value {
        let o = run(self.s.cmd().args(["status", "--json", "--no-hc"]), None);
        serde_json::from_str::<Value>(o.ok().stdout.trim()).unwrap()["open_perms"].clone()
    }

    fn files_of(&self, id: i64) -> usize {
        std::fs::read_dir(self.s.root().join(names::PERMS_DIR))
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_str().unwrap().starts_with(&format!("p{id}."))
            })
            .count()
    }
}

#[test]
fn an_answer_on_the_screen_is_given_to_the_agent() {
    let r = Rig::new();
    let reason = "use the staging key";
    for (how, text, want, state) in [
        ("--allow", None, None, "allowed"),
        ("--deny", Some(reason), Some(reason), "denied"),
        (
            "--deny",
            None,
            Some("The user denied this permission request."),
            "denied",
        ),
    ] {
        let (h, id) = r.ask(&input("touch a"));
        let shown = &r.open_perms()[0];
        assert_eq!(
            (&shown["id"], &shown["role"], &shown["term"]),
            (&json!(id), &json!("worker:api"), &json!(TERM))
        );
        let v = r.answer(id, how, text);
        assert_eq!(v["delivered"], true, "{v}");
        let out = h.end(&r.s);
        match want {
            None => assert_eq!(out, allow()),
            Some(m) => assert_eq!(denied(&out), m),
        }
        assert_eq!(r.state(id), state);
        assert_eq!(r.files_of(id), 0);
    }
    assert_eq!(r.open_perms(), json!([]));
}

/// With an input that the checks of bnt deny, so that a case that goes one step too far prints something
#[test]
fn it_prints_nothing_and_makes_no_row_when_the_terminal_keeps_the_prompt() {
    let r = Rig::new();
    let push = input("git push origin main");
    let tool = |name: &str| {
        let mut v = push.clone();
        v["tool_name"] = json!(name);
        v
    };
    let mut big = push.clone();
    big["tool_input"]["content"] = json!("a".repeat(1 << 20));
    let mut no_tool = push.clone();
    no_tool.as_object_mut().unwrap().remove("tool_input");
    let mut other_session = push.clone();
    other_session["session_id"] = json!("session-other");
    let agent = r.agent.id().to_string();
    type Case<'a> = (&'a str, String, Vec<(&'a str, &'a str)>);
    let cases: Vec<Case> = vec![
        (
            "the key is off",
            push.to_string(),
            vec![(names::PERMISSION_UI, "0")],
        ),
        (
            "an Agent SDK conversation",
            push.to_string(),
            vec![(names::SURFACE, "sdk")],
        ),
        (
            "codex",
            push.to_string(),
            vec![
                (names::AGENT, "codex"),
                // it is bound by its pid
                (names::DEV, "1"),
                ("DEV_CLAUDE_PID", &agent),
            ],
        ),
        ("no role", push.to_string(), vec![("ROLE", "")]),
        ("not the bound session", other_session.to_string(), vec![]),
        ("a question", tool("AskUserQuestion").to_string(), vec![]),
        ("a plan", tool("ExitPlanMode").to_string(), vec![]),
        ("over 1 MB", big.to_string(), vec![]),
        ("not JSON", "{".into(), vec![]),
        ("no tool input", no_tool.to_string(), vec![]),
    ];
    let quiet = |what: &str, body: &str, env: &[(&str, &str)]| {
        let mut c = r.worker();
        c.env(names::env_var(names::PERM_MAX_MS), "1")
            .envs(env.iter().map(|(k, v)| (names::env_var(k), v)));
        let o = run(c.args(["hook", "permission"]), Some(body));
        assert_eq!((o.code, o.stdout.as_str()), (0, ""), "{what}");
    };
    for (what, body, env) in &cases {
        quiet(what, body, env);
    }
    for state in ["held", "done"] {
        r.s.db()
            .execute("UPDATE jobs SET state=?1", [state])
            .unwrap();
        quiet(state, &push.to_string(), &[]);
    }
    assert_eq!(r.rows(), 0);
    let db = r.s.root().join(names::DB_FILE);
    std::fs::write(&db, "not a ledger").unwrap();
    quiet("a broken ledger", &push.to_string(), &[]);
}

#[test]
fn a_check_of_bnt_denies_before_the_user_is_asked() {
    let r = Rig::new();
    let o = r.run_hook("permission", &input("git push origin main"));
    assert!(denied(&o.stdout).contains("git push"), "{}", o.stdout);
    assert_eq!(r.rows(), 0);
}

#[test]
fn a_check_of_bnt_wins_over_the_allow_of_the_user() {
    let r = Rig::new();
    let (h, id) = r.ask(&input("deploy now"));
    let rule = "[[guard]]\ntools = [\"Bash\"]\nmatch = [\"deploy *\"]\ncategory = \"billing\"\n";
    r.s.write_config(&format!("{KEY_ON}\n{rule}"));
    let v = r.answer(id, "--allow", None);
    assert_eq!(v["delivered"], false, "{v}");
    let out = h.end(&r.s);
    assert!(denied(&out).contains("billing"), "{out}");
    assert_eq!(r.state(id), "gate");
}

/// What ends the wait without an answer: nothing is printed
#[test]
fn the_wait_ends_without_an_answer() {
    type End = fn(&mut Rig, &Hook);
    let ends: [(&str, End); 6] = [
        ("hook-gone", |_, h| h.signal(libc::SIGTERM)),
        ("agent-gone", |r, _| r.end_agent()),
        ("job-ended", |r, _| {
            r.s.db()
                .execute("UPDATE jobs SET state='held'", [])
                .unwrap();
        }),
        ("switched-off", |r, _| {
            r.s.write_config("[permission]\nui = false\n");
        }),
        ("turn-ended", |r, _| r.turn_end("stop")),
        ("turn-ended", |r, _| r.turn_end("user-prompt")),
    ];
    for (why, end) in ends {
        let mut r = Rig::new();
        let (h, id) = r.ask(&input("touch a"));
        end(&mut r, &h);
        assert_eq!(h.end(&r.s), "", "{why}");
        assert_eq!(r.state(id), why);
        assert_eq!(r.files_of(id), 0, "{why}");
    }
    let r = Rig::new();
    let (h, id) = r.ask_with(&input("touch a"), &[(names::PERM_MAX_MS, "300")]);
    assert_eq!(h.end(&r.s), "");
    assert_eq!(r.state(id), "timeout");
}

#[test]
fn a_killed_hook_leaves_no_open_prompt() {
    let r = Rig::new();
    let (mut h, id) = r.ask(&input("touch a"));
    h.signal(libc::SIGKILL);
    h.bg.wait_for(MAX).expect("it ends");
    assert_eq!(r.open_perms(), json!([]));
    // the next prompt cleans up
    let (_next, _) = r.ask(&input("touch b"));
    assert_eq!(r.state(id), "hook-gone");
    assert_eq!(r.files_of(id), 0);
}

#[test]
fn an_answer_in_the_terminal_closes_the_prompt() {
    let r = Rig::new();
    let (h, id) = r.ask(&input("touch a"));
    // not blocked before it was seen blocked says nothing
    r.push(&["working", "idle", "blocked"]);
    r.push(&["blocked", "working"]);
    assert_eq!(h.end(&r.s), "");
    assert_eq!(r.state(id), "terminal");
}

/// hc's line did not come, so the last look before the answer finds it
#[test]
fn an_answer_after_the_one_in_the_terminal_is_not_given() {
    let r = Rig::new();
    let (h, id) = r.ask(&input("touch a"));
    r.s.set_status(TERM, "blocked");
    r.push(&["blocked"]);
    // the screen is read after the line was: the hook has heard it by then
    assert!(
        r.s.wait_until(MAX, || r.s.hc_calls().iter().any(|c| c.starts_with("read"))),
        "the screen is not read"
    );
    r.s.set_status(TERM, "working");
    let v = r.answer(id, "--allow", None);
    assert_eq!(v["delivered"], false, "{v}");
    assert_eq!(h.end(&r.s), "");
    assert_eq!(r.state(id), "terminal");
}

/// hc and the turn of the main conversation say nothing about the prompt of a subagent, and a PreToolUse about none
#[test]
fn the_prompt_of_a_subagent_waits_on() {
    let r = Rig::new();
    let (main, first) = r.ask(&input("touch a"));
    let (child, id) = r.ask(&of_child(input("touch a")));
    r.run_hook("pre-tool", &input("touch c"));
    r.push(&["blocked", "working"]);
    assert_eq!(main.end(&r.s), "");
    r.turn_end("stop");
    r.turn_end("user-prompt");
    assert_eq!(
        (r.state(first), r.state(id)),
        ("terminal".into(), "open".into())
    );
    r.answer(id, "--allow", None);
    assert_eq!(child.end(&r.s), allow());
    assert_eq!(r.col::<String>(id, "agent_id"), "a0001");
}

#[test]
fn of_two_prompts_the_later_can_be_answered_first() {
    let r = Rig::new();
    let (a, first) = r.ask(&input("touch a"));
    let (b, second) = r.ask(&input("touch b"));
    r.answer(second, "--deny", Some("not b"));
    assert_eq!(denied(&b.end(&r.s)), "not b");
    assert_eq!(r.state(first), "open");
    r.answer(first, "--allow", None);
    assert_eq!(a.end(&r.s), allow());
}

#[test]
fn a_tool_that_ended_settles_one_prompt() {
    let r = Rig::new();
    let call = input("touch a");
    let events = || -> i64 {
        r.s.db()
            .query_row("SELECT count(*) FROM events", [], |r| r.get(0))
            .unwrap()
    };
    let (a, first) = r.ask(&call);
    let (b, second) = r.ask(&call);
    let before = events();
    r.tool_done(&input("touch b"));
    r.tool_done(&of_child(call.clone()));
    assert_eq!(events(), before);
    r.tool_done(&call);
    assert_eq!(a.end(&r.s), "");
    assert_eq!(
        (r.state(first), r.state(second)),
        ("terminal".into(), "open".into())
    );

    r.answer(second, "--allow", None);
    assert_eq!(b.end(&r.s), allow());
    let ran = |id: i64| r.col::<Option<i64>>(id, "ran_at").is_some();
    assert_eq!((ran(first), ran(second)), (true, false));
    r.tool_done(&call);
    assert!(ran(second));
}

/// The user may say yes in the terminal just as the deny goes out, so the end of a tool never closes the next prompt
/// while the denied one could be the one that ran
#[test]
fn a_tool_that_ran_is_the_denied_one_before_one_that_waits() {
    let r = Rig::new();
    let call = input("touch a");
    let (a, denied) = r.ask(&call);
    r.answer(denied, "--deny", None);
    a.end(&r.s);
    let (b, next) = r.ask(&call);
    r.tool_done(&call);
    assert!(r.col::<Option<i64>>(denied, "ran_at").is_some());
    assert_eq!(
        (r.state(denied), r.state(next)),
        ("denied".into(), "open".into())
    );
    r.answer(next, "--allow", None);
    assert_eq!(b.end(&r.s), allow());
}

/// The first prompt is over in the terminal, its tool runs, and the same call asks again before the hook of that tool
/// comes: the second prompt waits on
fn late_end_of_a_tool(why: &str, end: fn(&Rig, &Hook, i64)) {
    let call = input("touch a");
    let r = Rig::new();
    let (mut a, first) = r.ask(&call);
    end(&r, &a, first);
    a.bg.wait_for(MAX).expect("it ends");
    let (b, second) = r.ask(&call);
    assert_eq!(r.state(first), why);
    r.tool_done(&call);
    assert_eq!(
        (r.state(first), r.state(second)),
        (why.into(), "open".into())
    );
    assert!(r.col::<Option<i64>>(first, "ran_at").is_some());
    r.answer(second, "--allow", None);
    assert_eq!(b.end(&r.s), allow());
}

#[test]
fn a_late_end_of_a_tool_after_an_undelivered_answer_leaves_the_next_prompt() {
    late_end_of_a_tool("undelivered", |r, hook, id| {
        // the answer comes when the hook can take it no more; the next prompt closes the row
        hook.signal(libc::SIGSTOP);
        r.answer(id, "--allow", None);
        hook.signal(libc::SIGKILL);
    });
}

#[test]
fn a_late_end_of_a_tool_after_a_yes_in_the_terminal_leaves_the_next_prompt() {
    late_end_of_a_tool("terminal", |r, _, _| r.push(&["blocked", "working"]));
}

const MIN_MS: i64 = 60_000;

impl Rig {
    /// The `why` of every notice of a prompt to the banto, and the bodies of the worker's unread waking infos.
    fn told(&self) -> (Vec<String>, Vec<String>) {
        let db = self.s.db();
        let list = |sql: &str| -> Vec<String> {
            let mut st = db.prepare(sql).unwrap();
            st.query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        (
            list("SELECT data->>'why' FROM events WHERE ev='perm-tell' ORDER BY seq"),
            list(
                "SELECT body FROM messages WHERE sender='worker:api' AND recipient='banto' AND kind='info' ORDER BY id",
            ),
        )
    }

    /// The screen read the status `ago` ms ago (negative: it goes on reading).
    fn screen_read(&self, ago: i64) {
        let at = banto_cli::timefmt::now_ms() - ago;
        swap_in(&self.s.root(), names::UI_SEEN_FILE, &format!("{at}\n"));
    }

    /// Makes the prompt `ms` older.
    fn age(&self, id: i64, ms: i64) {
        self.s
            .db()
            .execute("UPDATE perms SET at=at-?2 WHERE id=?1", [id, ms])
            .unwrap();
    }

    /// Waits for the one notice; its reason, its text and how old the prompt was.
    fn wait_told(&self, id: i64) -> (String, String, i64) {
        let told = || self.col::<Option<i64>>(id, "told_at");
        assert!(self.s.wait_until(MAX, || told().is_some()), "not told");
        let (why, body) = self.told();
        assert_eq!((why.len(), body.len()), (1, 1), "{why:?} {body:?}");
        let age = self.col::<i64>(id, "told_at - at");
        (why[0].clone(), body[0].clone(), age)
    }

    /// The Notification hook of the worker's Claude Code.
    fn notify(&self) {
        self.run_hook(
            names::HOOK_NOTIFICATION,
            &json!({
                "session_id": WORKER_SID, "hook_event_name": "Notification",
                "notification_type": "permission_prompt", "message": "needs your permission",
            }),
        );
    }

    /// A prompt whose hook was killed, and the terminal still waits.
    fn killed(&self, input: &Value) -> i64 {
        let (mut h, id) = self.ask(input);
        h.signal(libc::SIGKILL);
        h.bg.wait_for(MAX).expect("it ends");
        id
    }

    /// The watcher of the banto, which looks each 100 ms.
    fn watch(&self) -> Bg {
        let mut c = self.s.cmd();
        self.s.with_hc(&mut c);
        c.env("HC_TERMINAL_ID", BANTO_TERM)
            .env(names::env_var("WATCH_SETTLE_MS"), "100")
            .env(names::env_var("WATCH_POLL_MS"), "100")
            .env(names::env_var("WATCH_TICK_MS"), "100")
            .args(["hook", "watch"]);
        let stop = json!({"session_id": BANTO_SID, "hook_event_name": "Stop"});
        Bg::spawn(&mut c, &stop.to_string())
    }
}

#[test]
fn the_banto_is_told_once_when_nobody_looks_at_the_screen() {
    let r = Rig::new();
    r.screen_read(5 * MIN_MS);
    let (h, id) = r.ask(&input("touch secret-file"));
    r.age(id, 5_000);
    let (why, body, age) = r.wait_told(id);
    assert_eq!(why, "unseen");
    assert!((6_000..MIN_MS).contains(&age), "{age}");
    for part in ["worker:api", JOB, &format!("p{id}"), TERM] {
        assert!(body.contains(part), "{part}: {body}");
    }
    assert!(!body.contains("secret-file"), "{body}");
    assert!(!body.contains("may not show"), "{body}");
    // the screen opens again, the prompt gets old, and the wait ends without an answer
    r.screen_read(-60 * MIN_MS);
    r.age(id, 10 * MIN_MS);
    r.notify();
    r.s.write_config("[permission]\nui = false\n");
    h.end(&r.s);
    r.notify();
    assert_eq!(r.told().1.len(), 1);
}

#[test]
fn the_banto_is_told_when_the_screen_stops_reading() {
    let r = Rig::new();
    r.screen_read(29_000);
    let read: i64 = std::fs::read_to_string(r.s.root().join(names::UI_SEEN_FILE))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let (_h, id) = r.ask(&input("touch a"));
    r.age(id, MIN_MS);
    assert_eq!(r.wait_told(id).0, "unseen");
    let away = r.col::<i64>(id, "told_at") - read;
    assert!(away > 30_000, "{away}");
}

#[test]
fn the_banto_is_told_late_while_the_screen_reads() {
    for (left, limit, want) in [
        (None, 5 * MIN_MS, "unanswered"),
        (Some(10 * MIN_MS), 30_000, "countdown"),
    ] {
        let r = Rig::new();
        r.screen_read(-60 * MIN_MS);
        let (_h, id) = r.ask(&input("touch a"));
        let deadline = left.map(|l| banto_cli::timefmt::now_ms() + l);
        r.s.db()
            .execute(
                "UPDATE perms SET at=at-?2, deadline_at=?3 WHERE id=?1",
                rusqlite::params![id, limit - 1_000, deadline],
            )
            .unwrap();
        let (why, _, age) = r.wait_told(id);
        assert_eq!(why, want);
        assert!((limit..limit + MIN_MS).contains(&age), "{want}: {age}");
    }
}

#[test]
fn the_banto_is_told_when_the_wait_ends_and_the_terminal_still_waits() {
    let off = |r: &Rig| {
        r.s.write_config("[permission]\nui = false\n");
    };
    type End = fn(&Rig);
    let ends: [(&str, End); 2] = [("600000", off), ("300", |_| {})];
    for (max, end) in ends {
        let r = Rig::new();
        r.screen_read(-60 * MIN_MS);
        let (h, id) = r.ask_with(&of_child(input("touch a")), &[(names::PERM_MAX_MS, max)]);
        end(&r);
        h.end(&r.s);
        let (why, body, _) = r.wait_told(id);
        assert_eq!(why, "ended");
        // a subagent asked
        assert!(body.contains("may not show the prompt"), "{body}");
    }
}

#[test]
fn an_answered_prompt_is_not_told() {
    let r = Rig::new();
    r.screen_read(-60 * MIN_MS);
    let (h, id) = r.ask(&input("touch a"));
    r.answer(id, "--allow", None);
    assert_eq!(h.end(&r.s), allow());
    let mut l = banto_cli::ledger::Ledger::open(&r.s.root()).unwrap();
    for why in [
        ToldWhy::Unseen,
        ToldWhy::Unanswered,
        ToldWhy::Countdown,
        ToldWhy::Ended,
        ToldWhy::Killed,
        ToldWhy::Notified,
    ] {
        let told = l
            .write_quiet(|tx| banto_cli::permnotice::tell(tx, id, why))
            .unwrap();
        assert_eq!(told, None, "{why:?}");
    }
}

/// The hook was killed before it told: the watcher tells once, when hc says that the terminal waits for a permission. hc
/// cannot say it of a subagent's prompt
#[test]
fn the_watcher_tells_of_a_killed_hook() {
    let r = Rig::new();
    r.killed(&of_child(input("touch a")));
    let id = r.killed(&input("touch b"));
    r.s.set_status(TERM, "question");
    let mut w = r.watch();
    r.s.assert_watch_stays_quiet(&mut w, "a question");
    r.s.set_status(TERM, "blocked");
    let o = w.wait_for(MAX).expect("the watcher wakes the banto");
    assert_eq!(o.code, 2, "{}", o.stderr);
    let (why, body, _) = r.wait_told(id);
    assert_eq!(why, "killed");
    assert!(body.contains(&format!("p{id}")), "{body}");
    r.notify();
    assert_eq!(r.told().1.len(), 1);
}

/// The cleaner that other commands run closes the row and tells nobody
#[test]
fn the_watcher_tells_of_a_row_that_another_command_closed() {
    let r = Rig::new();
    let id = r.killed(&input("touch a"));
    let mut l = banto_cli::ledger::Ledger::open(&r.s.root()).unwrap();
    banto_cli::perm::clean(&mut l).unwrap();
    assert_eq!(r.state(id), "hook-gone");
    r.s.set_status(TERM, "blocked");
    r.watch()
        .wait_for(MAX)
        .expect("the watcher wakes the banto");
    assert_eq!(r.wait_told(id).0, "killed");
}

/// The user refused prompts in the terminal, and the next one keeps the terminal blocked
#[test]
fn refused_prompts_give_one_notice() {
    let r = Rig::new();
    r.screen_read(-60 * MIN_MS);
    let mut refused = Vec::new();
    for call in ["touch a", "touch b", "touch c"] {
        let (h, id) = r.ask(&input(call));
        h.signal(libc::SIGTERM);
        h.end(&r.s);
        assert_eq!(r.state(id), "hook-gone");
        refused.push(id);
    }
    let (_h, waiting) = r.ask(&input("touch d"));
    r.s.set_status(TERM, "blocked");
    r.watch()
        .wait_for(MAX)
        .expect("the watcher wakes the banto");
    let (_, body, _) = r.wait_told(refused[2]);
    assert!(body.contains(&format!("p{}", refused[2])), "{body}");
    r.s.db()
        .execute("UPDATE messages SET read_at=1", [])
        .unwrap();
    r.s.assert_watch_stays_quiet(&mut r.watch(), "told before");
    assert_eq!(r.told().0, ["killed"]);
    assert_eq!(r.col::<Option<i64>>(waiting, "told_at"), None);
}

#[test]
fn the_watcher_tells_of_each_terminal() {
    let r = Rig::new();
    r.killed(&input("touch a"));
    let mut hook = Sandbox::hook_process();
    r.s.open_prompt(&banto_cli::context::Role::Lead, LEAD_TERM, hook.id());
    drop(hook.stdin.take());
    hook.wait().unwrap();
    r.s.set_status(TERM, "blocked");
    r.s.set_status(LEAD_TERM, "blocked");
    r.watch()
        .wait_for(MAX)
        .expect("the watcher wakes the banto");
    assert_eq!(r.told().0, ["killed", "killed"]);
}

#[test]
fn a_notification_covers_every_prompt_whose_hook_went() {
    let r = Rig::new();
    for call in ["touch a", "touch b"] {
        r.killed(&input(call));
    }
    r.notify();
    r.s.set_status(TERM, "blocked");
    r.s.db()
        .execute("UPDATE messages SET read_at=1", [])
        .unwrap();
    r.s.assert_watch_stays_quiet(&mut r.watch(), "told before");
    assert_eq!(r.told().0, ["notification"]);
}

#[test]
fn a_notification_gives_way_to_a_waiting_hook() {
    let r = Rig::new();
    r.screen_read(-60 * MIN_MS);
    let (h, id) = r.ask(&input("touch a"));
    r.notify();
    assert_eq!(r.told().1, Vec::<String>::new());
    drop(h);
    // its hook is gone: the notification tells, and the watcher does not tell again
    r.notify();
    assert_eq!(r.wait_told(id).0, "notification");
    r.s.set_status(TERM, "blocked");
    r.s.db()
        .execute("UPDATE messages SET read_at=1", [])
        .unwrap();
    r.s.assert_watch_stays_quiet(&mut r.watch(), "told before");
    assert_eq!(r.told().1.len(), 1);
}

/// No transaction stays open while the hook waits: a checkpoint that needs the ledger for itself gets it
#[test]
fn a_waiting_hook_does_not_hold_the_ledger() {
    let r = Rig::new();
    let (_h, _) = r.ask(&input("touch a"));
    for _ in 0..3 {
        run(r.s.banto().args(["post", "request", JOB]), Some("more")).ok();
        let busy: i64 =
            r.s.db()
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
                .unwrap();
        assert_eq!(busy, 0);
    }
}

fn screen(below: &str) -> String {
    format!(
        "────────\n Bash command\n╌╌╌╌\n rmdir /work/x\n╌╌╌╌\n\n{below}\n Do you want to proceed?\n ❯ 1. Yes\n"
    )
}

fn countdown(left: &str) -> String {
    screen(&format!(
        " │ Dangerous rmdir secret-screen\n ⚠ Claude Code will automatically block this request in {left}, to avoid holding up an unattended session"
    ))
}

#[test]
fn a_countdown_on_the_screen_gives_the_deadline() {
    let r = Rig::new();
    r.s.set_screen(TERM, &countdown("1:32"));
    let (h, id) = r.ask_with(&input("rmdir /work/x"), &[(names::PERM_SCREEN_MS, "100")]);
    let deadline = || r.col::<Option<i64>>(id, "deadline_at");
    assert!(r.s.wait_until(MAX, || deadline().is_some()), "no deadline");
    let at: i64 = r.col(id, "at");
    // read within the wait of this test
    let left = deadline().unwrap() - at;
    assert!((92_000..92_000 + 20_000).contains(&left), "{left}");
    let o = run(r.s.cmd().args(["show", &format!("p{id}"), "--json"]), None);
    let v: Value = serde_json::from_str(o.ok().stdout.trim()).unwrap();
    assert_eq!(v["perm"]["screen"], "Dangerous rmdir secret-screen");
    for f in [
        names::DB_FILE.to_string(),
        format!("{}-wal", names::DB_FILE),
    ] {
        let text = std::fs::read(r.s.root().join(&f)).unwrap();
        assert!(
            !String::from_utf8_lossy(&text).contains("secret-screen"),
            "{f}"
        );
    }
    // a key in the terminal stops the countdown
    r.s.set_screen(TERM, &screen(" │ Dangerous rmdir secret-screen"));
    assert!(
        r.s.wait_until(MAX, || deadline().is_none()),
        "the deadline stays"
    );
    r.answer(id, "--allow", None);
    assert_eq!(h.end(&r.s), allow());
}

#[test]
fn a_countdown_that_ran_out_is_not_an_answer_in_the_terminal() {
    let r = Rig::new();
    r.s.set_screen(TERM, &countdown("0:00"));
    let (h, id) = r.ask(&input("rmdir /work/x"));
    let deadline = || r.col::<Option<i64>>(id, "deadline_at").is_some();
    assert!(r.s.wait_until(MAX, deadline), "no deadline");
    r.push(&["blocked", "working"]);
    assert_eq!(h.end(&r.s), "");
    assert_eq!(r.state(id), "auto-denied");
}
