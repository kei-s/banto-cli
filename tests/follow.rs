//! `bnt status --json --follow` (src/follow.rs): what gives a new status line, what does not, and how the stream ends.
//! A test waits for a line, never for a fixed time. The follow runs in its own process group, and a test of an end checks
//! that nothing of the group is left.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::{BufRead as _, BufReader};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use banto_cli::context::Role;
use banto_cli::ledger::Ledger;
use banto_cli::sys::group_alive;
use banto_cli::timefmt::now_ms;
use banto_cli::{names, perm};
use common::*;
use serde_json::{Value, json};

/// The longest wait for a line or an end (only a failing test waits this long).
const MAX: Duration = Duration::from_secs(20);
const MIN_MS: i64 = 60 * 1000;
/// The default of `[limits] answer_wait_min`, in ms.
const ANSWER_WAIT_MS: i64 = 240 * MIN_MS;

/// A running follow and its lines.
struct Follow {
    child: Child,
    lines: Receiver<Value>,
    /// the reader closes the pipe after its next line
    close: Arc<AtomicBool>,
}

impl Follow {
    /// Starts `c` (a `bnt` of a [`Sandbox`]) with `status --json --follow` and `args`. `times`: the env suffixes of the
    /// times to shorten. The tick, the full build and the heartbeat are far away when they are not given, so a line comes
    /// only from what the test does (a ledger write must wake the follow by itself).
    fn start(c: &mut Command, args: &[&str], times: &[(&str, u64)]) -> Follow {
        c.args(["status", "--json", "--follow"]).args(args);
        c.env(names::env_var(names::FOLLOW_FULL_MS_VAR), "600000")
            .env(names::env_var(names::FOLLOW_HEARTBEAT_MS_VAR), "600000")
            .env(names::env_var(names::FOLLOW_TICK_MS_VAR), "600000");
        for (k, ms) in times {
            c.env(names::env_var(k), ms.to_string());
        }
        let mut child = c
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = channel();
        let close = Arc::new(AtomicBool::new(false));
        let closed = close.clone();
        std::thread::spawn(move || {
            let mut line = String::new();
            while out.read_line(&mut line).is_ok_and(|n| n > 0) {
                let v = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
                if closed.load(Ordering::SeqCst) || tx.send(v).is_err() {
                    return;
                }
                line.clear();
            }
        });
        Follow {
            child,
            lines,
            close,
        }
    }

    /// The next line.
    fn line(&self) -> Value {
        self.lines.recv_timeout(MAX).expect("the follow prints")
    }

    /// The next status line for which `f` holds.
    fn status(&self, f: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let v = self.line();
            assert!(start.elapsed() < MAX, "no such status line; now {v}");
            if v["stream"] == "status" && f(&v) {
                return v;
            }
        }
    }

    /// Waits until the follow ends by itself, and returns its exit code. Nothing of its group is left.
    fn end(mut self, s: &Sandbox) -> Option<i32> {
        let mut status = None;
        assert!(
            s.wait_until(MAX, || {
                status = self.child.try_wait().unwrap();
                status.is_some()
            }),
            "the follow does not end"
        );
        let group = self.child.id();
        assert!(
            s.wait_until(MAX, || !group_alive(group)),
            "a child of the follow is left"
        );
        status.unwrap().code()
    }
}

impl Drop for Follow {
    fn drop(&mut self) {
        // SAFETY: signals only the group of the follow that this test started
        unsafe { libc::kill(-self.child.id().cast_signed(), libc::SIGKILL) };
        let _ = self.child.wait();
    }
}

/// The screen's command (role ui).
fn ui(s: &Sandbox) -> Command {
    let mut c = s.cmd();
    c.env(names::env_var("ROLE"), banto_cli::context::UI);
    c
}

/// An Agent SDK conversation of the lead whose host is the process `pid`.
fn add_conv(s: &Sandbox, pid: u32) {
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, owner_pid, state, state_at)
             VALUES ('sid-conv', 'term-conv', ?1, 'lead', 'sdk', 1, '/work', ?2, 'idle', 1)",
            rusqlite::params![JOB, pid],
        )
        .unwrap();
}

fn conv(v: &Value) -> &Value {
    &v["convs"][0]
}

fn alarm<'a>(v: &'a Value, kind: &str) -> Option<&'a Value> {
    let alarms = v["alarms"].as_array().unwrap();
    alarms.iter().find(|a| a["kind"] == kind)
}

/// A question to the banto posted at `at`.
fn add_question(s: &Sandbox, at: i64) {
    s.insert_message_at("question", "lead", "banto", "which?", at);
}

/// Puts a reservation of a VERIFY slot into the queue, in the file form of `src/slotq.rs`.
fn reserve_slot(s: &Sandbox) {
    let d = s
        .root()
        .join(names::LOCKS_DIR)
        .join(names::VERIFY_QUEUE_DIR);
    std::fs::create_dir_all(&d).unwrap();
    let e = json!({"key": "j/t (verify)", "kind": "verify", "pid": 1, "since_ms": 1,
        "reserved_until": now_ms() + 10 * MIN_MS});
    swap_in(&d, "1", &e.to_string());
}

#[test]
fn follow_needs_json() {
    let s = Sandbox::seeded();
    run(s.cmd().args(["status", "--follow"]), None).fails(2);
}

/// The first line is the whole `status --json` of the same role and options, with the key `stream`
#[test]
fn first_line_is_the_status() {
    let s = Sandbox::seeded();
    s.seed_job("20261117-other-x", "active");
    s.insert_message("info", "lead", "banto", "a note");
    let args = ["--all", "--done-since", "5", "--with-body", "--no-hc"];
    let f = Follow::start(&mut s.lead(), &args, &[]);
    let mut first = f.line();
    let o = run(s.lead().args(["status", "--json"]).args(args), None);
    let mut once: Value = serde_json::from_str(&o.ok().stdout).unwrap();
    assert_eq!(first["stream"], "status");
    assert_eq!(first["jobs"].as_array().unwrap().len(), 1, "{first}");
    assert_eq!(first["open_messages"][0]["body"], "a note", "{first}");
    first.as_object_mut().unwrap().remove("stream");
    for v in [&mut first, &mut once] {
        for k in ["generated_at", "timing_ms"] {
            assert!(v.as_object_mut().unwrap().remove(k).is_some(), "{k}");
        }
        // the free MB of space-low, on a machine that is low
        for a in v["alarms"].as_array_mut().unwrap() {
            a.as_object_mut().unwrap().remove("text");
        }
    }
    assert_eq!(first, once);
}

#[test]
fn a_posted_message_gives_a_line() {
    let s = Sandbox::seeded();
    let f = Follow::start(&mut ui(&s), &["--no-hc"], &[]);
    assert_eq!(f.line()["open_messages"], json!([]));
    run(s.lead().args(["post", "info"]), Some("hello\n")).ok();
    let v = f.status(|v| v["open_messages"] != json!([]));
    assert_eq!(v["open_messages"][0]["first_line"], "hello", "{v}");
}

/// The host's state of a conversation writes no events row, and still gives a line
#[test]
fn a_conversation_state_gives_a_line() {
    let s = Sandbox::seeded();
    add_conv(&s, std::process::id());
    let f = Follow::start(&mut ui(&s), &["--no-hc"], &[]);
    assert_eq!(conv(&f.line())["state"], "idle");
    let events = || -> i64 {
        s.db()
            .query_row("SELECT count(*) FROM events", [], |r| r.get(0))
            .unwrap()
    };
    let before = events();
    let state = ["sdk", "state", "term-conv", "blocked", "--pending", "2"];
    run(s.cmd().args(state), None).ok();
    assert_eq!(events(), before);
    let v = f.status(|v| conv(v)["state"] != "idle");
    assert_eq!(
        (&conv(&v)["state"], &conv(&v)["pending"]),
        (&json!("blocked"), &json!(2))
    );
}

/// An alarm that begins by time alone: nobody writes the ledger after the follow started
#[test]
fn an_alarm_by_time_gives_a_line() {
    let s = Sandbox::seeded();
    let at = now_ms() - ANSWER_WAIT_MS + 3000;
    add_question(&s, at);
    let db = s.db();
    let version = || -> i64 {
        db.query_row("PRAGMA data_version", [], |r| r.get(0))
            .unwrap()
    };
    let times = [
        (names::FOLLOW_TICK_MS_VAR, 100),
        (names::FOLLOW_FULL_MS_VAR, 200),
    ];
    let f = Follow::start(&mut ui(&s), &["--no-hc"], &times);
    let first = f.line();
    assert!(alarm(&first, "answer-wait").is_none(), "{first}");
    let before = version();
    let v = f.status(|v| alarm(v, "answer-wait").is_some());
    assert_eq!(alarm(&v, "answer-wait").unwrap()["since"], at, "{v}");
    assert_eq!(version(), before, "the ledger was written");
}

/// The ledger stays the same: heartbeats come and no second status line, though the status is built again and its values
/// that move with time (the minutes of an alarm, the time left of a reservation) moved
#[test]
fn an_unchanged_ledger_gives_only_heartbeats() {
    let s = Sandbox::seeded();
    // the text of the alarm says one more minute from `turn` on
    let turn = now_ms() + 2000;
    add_question(&s, turn - ANSWER_WAIT_MS - MIN_MS);
    reserve_slot(&s);
    let times = [
        (names::FOLLOW_TICK_MS_VAR, 50),
        (names::FOLLOW_FULL_MS_VAR, 100),
        (names::FOLLOW_HEARTBEAT_MS_VAR, 100),
    ];
    let f = Follow::start(&mut ui(&s), &["--no-hc"], &times);
    let first = f.line();
    assert_eq!(first["stream"], "status");
    loop {
        let v = f.line();
        assert_eq!(v["stream"], "heartbeat", "{v}");
        if v["generated_at"].as_i64().unwrap() > turn + 500 {
            break;
        }
    }
    let o = run(s.cmd().args(["status", "--json", "--no-hc"]), None);
    let now: Value = serde_json::from_str(&o.ok().stdout).unwrap();
    let text = |v: &Value| alarm(v, "answer-wait").unwrap()["text"].clone();
    assert_ne!(text(&now), text(&first));
    let left = |v: &Value| v["verify_queue"][0]["left_ms"].clone();
    assert_ne!(left(&now), left(&first));
}

/// The slot queue and a host that died are not ledger writes; both are found without a full build
#[test]
fn the_slot_queue_and_a_dead_host_give_a_line() {
    let s = Sandbox::seeded();
    // a host that lives until its stdin closes
    let mut host = Command::new("/bin/cat")
        .env_clear()
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    add_conv(&s, host.id());
    let times = [(names::FOLLOW_TICK_MS_VAR, 50)];
    let f = Follow::start(&mut ui(&s), &["--no-hc"], &times);
    let first = f.line();
    assert_eq!(first["verify_queue"], json!([]));
    assert_eq!(conv(&first)["state"], "idle");
    reserve_slot(&s);
    let v = f.status(|v| v["verify_queue"] != json!([]));
    assert_eq!(v["verify_queue"][0]["key"], "j/t (verify)", "{v}");
    drop(host.stdin.take());
    host.wait().unwrap();
    let v = f.status(|v| conv(v)["state"] != "idle");
    assert_eq!(conv(&v)["state"], "lost", "{v}");
    assert!(alarm(&v, "sdk-lost").is_some(), "{v}");
}

/// A permission prompt gives a line when it appears and when its hook ends, which writes nothing; a prompt that waits
/// gives none in between
#[test]
fn a_permission_prompt_gives_a_line_when_it_comes_and_goes() {
    let s = Sandbox::seeded();
    let mut hook = Command::new("/bin/cat")
        .env_clear()
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let times = [
        (names::FOLLOW_TICK_MS_VAR, 50),
        (names::FOLLOW_HEARTBEAT_MS_VAR, 300),
    ];
    let f = Follow::start(&mut ui(&s), &["--no-hc"], &times);
    assert_eq!(f.line()["open_perms"], json!([]));
    let new = perm::New {
        expires_at: now_ms() + 60 * MIN_MS,
        job: JOB,
        role: &Role::Lead,
        term: LEAD_TERM,
        cwd: "/work",
        session_id: SID,
        agent_id: None,
        agent_pid: None,
        hook_pid: hook.id(),
        tool: "Bash",
        input: &json!({"command": "ls"}),
    };
    let root = s.root();
    Ledger::open(&root)
        .unwrap()
        .write_quiet(|tx| perm::open(tx, &root, &new, now_ms()))
        .unwrap();
    let v = f.status(|v| v["open_perms"] != json!([]));
    assert_eq!(v["open_perms"][0]["summary"], "Bash: ls", "{v}");
    // many ticks pass before the second heartbeat
    for _ in 0..2 {
        let v = f.line();
        assert_eq!(v["stream"], "heartbeat", "{v}");
    }
    drop(hook.stdin.take());
    hook.wait().unwrap();
    let v = f.status(|_| true);
    assert_eq!(v["open_perms"], json!([]), "{v}");
}

/// The writes of a burst are put together, and the last state goes out
#[test]
fn a_burst_is_put_together() {
    let s = Sandbox::seeded();
    let times = [(names::FOLLOW_GAP_MS_VAR, 1000)];
    let f = Follow::start(&mut ui(&s), &["--no-hc"], &times);
    f.line();
    for i in 0..20 {
        s.insert_message("info", "lead", "banto", &format!("note {i}"));
    }
    let mut lines = 1;
    while f.status(|_| true)["open_messages"]
        .as_array()
        .unwrap()
        .len()
        < 20
    {
        lines += 1;
    }
    assert!(lines < 20, "{lines} lines for 20 writes");
}

/// The states of hc go over the terminals in the output, and the ledger keeps its own. When the reader is gone, the
/// follow ends at its next line and stops its `hc events`
#[test]
fn hc_states_show_and_a_closed_pipe_ends_it() {
    let s = Sandbox::seeded();
    s.hc();
    std::fs::write(s.dir.join("hc-events.live"), "").unwrap();
    let seed = "UPDATE terms SET status='working', status_at=1 WHERE name=?1";
    s.db().execute(seed, [LEAD_TERM]).unwrap();
    s.set_status(LEAD_TERM, "working");
    let times = [
        (names::FOLLOW_TICK_MS_VAR, 50),
        (names::FOLLOW_HEARTBEAT_MS_VAR, 200),
    ];
    let f = Follow::start(s.with_hc(&mut ui(&s)), &[], &times);
    let state = |v: &Value| v["jobs"][0]["terms"][0]["status"].clone();
    assert_eq!(state(&f.line()), "working");
    let push = |lines: &[String]| {
        swap_in(&s.dir, "hc-events.push", &format!("{}\n", lines.join("\n")));
    };
    push(&[
        hc_created("t9", LEAD_TERM, json!({"state": "working"})),
        hc_event("t9", "status", json!({"status": {"state": "blocked"}})),
    ]);
    f.status(|v| state(v) == "blocked");
    s.set_status(LEAD_TERM, "finished");
    push(&[hc_event("t9", "finished", json!({"exit_code": 0}))]);
    f.status(|v| state(v) == "gone");
    assert_eq!(s.term_status(LEAD_TERM).as_deref(), Some("working"));
    f.close.store(true, Ordering::SeqCst);
    assert_eq!(f.end(&s), Some(0));
}

#[test]
fn a_stop_signal_ends_it_with_its_hc_events() {
    let s = Sandbox::seeded();
    s.hc();
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        let events = s.dir.join("hc-events.self");
        let _ = std::fs::remove_file(&events);
        let f = Follow::start(s.with_hc(&mut ui(&s)), &[], &[]);
        f.line();
        assert!(s.wait_until(MAX, || events.exists()), "no hc events");
        // SAFETY: signals only the follow that this test started
        unsafe { libc::kill(f.child.id().cast_signed(), sig) };
        assert_eq!(f.end(&s), Some(0));
    }
}

/// The read mark of the screen is renewed while nothing changes, so ui-stale does not ring
#[test]
fn a_quiet_follow_renews_the_ui_mark() {
    let s = Sandbox::seeded();
    let times = [
        (names::FOLLOW_TICK_MS_VAR, 50),
        (names::FOLLOW_FULL_MS_VAR, 100),
    ];
    let f = Follow::start(&mut ui(&s), &["--no-hc"], &times);
    f.line();
    let mark = s.root().join(names::UI_SEEN_FILE);
    swap_in(&s.root(), names::UI_SEEN_FILE, "1\n");
    let renewed = || {
        let t = std::fs::read_to_string(&mark).unwrap_or_default();
        t.trim().parse::<i64>().is_ok_and(|at| at > 1)
    };
    assert!(s.wait_until(MAX, renewed), "the mark is not renewed");
}

/// The last line says why the follow ended; it ends with exit 0
fn ends_with(f: Follow, s: &Sandbox, reason: &str) {
    let v = f.line();
    assert_eq!(
        (&v["stream"], &v["reason"]),
        (&json!("end"), &json!(reason)),
        "{v}"
    );
    assert_eq!(f.end(s), Some(0));
}

/// Another release is installed (its symlink is switched)
#[test]
fn a_switched_release_ends_it() {
    let s = Sandbox::seeded();
    let link = s.dir.join(names::BIN_LINK_REL);
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("../releases/aaa/bnt", &link).unwrap();
    let f = Follow::start(
        &mut ui(&s),
        &["--no-hc"],
        &[(names::FOLLOW_TICK_MS_VAR, 50)],
    );
    f.line();
    let new = link.with_extension("new");
    std::os::unix::fs::symlink("../releases/bbb/bnt", &new).unwrap();
    std::fs::rename(&new, &link).unwrap();
    ends_with(f, &s, "release-switched");
}

#[test]
fn a_replaced_ledger_ends_it() {
    let s = Sandbox::seeded();
    let f = Follow::start(
        &mut ui(&s),
        &["--no-hc"],
        &[(names::FOLLOW_TICK_MS_VAR, 50)],
    );
    f.line();
    let new = s.root().join("restored.db");
    s.db()
        .execute("VACUUM INTO ?1", [new.display().to_string()])
        .unwrap();
    std::fs::rename(&new, s.root().join(names::DB_FILE)).unwrap();
    ends_with(f, &s, "ledger-replaced");
}

/// Between two reads no read transaction is open: a checkpoint can empty the WAL
#[test]
fn a_follow_does_not_stop_the_checkpoint() {
    let s = Sandbox::seeded();
    let f = Follow::start(&mut ui(&s), &["--no-hc"], &[]);
    f.line();
    s.insert_message("info", "lead", "banto", "a note");
    f.status(|v| v["open_messages"] != json!([]));
    let busy: i64 = s
        .db()
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
        .unwrap();
    assert_eq!(busy, 0);
}
