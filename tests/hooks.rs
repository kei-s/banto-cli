//! `bnt hook session-start|stop|watch`: the binding and rebinding rules, the stop block and stop_hook_active,
//! redelivery (to-banto is not sent), timing, how the watcher wakes and its lock, exit 0 on a panic. Only a fake hc is used.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::{Duration, Instant};

use banto_cli::names;
use common::*;
use serde_json::{Value, json};

fn input(v: &Value) -> String {
    v.to_string()
}

fn stop_input(sid: &str, active: bool) -> String {
    input(&json!({"session_id": sid, "hook_event_name": "Stop", "stop_hook_active": active}))
}

fn lead_stop(s: &Sandbox, active: bool) -> Out {
    let o = run(
        s.with_hc(s.lead().args(["hook", "stop"])),
        Some(&stop_input(SID, active)),
    );
    o.ok();
    o
}

fn block_reason(o: &Out) -> Option<String> {
    if o.stdout.trim().is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    assert_eq!(v["decision"], "block", "{}", o.stdout);
    Some(v["reason"].as_str().unwrap().to_string())
}

fn session_of(s: &Sandbox, bind: &str) -> Option<String> {
    s.db()
        .query_row("SELECT session_id FROM terms WHERE bind=?1", [bind], |r| {
            r.get(0)
        })
        .unwrap()
}

fn incidents(s: &Sandbox) -> Vec<(String, String)> {
    let db = s.db();
    let mut st = db
        .prepare("SELECT actor, data FROM events WHERE ev='incident' ORDER BY seq")
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

// ---- stop ---------------------------------------------------------------------------------

#[test]
fn stop_blocks_with_unread_once_per_new_message() {
    let s = Sandbox::seeded();
    // nothing unread: prints nothing
    assert_eq!(block_reason(&lead_stop(&s, false)), None);

    let id = run(
        s.banto().args(["post", "request", JOB]),
        Some("one more thing"),
    )
    .message_id();
    let r = block_reason(&lead_stop(&s, false)).expect("blocks on unread");
    assert!(r.contains("1 unread"), "{r}");
    assert!(r.contains(&format!("request {id}")), "{r}");
    assert!(r.contains("inbox"), "{r}");

    // in the continued turn (stop_hook_active) it does not block without new unread
    assert_eq!(block_reason(&lead_stop(&s, true)), None);
    // new unread blocks even in the continued turn
    run(
        s.banto().args(["post", "request", JOB]),
        Some("and one more"),
    )
    .ok();
    let r = block_reason(&lead_stop(&s, true)).expect("blocks on new unread");
    assert!(r.contains("2 unread"), "{r}");
    // at the end of the next ordinary turn, unread that is left is handed over again
    assert!(block_reason(&lead_stop(&s, false)).is_some());
    // once read, no block
    run(s.lead().arg("inbox"), None).ok();
    assert_eq!(block_reason(&lead_stop(&s, false)), None);
}

/// While a wait for messages to the same address holds the lock, Stop does not block even with unread messages. Once the
/// wait dies (the lock is free), it blocks.
#[test]
fn stop_does_not_block_while_wait_holds_the_message_lock() {
    let s = Sandbox::seeded();
    let mut c = s.lead();
    c.args(["wait", "--message", "--timeout", "60"]);
    let mut bg = Bg::spawn(&mut c, "");
    assert!(
        s.wait_until(Duration::from_secs(10), || {
            banto_cli::wait::waiting_for_message(&s.root(), JOB, "lead")
        }),
        "wait does not take the message lock"
    );
    // stop the wait (it keeps the lock) and put an unread message
    let pid = bg.pid().to_string();
    let sig = |name: &str| {
        let st = std::process::Command::new("/bin/kill")
            .env_clear()
            .args([name, &pid])
            .status()
            .unwrap();
        assert!(st.success());
    };
    sig("-STOP");
    run(s.banto().args(["post", "request", JOB]), Some("x")).ok();
    assert_eq!(block_reason(&lead_stop(&s, false)), None);
    sig("-KILL");
    bg.wait_for(Duration::from_secs(10)).expect("it ends");
    assert!(block_reason(&lead_stop(&s, false)).is_some());
}

// ---- stop: a lead whose background wait was killed, while its next step is the background land ---------------

/// A seeded job whose task t1 has a worker that has not reported: the lead's next step is the background land.
fn lead_owes_land() -> Sandbox {
    let s = Sandbox::seeded();
    s.db()
        .execute(
            "INSERT INTO tasks(job, task, verify, review, worker) VALUES (?1, 't1', 'true', 0, 'bnt-demox-t1')",
            [JOB],
        )
        .unwrap();
    s
}

/// The command the lead must run again, with the absolute path of the installed `bnt` (HOME is the sandbox).
fn land_again(s: &Sandbox) -> String {
    format!(
        "{} {} --timeout 1800",
        s.dir.join(names::BIN_LINK_REL).display(),
        names::LAND_CMD
    )
}

/// Starts the lead's wait for messages in the background and returns once it holds the wait lock.
fn running_wait(s: &Sandbox) -> Bg {
    let mut c = s.lead();
    c.args(["wait", "--message", "--timeout", "60"]);
    let bg = Bg::spawn(&mut c, "");
    assert!(
        s.wait_until(Duration::from_secs(10), || {
            banto_cli::wait::waiting_for_message(&s.root(), JOB, "lead")
        }),
        "wait does not take the message lock"
    );
    bg
}

/// Kills a running wait (as Claude Code does to a background shell) and waits for it to end.
fn kill_wait(mut bg: Bg) {
    let st = std::process::Command::new("/bin/kill")
        .env_clear()
        .args(["-KILL", &bg.pid().to_string()])
        .status()
        .unwrap();
    assert!(st.success());
    bg.wait_for(Duration::from_secs(10)).expect("it ends");
}

#[test]
fn lead_stop_after_a_killed_wait_is_blocked_with_the_land_command() {
    let s = lead_owes_land();
    // no wait ever ran: nothing was killed
    assert_eq!(block_reason(&lead_stop(&s, false)), None);
    kill_wait(running_wait(&s));
    let r = block_reason(&lead_stop(&s, false)).expect("blocks: the wait was killed");
    assert!(r.contains(&land_again(&s)), "{r}");
    assert!(r.contains("run_in_background"), "{r}");
}

/// The same for a job whose PR waits for the integration verify and whose merge is not asked about. With the ask, the next
/// step is by hand (up to the final), so the Stop passes
#[test]
fn lead_stop_after_a_killed_land_of_an_unasked_pr_is_blocked_with_the_land_command() {
    for asked in [false, true] {
        let s = lead_owes_land();
        s.db()
            .execute_batch(
                "UPDATE tasks SET merged_at=1, removed_at=1;
                 UPDATE jobs SET kind='repo', branch='demo', pr_url='https://github.com/o/r/pull/7'",
            )
            .unwrap();
        if !asked {
            s.write_config("schema = 1\n[ask]\nremove = [\"main-merge\"]\n");
        }
        kill_wait(running_wait(&s));
        let r = block_reason(&lead_stop(&s, false));
        assert_eq!(
            r.is_some_and(|r| r.contains(&land_again(&s))),
            !asked,
            "asked: {asked}"
        );
    }
}

/// Once per killed wait: the Stops right after pass, and the next killed wait blocks again.
#[test]
fn lead_stop_blocks_once_per_killed_wait() {
    let s = lead_owes_land();
    kill_wait(running_wait(&s));
    assert!(block_reason(&lead_stop(&s, false)).is_some());
    // the turn after the block ends with nothing changed: it passes, so a lead that cannot run it is not looped
    assert_eq!(block_reason(&lead_stop(&s, true)), None);
    assert_eq!(block_reason(&lead_stop(&s, false)), None);
    kill_wait(running_wait(&s));
    assert!(block_reason(&lead_stop(&s, false)).is_some());
}

/// While a wait holds the wait lock, the lead's Stop passes.
#[test]
fn lead_stop_passes_while_a_wait_runs() {
    let s = lead_owes_land();
    kill_wait(running_wait(&s));
    let bg = running_wait(&s);
    assert_eq!(block_reason(&lead_stop(&s, false)), None);
    kill_wait(bg);
}

/// A wait or land that returns (here at its limit) ends its span: the Stop passes, also after an earlier killed wait.
#[test]
fn lead_stop_passes_after_a_wait_or_land_returned() {
    let s = lead_owes_land();
    kill_wait(running_wait(&s));
    run(
        s.lead().args(["wait", "--message", "--timeout", "0.5"]),
        None,
    )
    .fails(16);
    assert_eq!(block_reason(&lead_stop(&s, false)), None);
    kill_wait(running_wait(&s));
    run(s.lead().args([names::LAND_CMD, "--timeout", "0.5"]), None);
    assert_eq!(block_reason(&lead_stop(&s, false)), None);
}

#[test]
fn stop_merges_many_unread_into_one_block() {
    let s = Sandbox::seeded();
    for i in 0..25 {
        s.insert_message("request", "banto", "lead", &format!("body {i}"));
    }
    let r = block_reason(&lead_stop(&s, false)).unwrap();
    assert!(r.contains("25 unread"), "{r}");
    assert!(r.contains("5 more"), "{r}");
    assert!(r.len() < 20 * 1024);
}

#[test]
fn stop_does_nothing_for_child_claude_or_non_banto_session() {
    let s = Sandbox::seeded();
    run(s.banto().args(["post", "request", JOB]), Some("x")).ok();
    // a child claude (the same bind, another session_id)
    let o = run(
        s.lead().args(["hook", "stop"]),
        Some(&stop_input("child-session", false)),
    );
    o.ok();
    assert_eq!(o.stdout, "");
    // a session that is not a bnt role (no ledger is made either)
    let n = Sandbox::new();
    let o = run(
        n.cmd().args(["hook", "stop"]),
        Some(&stop_input("x", false)),
    );
    o.ok();
    assert_eq!(o.stdout, "");
    assert!(!n.root().join(names::DB_FILE).exists());
}

#[test]
fn stop_redelivers_own_to_lead_but_never_to_banto() {
    let s = Sandbox::seeded();
    s.hc();
    s.bind(
        JOB,
        "worker",
        Some("t1"),
        "bind-worker-1",
        Some("session-worker-1"),
    );
    s.set_status(LEAD_TERM, "idle");
    s.set_status(BANTO_TERM, "idle");
    let rep = s.insert_message("report", "worker:t1", "lead", "report");
    // an undelivered to-banto the lead sent (not redelivered)
    s.insert_message("info", "lead", "banto", "notice");

    let o = run(
        s.with_hc(
            s.worker("t1", "bind-worker-1", "session-worker-1")
                .args(["hook", "stop"]),
        ),
        Some(&stop_input("session-worker-1", false)),
    );
    o.ok();
    assert_eq!(o.stdout, "", "nothing unread to the worker");
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .delivery_count(rep, Some("sent"))
            == 1),
        "the child process redelivers and records it"
    );
    let sent = s.sent();
    assert_eq!(sent[0].0, LEAD_TERM);
    assert!(sent[0].1.contains(&format!("report {rep}")), "{sent:?}");

    // wait until the redelivery child of the lead's Stop ends (0 if it sends nothing), not a fixed sleep
    run(
        s.trace_redeliver(s.with_hc(s.lead().args(["hook", "stop"]))),
        Some(&stop_input(SID, false)),
    )
    .ok();
    s.wait_redelivers_done();
    assert!(
        s.sent().iter().all(|(t, _)| t != BANTO_TERM),
        "to-banto is not delivered: {:?}",
        s.sent()
    );
}

#[test]
fn stop_returns_within_100ms() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "hang"); // the hook does not wait even if the redelivery child waits on hc
    s.bind(
        JOB,
        "worker",
        Some("t1"),
        "bind-worker-1",
        Some("session-worker-1"),
    );
    s.insert_message("report", "worker:t1", "lead", "report");
    for i in 0..5 {
        s.insert_message("rework", "lead", "worker:t1", &format!("fix it {i}"));
    }
    // the first run includes loading right after the build, so it is not measured
    lead_stop(&s, false);
    // not the absolute wall clock (only the start gets slow under load and fails). The median difference from a control
    // measured in turns at the same time (bnt version, not a hook), the time the hook adds, stays within 100 ms
    let (mut took, mut control) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        let t = Instant::now();
        run(
            s.with_hc(
                s.worker("t1", "bind-worker-1", "session-worker-1")
                    .args(["hook", "stop"]),
            ),
            Some(&stop_input("session-worker-1", false)),
        )
        .ok();
        took.push(t.elapsed());
        let t = Instant::now();
        run(s.cmd().arg("version"), None).ok();
        control.push(t.elapsed());
    }
    took.sort();
    control.sort();
    let extra = took[2].saturating_sub(control[2]);
    eprintln!("hook stop took: {took:?}, control {control:?}");
    assert!(
        extra < Duration::from_millis(100),
        "the hook added {extra:?}; hook {took:?}, control {control:?}"
    );
}

// ---- stop: a worker or reviewer that stopped without a report ---------------------------------------

const WORKER_BIND: &str = "bind-worker-1";
const WORKER_SID: &str = "session-worker-1";

/// Task t1 of a bound worker (role `role`, with its tasks row) and the lead's terminal that gets deliveries
fn worker_t1(role: &str) -> Sandbox {
    let s = Sandbox::seeded();
    s.hc();
    s.bind(JOB, role, Some("t1"), WORKER_BIND, Some(WORKER_SID));
    s.db()
        .execute(
            "INSERT INTO tasks(job, task, verify, review, worker) VALUES (?1, 't1', 'true', 0, 'bnt-demox-t1')",
            [JOB],
        )
        .unwrap();
    s.set_status(LEAD_TERM, "idle");
    s
}

fn worker_stop(s: &Sandbox, role: &str, active: bool) -> Out {
    let mut c = s.worker("t1", WORKER_BIND, WORKER_SID);
    c.env(names::env_var("ROLE"), role);
    let o = run(
        s.trace_redeliver(s.with_hc(c.args(["hook", "stop"]))),
        Some(&stop_input(WORKER_SID, active)),
    );
    o.ok();
    o
}

/// The number of messages a worker or reviewer (sender `sender`) posted (the Stop hook posts none)
fn sent_by(s: &Sandbox, sender: &str) -> i64 {
    s.db()
        .query_row(
            "SELECT count(*) FROM messages WHERE sender=?1",
            [sender],
            |r| r.get(0),
        )
        .unwrap()
}

/// `forms`: how that role reports that it cannot go on (what `bnt report` takes from it)
fn assert_unreported_reason(r: &str, forms: &[&str]) {
    assert!(r.contains(&format!("{} report", names::BIN)), "{r}");
    for f in forms {
        assert!(r.contains(f), "{f}: {r}");
    }
    // only waiting for background work (VERIFY and so on) may end (it is not prompted again)
    assert!(r.contains("background work"), "{r}");
    assert!(!r.contains("unread"), "{r}");
}

/// A worker that stopped without a report is blocked once per stretch (start, after a rework, after an answer). Not
/// after the report, and not for a removed task
#[test]
fn stop_blocks_unreported_worker_only_once_per_section() {
    let s = worker_t1("worker");
    let read = |id: i64| {
        s.db()
            .execute("UPDATE messages SET read_at=1 WHERE id=?1", [id])
            .unwrap();
    };
    // the first time: back to the worker itself
    let r =
        block_reason(&worker_stop(&s, "worker", false)).expect("blocks a Stop before the report");
    assert_unreported_reason(&r, &["BLOCKED", "NEEDS_CONTEXT"]);
    // after that (continued turn, next turn): no block and no message (no false alarm while waiting for background work)
    for active in [true, false, true] {
        assert_eq!(block_reason(&worker_stop(&s, "worker", active)), None);
    }
    assert_eq!(sent_by(&s, "worker:t1"), 0);
    assert_eq!(s.wait_redelivers_done(), 0, "no redelivery child either");
    // reported -> nothing when it stops
    s.insert_message("report", "worker:t1", "lead", "STATUS: DONE");
    for active in [false, true, false] {
        assert_eq!(block_reason(&worker_stop(&s, "worker", active)), None);
    }
    assert_eq!(sent_by(&s, "worker:t1"), 1);
    // stops without a report after a (read) rework -> blocked once more
    let rw = s.insert_message("rework", "lead", "worker:t1", "fix it");
    read(rw);
    let r =
        block_reason(&worker_stop(&s, "worker", false)).expect("blocks a Stop after the rework");
    assert_unreported_reason(&r, &["BLOCKED", "NEEDS_CONTEXT"]);
    assert_eq!(block_reason(&worker_stop(&s, "worker", true)), None);
    assert_eq!(block_reason(&worker_stop(&s, "worker", false)), None);
    // the same after an answer (a new stretch without a report in between)
    let an = s.insert_message("answer", "lead", "worker:t1", "do it this way");
    read(an);
    assert!(block_reason(&worker_stop(&s, "worker", false)).is_some());
    assert_eq!(block_reason(&worker_stop(&s, "worker", true)), None);
    // a removed task is not blocked, even in a new stretch
    let rw = s.insert_message("rework", "lead", "worker:t1", "once more");
    read(rw);
    s.db()
        .execute("UPDATE tasks SET removed_at=1 WHERE task='t1'", [])
        .unwrap();
    assert_eq!(block_reason(&worker_stop(&s, "worker", false)), None);
    assert_eq!(block_reason(&worker_stop(&s, "worker", true)), None);
    assert_eq!(sent_by(&s, "worker:t1"), 1, "only the one report message");
    s.wait_redelivers_done();
}

#[test]
fn stop_with_unread_keeps_the_unread_block_for_worker() {
    let s = worker_t1("worker");
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    let r = block_reason(&worker_stop(&s, "worker", false)).expect("blocks on unread");
    assert!(r.contains("1 unread"), "{r}");
    assert!(r.contains(&format!("rework {id}")), "{r}");
    assert!(!r.contains("BLOCKED"), "{r}");
    // the continued turn as before (no second block on the same unread)
    assert_eq!(block_reason(&worker_stop(&s, "worker", true)), None);
    assert_eq!(sent_by(&s, "worker:t1"), 0);
    s.wait_redelivers_done();
}

#[test]
fn stop_blocks_unreported_reviewer_only_once() {
    let s = worker_t1("reviewer");
    let r = block_reason(&worker_stop(&s, "reviewer", false))
        .expect("blocks a reviewer's Stop before the report");
    assert_unreported_reason(&r, &[names::VERDICT_NEEDS_FIX_LINE]);
    assert!(r.contains("reviewer t1"), "{r}");
    assert_eq!(block_reason(&worker_stop(&s, "reviewer", true)), None);
    assert_eq!(block_reason(&worker_stop(&s, "reviewer", false)), None);
    assert_eq!(sent_by(&s, "reviewer:t1"), 0);
    s.wait_redelivers_done();
}

/// After the reviewer is launched again (events note op=reviewer), a Stop without a report is prompted once, even with a report from the earlier run
#[test]
fn stop_blocks_recalled_reviewer_once_even_after_previous_reviewer_report() {
    let s = worker_t1("reviewer");
    let now = banto_cli::timefmt::now_ms();
    s.insert_message_at(
        "report",
        "reviewer:t1",
        "lead",
        "VERDICT: needs-fix",
        now - 60_000,
    );
    // the first reviewer has reported: not prompted
    assert_eq!(block_reason(&worker_stop(&s, "reviewer", false)), None);
    // the lead launched it again with bnt reviewer t1
    s.db()
        .execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'lead', 'note', ?3)",
            rusqlite::params![
                now,
                JOB,
                json!({"op": "reviewer", "task": "t1", "term": "bnt-demox-t1-reviewer", "model": "opus"})
                    .to_string()
            ],
        )
        .unwrap();
    let r = block_reason(&worker_stop(&s, "reviewer", false))
        .expect("blocks the Stop of the relaunched reviewer");
    assert_unreported_reason(&r, &[names::VERDICT_NEEDS_FIX_LINE]);
    assert_eq!(block_reason(&worker_stop(&s, "reviewer", true)), None);
    assert_eq!(block_reason(&worker_stop(&s, "reviewer", false)), None);
    // after the second reviewer reported: nothing
    s.insert_message("report", "reviewer:t1", "lead", "VERDICT: OK");
    assert_eq!(block_reason(&worker_stop(&s, "reviewer", false)), None);
    s.wait_redelivers_done();
}

/// After a Stop without a report was blocked, report passes even with processes left (a warning only), and the Stop
/// after it is not blocked
#[test]
fn stop_after_escalate_block_then_report_with_stray_process_does_not_block() {
    let s = worker_t1("worker");
    assert!(block_reason(&worker_stop(&s, "worker", false)).is_some());
    let term: String = s
        .db()
        .query_row("SELECT name FROM terms WHERE bind=?1", [WORKER_BIND], |r| {
            r.get(0)
        })
        .unwrap();
    let fake = FakeClaude::spawn(&s.dir, true, "sleep");
    set_term_pid(&s, &term, fake.pid());
    let path = banto_cli::workers::worker_report_path(&s.root(), JOB, "t1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "STATUS: DONE\n").unwrap();
    let mut c = s.worker("t1", WORKER_BIND, WORKER_SID);
    c.env("CLAUDE_PID", fake.pid().to_string());
    let o = run(s.with_hc(c.args(["report"])), None);
    o.ok();
    assert!(
        o.stderr.contains(&format!("pid {}", fake.child)),
        "{}",
        o.stderr
    );
    assert_eq!(stray_events(&s).len(), 1);
    assert_eq!(sent_by(&s, "worker:t1"), 1);
    for active in [false, true, false] {
        assert_eq!(block_reason(&worker_stop(&s, "worker", active)), None);
    }
    drop(fake);
    s.wait_redelivers_done();
}

// ---- session-start ------------------------------------------------------------------------

/// The pid of the first claude of the terminal (tests replace it with BANTO_DEV_CLAUDE_PID)
const PARENT_PID: u32 = 1000;
/// The pid of a child claude in the same terminal
const CHILD_PID: u32 = 2000;

fn session_start(s: &Sandbox, sid: &str, source: &str, hc_term: Option<&str>) -> Out {
    session_start_from(s, sid, source, hc_term, PARENT_PID)
}

fn session_start_from(
    s: &Sandbox,
    sid: &str,
    source: &str,
    hc_term: Option<&str>,
    pid: u32,
) -> Out {
    let mut c = s.lead_with(JOB, BIND, "");
    c.env_remove("CLAUDE_CODE_SESSION_ID")
        .env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), pid.to_string());
    if let Some(t) = hc_term {
        c.env("HC_TERMINAL_ID", t);
    }
    let o = run(
        c.args(["hook", "session-start"]),
        Some(&input(&json!({"session_id": sid, "source": source}))),
    );
    o.ok();
    o
}

fn unbound() -> Sandbox {
    let s = Sandbox::new();
    s.seed_job(JOB, "active");
    s.bind(JOB, "lead", None, BIND, None);
    s
}

#[test]
fn startup_binds_only_unbound() {
    let s = unbound();
    session_start(&s, "S1", "startup", None);
    assert_eq!(session_of(&s, BIND).as_deref(), Some("S1"));
    let o = run(s.lead_with(JOB, BIND, "S1").arg("whoami"), None);
    o.ok();
    assert!(o.stdout.contains("binding=yes"), "{}", o.stdout);
    // the startup of a child claude (the same bind, another session_id) does not rebind
    session_start(&s, "S2", "startup", Some(LEAD_TERM));
    assert_eq!(session_of(&s, BIND).as_deref(), Some("S1"));
}

#[test]
fn clear_resume_rebind_only_on_same_terminal_and_same_claude() {
    let s = unbound();
    session_start(&s, "S1", "startup", Some("t77"));
    // a clear from another terminal does not rebind
    session_start(&s, "S2", "clear", Some("t99"));
    assert_eq!(session_of(&s, BIND).as_deref(), Some("S1"));
    // a resume without HC_TERMINAL_ID does not rebind either
    session_start(&s, "S2", "resume", None);
    assert_eq!(session_of(&s, BIND).as_deref(), Some("S1"));
    // the same terminal as terms.name
    session_start(&s, "S3", "clear", Some(LEAD_TERM));
    assert_eq!(session_of(&s, BIND).as_deref(), Some("S3"));
    // the hc address stored at startup
    session_start(&s, "S4", "resume", Some("t77"));
    assert_eq!(session_of(&s, BIND).as_deref(), Some("S4"));
    // compact is not a rebind case
    session_start(&s, "S5", "compact", Some("t77"));
    assert_eq!(session_of(&s, BIND).as_deref(), Some("S4"));
}

/// The compact, resume and clear of a child claude in the same terminal (it inherits HC_TERMINAL_ID, another pid) do not rebind
#[test]
fn child_claude_on_same_terminal_never_rebinds() {
    let s = unbound();
    session_start(&s, "PARENT", "startup", Some("t77"));
    for src in ["startup", "compact", "resume", "clear"] {
        session_start_from(&s, "CHILD", src, Some("t77"), CHILD_PID);
        assert_eq!(session_of(&s, BIND).as_deref(), Some("PARENT"), "{src}");
    }
    // the parent can write
    run(
        s.lead_with(JOB, BIND, "PARENT")
            .args(["post", "info", "--wake"]),
        Some("x"),
    )
    .ok();
}

/// The claude pid is the first ancestor past the shells (the same when the hook command is wrapped in sh -c)
#[test]
fn claude_pid_skips_wrapping_shell() {
    let s = unbound();
    let mut c = std::process::Command::new("/bin/sh");
    c.env_clear()
        .env("HOME", &s.dir)
        .env(names::env_var("ROOT"), s.root())
        .env(names::env_var("ROLE"), "lead")
        .env(names::env_var("JOB"), JOB)
        .env(names::env_var("BIND"), BIND)
        .args([
            "-c",
            "\"$0\" hook session-start; exit $?",
            env!("CARGO_BIN_EXE_bnt"),
        ]);
    s.track_children(&mut c);
    run(
        &mut c,
        Some(&input(&json!({"session_id": "S1", "source": "startup"}))),
    )
    .ok();
    assert_eq!(session_of(&s, BIND).as_deref(), Some("S1"));
    let pid: String = s
        .db()
        .query_row(
            "SELECT value FROM meta WHERE key=?1",
            [format!("term_pid:{LEAD_TERM}")],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pid, std::process::id().to_string());
}

#[test]
fn clear_does_not_bind_a_never_bound_term() {
    let s = unbound();
    session_start(&s, "S1", "resume", Some(LEAD_TERM));
    assert_eq!(session_of(&s, BIND), None);
}

fn context_of(o: &Out) -> Option<String> {
    if o.stdout.trim().is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
    Some(
        v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .to_string(),
    )
}

fn put_link(s: &Sandbox, target: &std::path::Path) {
    let link = s.dir.join(names::BIN_LINK_REL);
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(target, &link).unwrap();
}

#[test]
fn session_start_checks_that_the_linked_banto_is_real() {
    let s = unbound();
    // ~/.local/share/banto/bin/bnt is missing
    let c = context_of(&session_start(&s, "S1", "startup", None)).expect("tells about it");
    assert!(c.contains(names::BIN_LINK_REL), "{c}");
    // it points at itself (the real one)
    put_link(&s, std::path::Path::new(env!("CARGO_BIN_EXE_bnt")));
    // the real one: no warning (the context has only the always-ask list)
    let c = context_of(&session_start(&s, "S1", "startup", None)).expect("the list");
    assert!(!c.contains("Note:"), "{c}");
    assert!(c.starts_with("Always-ask"), "{c}");
    // it points at another binary
    let fake = s.dir.join("other-bnt");
    std::fs::write(
        &fake,
        "#!/bin/sh\necho '{\"name\":\"banto\",\"bin\":\"bnt\",\"schema\":\"1.0\"}'\n",
    )
    .unwrap();
    make_executable(&fake);
    put_link(&s, &fake);
    let c = context_of(&session_start(&s, "S1", "startup", None))
        .expect("tells about the other binary");
    assert!(c.contains("is not the real"), "{c}");
    // the binding happens even with another binary
    assert_eq!(session_of(&s, BIND).as_deref(), Some("S1"));
}

// ---- watch --------------------------------------------------------------------------------

fn watch_cmd(s: &Sandbox, term: &str) -> std::process::Command {
    let mut c = s.cmd();
    s.with_hc(&mut c);
    c.env("HC_TERMINAL_ID", term)
        .env(names::env_var("WATCH_SETTLE_MS"), "100")
        .env(names::env_var("WATCH_POLL_MS"), "100")
        .args(["hook", "watch"]);
    c
}

fn watch_input(sid: &str, event: &str, source: Option<&str>) -> String {
    let mut v = json!({"session_id": sid, "hook_event_name": event});
    if let Some(src) = source {
        v["source"] = json!(src);
    }
    v.to_string()
}

fn watch(s: &Sandbox) -> Bg {
    Bg::spawn(
        &mut watch_cmd(s, BANTO_TERM),
        &watch_input(BANTO_SID, "Stop", None),
    )
}

fn lock_pid(s: &Sandbox) -> Option<u32> {
    std::fs::read_to_string(s.root().join(names::LOCKS_DIR).join("watch"))
        .ok()?
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

/// Puts an "unread" message in the old root (the watcher does not look at it)
fn old_root_message(s: &Sandbox) {
    let d = s.dir.join(".local/state/old-root/20261116-old/to-banto");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("1.md"), "old message").unwrap();
}

#[test]
fn watch_wakes_with_exit_2_on_unread_to_banto() {
    let s = Sandbox::seeded();
    s.hc();
    run(s.lead().args(["post", "info", "--wake"]), Some("notice")).ok();
    run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .ok();
    let o = watch(&s)
        .wait_for(Duration::from_secs(5))
        .expect("wakes and ends");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains("2 unread"), "{}", o.stderr);
    assert!(
        o.stderr.contains(&format!("{} inbox", names::BIN)),
        "{}",
        o.stderr
    );
}

#[test]
fn watch_does_not_wake_without_new_root_unread_then_wakes_on_post() {
    let s = Sandbox::seeded();
    s.hc();
    old_root_message(&s);
    let mut w = watch(&s);
    assert_watch_stays_quiet(
        &s,
        &mut w,
        "nothing unread, so no wake (the old root is not read)",
    );
    // a ledger write is not an hc event, but the watcher reads again on ledger changes
    run(s.lead().args(["post", "info", "--wake"]), Some("notice")).ok();
    let o = w.wait_for(Duration::from_secs(5)).expect("a post wakes it");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains("1 unread"), "{}", o.stderr);
}

#[test]
fn watch_does_nothing_on_other_terminal_or_without_register() {
    let s = Sandbox::seeded();
    s.hc();
    run(s.lead().args(["post", "info", "--wake"]), Some("notice")).ok();
    let o = Bg::spawn(
        &mut watch_cmd(&s, "term-other"),
        &watch_input(BANTO_SID, "Stop", None),
    )
    .wait_for(Duration::from_secs(3))
    .expect("ends at once");
    assert_eq!((o.code, o.stderr.as_str()), (0, ""));
    assert!(lock_pid(&s).is_none());

    // no register
    let n = Sandbox::new();
    n.hc();
    n.seed_job(JOB, "active");
    let o = Bg::spawn(
        &mut watch_cmd(&n, BANTO_TERM),
        &watch_input(BANTO_SID, "Stop", None),
    )
    .wait_for(Duration::from_secs(3))
    .expect("ends at once");
    assert_eq!((o.code, o.stderr.as_str()), (0, ""));
    // no ledger is made in a root without one
    let e = Sandbox::new();
    let o = Bg::spawn(
        &mut watch_cmd(&e, BANTO_TERM),
        &watch_input(BANTO_SID, "Stop", None),
    )
    .wait_for(Duration::from_secs(3))
    .expect("ends at once");
    assert_eq!(o.code, 0);
    assert!(!e.root().join(names::DB_FILE).exists());
}

#[test]
fn new_watch_stops_the_old_one_and_takes_the_lock() {
    let s = Sandbox::seeded();
    s.hc();
    let mut a = watch(&s);
    assert!(s.wait_until(Duration::from_secs(3), || lock_pid(&s) == Some(a.pid())));
    let mut b = watch(&s);
    let oa = a
        .wait_for(Duration::from_secs(5))
        .expect("the old watcher stops");
    assert_ne!(oa.code, 2, "the old watcher does not wake");
    assert!(s.wait_until(Duration::from_secs(3), || lock_pid(&s) == Some(b.pid())));
    assert!(b.wait_for(Duration::from_millis(300)).is_none());
}

/// One message wakes the banto once (the wake is marked delivered, the same mark as a Posted SDK input)
#[test]
fn watch_wakes_once_for_the_same_message() {
    let s = Sandbox::seeded();
    s.hc();
    run(s.lead().args(["post", "info", "--wake"]), Some("notice")).ok();
    let o = watch(&s).wait_for(Duration::from_secs(5)).unwrap();
    assert_eq!(o.code, 2);
    let mut w = watch(&s);
    assert_watch_stays_quiet(&s, &mut w, "no second wake");
    // a new message wakes it
    run(
        s.lead().args(["post", "info", "--wake"]),
        Some("the next notice"),
    )
    .ok();
    let o = w.wait_for(Duration::from_secs(5)).unwrap();
    assert_eq!(o.code, 2);
    assert!(o.stderr.contains("2 unread"), "{}", o.stderr);
}

#[test]
fn watch_ends_itself_before_the_hook_timeout() {
    let s = Sandbox::seeded();
    s.hc();
    let mut c = watch_cmd(&s, BANTO_TERM);
    c.env(names::env_var("WATCH_MAX_MS"), "500");
    let o = Bg::spawn(&mut c, &watch_input(BANTO_SID, "Stop", None))
        .wait_for(Duration::from_secs(5))
        .unwrap();
    assert_eq!(o.code, 2);
    assert!(o.stderr.contains("watcher restart"), "{}", o.stderr);
    assert_eq!(lock_pid(&s), None, "the lock pid is removed");
}

#[test]
fn watch_mirrors_terminal_status_from_hc_events() {
    let s = Sandbox::seeded();
    s.hc();
    std::fs::write(
        s.dir.join("hc-events.jsonl"),
        // the created line names the address; the status line gives only the address
        format!(
            "{}\n{}\n",
            hc_created("t5", LEAD_TERM, json!({"state":"working"})),
            hc_event("t5", "status", json!({"status":{"state":"blocked"}}))
        ),
    )
    .unwrap();
    let _w = watch(&s);
    assert!(s.wait_until(Duration::from_secs(5), || {
        s.db()
            .query_row("SELECT status FROM terms WHERE name=?1", [LEAD_TERM], |r| {
                r.get::<_, Option<String>>(0)
            })
            .unwrap()
            .as_deref()
            == Some("blocked")
    }));
}

// ---- panic --------------------------------------------------------------------------------

#[test]
fn panic_in_any_hook_is_exit_0_with_incident() {
    let s = Sandbox::seeded();
    for hook in ["stop", "session-start", "watch"] {
        let mut c = s.lead();
        c.env(names::env_var("DEV"), "1")
            .env(names::env_var("DEV_PANIC"), hook)
            .env("HC_TERMINAL_ID", BANTO_TERM)
            .args(["hook", hook]);
        let o = run(&mut c, Some(&stop_input(SID, false)));
        assert_eq!(o.code, 0, "{hook}: {}", o.stderr);
        assert_eq!(o.stdout, "", "{hook}");
        assert_eq!(o.stderr, "", "{hook}");
    }
    let inc = incidents(&s);
    assert_eq!(inc.len(), 3, "{inc:?}");
    assert_eq!(inc[0].0, "hook:stop");
    assert!(inc[0].1.contains("panic"), "{inc:?}");
    // without a ledger it writes nothing and exits 0
    let n = Sandbox::new();
    let o = run(
        n.dev()
            .env(names::env_var("DEV_PANIC"), "stop")
            .args(["hook", "stop"]),
        Some("{}"),
    );
    assert_eq!(o.code, 0);
    assert!(!n.root().join(names::DB_FILE).exists());
}

#[test]
fn unknown_hook_or_broken_input_is_exit_0() {
    let s = Sandbox::seeded();
    let o = run(s.lead().args(["hook", "nope"]), Some("{}"));
    assert_eq!(o.code, 0);
    let o = run(s.lead().args(["hook", "stop"]), Some("not json"));
    assert_eq!(o.code, 0);
    assert_eq!(
        incidents(&s).len(),
        1,
        "an unknown hook is left in incident"
    );
}

// ---- the hook under a held ledger lock, and other cases ---------------------------------------------

/// Even when the ledger's write lock is held elsewhere, stop returns the block within 100 ms.
///
/// 100 ms is the promise of the hook. bnt controls only its own waits (the ledger lock waits up to `STOP_BUSY_MS`); the
/// process start (the exec of a debug build) depends on the machine's load, and one wall-clock run failed under load
/// (107.5 ms) because only the start was slow. So runs with and without the held lock alternate, and the median
/// difference (the time the lock adds) stays within 100 ms. The 100 ms of the runs without it is `stop_returns_within_100ms`
#[test]
fn stop_blocks_within_100ms_even_when_ledger_write_lock_is_held() {
    let s = Sandbox::seeded();
    let id = run(s.banto().args(["post", "request", JOB]), Some("x")).message_id();
    let stop = || {
        let t = Instant::now();
        let o = run(
            s.lead().args(["hook", "stop"]),
            Some(&stop_input(SID, false)),
        );
        let took = t.elapsed();
        o.ok();
        let r = block_reason(&o).expect("blocks even with the lock held");
        assert!(r.contains(&format!("request {id}")), "{r}");
        took
    };
    assert_lock_adds_under_100ms(&s, "lead", stop);
}

/// Runs `stop` once (not measured: loading right after the build), then 5 times each with and without the ledger's write
/// lock held, and checks that the median difference (all the lock waits of one hook run together) stays within 100 ms
fn assert_lock_adds_under_100ms(s: &Sandbox, who: &str, mut stop: impl FnMut() -> Duration) {
    let db = s.db();
    stop();
    let (mut free, mut held) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        free.push(stop());
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        held.push(stop());
        db.execute_batch("COMMIT").unwrap();
    }
    free.sort();
    held.sort();
    let extra = held[2].saturating_sub(free[2]);
    eprintln!("hook stop of the {who} took: free {free:?}, held {held:?}");
    assert!(
        extra < Duration::from_millis(100),
        "the lock added {extra:?} to the {who}'s Stop (the lock wait limit is {}ms); free {free:?}, held {held:?}",
        banto_cli::hook::STOP_BUSY_MS
    );
}

/// A worker's Stop without unread messages writes more than once (the report reminder's mark, the turn-end mark): with the
/// lock held, all its waits together stay within the limit
#[test]
fn worker_stop_within_100ms_even_when_ledger_write_lock_is_held() {
    let s = worker_t1("worker");
    // the reminder of the span is given once; the measured runs are the later Stops
    worker_stop(&s, "worker", false);
    assert_lock_adds_under_100ms(&s, "worker", || {
        let t = Instant::now();
        worker_stop(&s, "worker", false);
        t.elapsed()
    });
}

/// The banto's Stop opens the ledger for the taken-over notice, the handoff, the approval notice and the ask relay: with
/// the lock held, all their waits together stay within the limit
#[test]
fn banto_stop_within_100ms_even_when_ledger_write_lock_is_held() {
    let s = Sandbox::seeded();
    let tr = transcript(&s, 5_000);
    assert_lock_adds_under_100ms(&s, "banto", || {
        let t = Instant::now();
        banto_stop(&s, &tr);
        t.elapsed()
    });
}

/// A message sent to an idle recipient that ends its continued turn past the Stop block with the message still unread
/// goes back to the undelivered ones: a redelivery sends it again (it is no longer counted as delivered)
#[test]
fn stop_passing_unread_in_the_continued_turn_hands_it_back_to_redelivery() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "idle");
    let id = run(
        s.with_hc(s.banto().args(["post", "request", JOB])),
        Some("one more thing"),
    )
    .message_id();
    assert_eq!(s.sent().len(), 1, "{:?}", s.sent());
    assert!(block_reason(&lead_stop(&s, false)).is_some());
    // the continued turn ends without bnt inbox: Stop lets it end
    assert_eq!(block_reason(&lead_stop(&s, true)), None);
    s.wait_redelivers_done();
    run(
        s.trace_redeliver(s.with_hc(s.cmd().args(["hook", "redeliver", &id.to_string()]))),
        None,
    )
    .ok();
    assert_eq!(s.sent().len(), 2, "{:?}", s.sent());
}

/// A delivered (sent) message is not sent again at each Stop of the sender
#[test]
fn stop_does_not_resend_already_delivered_message() {
    let s = Sandbox::seeded();
    s.hc();
    s.bind(
        JOB,
        "worker",
        Some("t1"),
        "bind-worker-1",
        Some("session-worker-1"),
    );
    s.set_status("bnt-demox-t1", "idle");
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    lead_stop(&s, false);
    // before the next Stop, wait until the child process has recorded result='sent' (hc-sent.log alone is not enough)
    assert!(s.wait_until(
        Duration::from_secs(10),
        || s.delivery_count(id, Some("sent")) == 1
    ));
    // wait until the redelivery child of the next Stop ends (0 if it sends nothing), not a fixed sleep
    for _ in 0..2 {
        run(
            s.trace_redeliver(s.with_hc(s.lead().args(["hook", "stop"]))),
            Some(&stop_input(SID, false)),
        )
        .ok();
    }
    s.wait_redelivers_done();
    assert_eq!(s.sent().len(), 1, "{:?}", s.sent());
    let n: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM deliveries WHERE message=?1 AND result='sent'",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

/// The watcher of a child claude in the banto's terminal (the same HC_TERMINAL_ID, another session_id) does not stop the
/// banto's watcher and does not run itself
#[test]
fn child_claude_watch_does_not_take_over_banto_watch() {
    let s = Sandbox::seeded();
    s.hc();
    let mut a = watch(&s);
    assert!(s.wait_until(Duration::from_secs(3), || lock_pid(&s) == Some(a.pid())));
    let ob = Bg::spawn(
        &mut watch_cmd(&s, BANTO_TERM),
        &watch_input("CHILD-P", "SessionStart", Some("startup")),
    )
    .wait_for(Duration::from_secs(3))
    .expect("the child's watcher ends at once");
    assert_eq!((ob.code, ob.stderr.as_str()), (0, ""));
    assert_eq!(
        lock_pid(&s),
        Some(a.pid()),
        "the banto's watcher keeps the lock"
    );
    run(s.lead().args(["post", "info", "--wake"]), Some("notice")).ok();
    let oa = a
        .wait_for(Duration::from_secs(5))
        .expect("the banto's watcher wakes");
    assert_eq!(oa.code, 2, "{}", oa.stderr);
}

/// The banto's clear and resume (SessionStart in the same terminal) update the banto's session_id and run. A Stop or a
/// startup with another session_id does not update it
#[test]
fn banto_session_moves_only_on_clear_or_resume() {
    let s = Sandbox::seeded();
    s.hc();
    let fsid = || -> Option<String> {
        s.db()
            .query_row("SELECT session_id FROM terms WHERE role='banto'", [], |r| {
                r.get(0)
            })
            .unwrap()
    };
    assert_eq!(fsid().as_deref(), Some(BANTO_SID), "register stores it");
    for (ev, src) in [("Stop", None), ("SessionStart", Some("startup"))] {
        let o = Bg::spawn(&mut watch_cmd(&s, BANTO_TERM), &watch_input("NEW", ev, src))
            .wait_for(Duration::from_secs(3))
            .expect("ends at once");
        assert_eq!(o.code, 0);
        assert_eq!(fsid().as_deref(), Some(BANTO_SID), "{ev}");
    }
    // a clear in another terminal does not update it
    let o = Bg::spawn(
        &mut watch_cmd(&s, "term-other"),
        &watch_input("NEW", "SessionStart", Some("clear")),
    )
    .wait_for(Duration::from_secs(3))
    .unwrap();
    assert_eq!(o.code, 0);
    assert_eq!(fsid().as_deref(), Some(BANTO_SID));
    // a clear in the same terminal updates it and its watcher runs; the watcher of the old session_id does not
    let mut w = Bg::spawn(
        &mut watch_cmd(&s, BANTO_TERM),
        &watch_input("NEW", "SessionStart", Some("clear")),
    );
    assert!(s.wait_until(Duration::from_secs(3), || lock_pid(&s) == Some(w.pid())));
    assert_eq!(fsid().as_deref(), Some("NEW"));
    let o = watch(&s).wait_for(Duration::from_secs(3)).unwrap();
    assert_eq!(o.code, 0, "the watcher of the old session_id does not run");
    run(s.lead().args(["post", "info", "--wake"]), Some("notice")).ok();
    assert_eq!(w.wait_for(Duration::from_secs(5)).unwrap().code, 2);
}

#[test]
fn banto_register_without_session_warns_and_watch_stays_quiet() {
    let s = Sandbox::new();
    s.hc();
    let mut c = s.cmd();
    c.env("HC_TERMINAL_ID", BANTO_TERM)
        .args(["banto", "register"]);
    let o = run(&mut c, None);
    o.ok();
    assert!(o.stdout.contains("watcher"), "{}", o.stdout);
    let o = watch(&s).wait_for(Duration::from_secs(3)).unwrap();
    assert_eq!(o.code, 0);
}

/// Writing to a pipe whose reader closed still exits 0 (stop) or 2 (watch)
#[test]
fn closed_pipes_do_not_break_the_exit_code() {
    use std::process::Stdio;
    let s = Sandbox::seeded();
    run(s.banto().args(["post", "request", JOB]), Some("x")).ok();
    let mut c = s.lead();
    c.args(["hook", "stop"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut ch = c.spawn().unwrap();
    drop(ch.stdout.take());
    write_stdin(&mut ch, &stop_input(SID, false));
    assert_eq!(ch.wait().unwrap().code(), Some(0));

    s.hc();
    run(s.lead().args(["post", "info", "--wake"]), Some("notice")).ok();
    let mut c = watch_cmd(&s, BANTO_TERM);
    c.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    drop(ch.stderr.take());
    write_stdin(&mut ch, &watch_input(BANTO_SID, "Stop", None));
    assert_eq!(ch.wait().unwrap().code(), Some(2));
}

// ---- child claudes and restarted claudes in the banto's terminal -----------------------------------

fn banto_sid(s: &Sandbox) -> Option<String> {
    s.db()
        .query_row("SELECT session_id FROM terms WHERE role='banto'", [], |r| {
            r.get(0)
        })
        .unwrap()
}

/// The watcher of a child claude (another pid) in the same terminal
fn child_watch_cmd(s: &Sandbox) -> std::process::Command {
    let mut c = watch_cmd(s, BANTO_TERM);
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), CHILD_PID.to_string());
    c
}

fn status_text(s: &Sandbox) -> String {
    let o = run(s.banto().arg("status"), None);
    o.ok();
    o.stdout
}

/// A resume or clear SessionStart from a child claude in the banto's terminal does not take the banto's session_id and
/// does not stop the banto's watcher
#[test]
fn child_claude_resume_or_clear_cannot_steal_banto_session() {
    for src in ["resume", "clear"] {
        let s = Sandbox::seeded();
        s.hc();
        let mut a = watch(&s);
        assert!(s.wait_until(Duration::from_secs(3), || lock_pid(&s) == Some(a.pid())));
        let ob = Bg::spawn(
            &mut child_watch_cmd(&s),
            &watch_input("CHILD-R", "SessionStart", Some(src)),
        )
        .wait_for(Duration::from_secs(3))
        .expect("the child's watcher ends at once");
        assert_eq!((ob.code, ob.stderr.as_str()), (0, ""), "{src}");
        assert_eq!(banto_sid(&s).as_deref(), Some(BANTO_SID), "{src}");
        assert_eq!(lock_pid(&s), Some(a.pid()), "{src}");
        run(s.lead().args(["post", "info", "--wake"]), Some("notice")).ok();
        let oa = a
            .wait_for(Duration::from_secs(5))
            .expect("the banto's watcher wakes");
        assert_eq!(oa.code, 2, "{src}: {}", oa.stderr);
        // the child's watcher does not make status say "not running" (the banto's claude is alive)
        assert!(
            !status_text(&s).contains("Banto watcher: not running"),
            "{src}"
        );
    }
}

/// The stable mark of the status line for a terminal banto with no live watcher
const WATCHER_DOWN: &str = "Watcher down";

/// A pid no process has (above every pid limit)
const DEAD_PID: &str = "2147483646";

fn put_watch_lock(s: &Sandbox, line: &str) {
    let dir = s.root().join(names::LOCKS_DIR);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("watch"), format!("{line}\n")).unwrap();
}

/// `bnt status` of the banto with the fake hc
fn status_text_hc(s: &Sandbox) -> String {
    let o = run(s.with_hc(&mut s.banto()).arg("status"), None);
    o.ok();
    o.stdout
}

/// An idle terminal banto whose watch lock holds a dead pid shows the down line in status; a live watcher clears it
#[test]
fn status_shows_dead_banto_watcher() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(BANTO_TERM, "idle");
    put_watch_lock(&s, DEAD_PID);
    assert!(status_text_hc(&s).contains(WATCHER_DOWN));
    let w = watch(&s);
    assert!(s.wait_until(Duration::from_secs(3), || lock_pid(&s) == Some(w.pid())));
    assert!(!status_text_hc(&s).contains(WATCHER_DOWN));
}

/// A banto in a turn has no watcher on purpose (the watcher ended when it woke the banto): no down line
#[test]
fn status_shows_no_watcher_line_while_banto_works() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(BANTO_TERM, "working");
    put_watch_lock(&s, DEAD_PID);
    assert!(!status_text_hc(&s).contains(WATCHER_DOWN));
}

/// With no banto registered there is no watcher to miss
#[test]
fn status_shows_no_watcher_line_without_banto() {
    let s = Sandbox::new();
    s.seed_job(JOB, "active");
    put_watch_lock(&s, DEAD_PID);
    assert!(!status_text(&s).contains(WATCHER_DOWN));
}

/// A watcher that ended silently because its session_id differs from the banto's stays in events and shows in status.
/// It goes away after register again
#[test]
fn mismatched_banto_watch_is_noted_and_shown_in_status() {
    let s = Sandbox::seeded();
    s.hc();
    // the banto's clear (the same claude) moves the session_id to NEW
    let w = Bg::spawn(
        &mut watch_cmd(&s, BANTO_TERM),
        &watch_input("NEW", "SessionStart", Some("clear")),
    );
    assert!(s.wait_until(Duration::from_secs(3), || lock_pid(&s) == Some(w.pid())));
    drop(w);
    // register again with the old CLAUDE_CODE_SESSION_ID of Bash (an unconfirmed case)
    run(s.banto().args(["banto", "register"]), None).ok();
    assert_eq!(banto_sid(&s).as_deref(), Some(BANTO_SID));
    assert!(!status_text(&s).contains("Banto watcher"));
    // the Stop watcher of the banto (NEW) ends silently on the mismatch
    run(s.lead().args(["post", "info", "--wake"]), Some("notice")).ok();
    let o = Bg::spawn(
        &mut watch_cmd(&s, BANTO_TERM),
        &watch_input("NEW", "Stop", None),
    )
    .wait_for(Duration::from_secs(3))
    .unwrap();
    assert_eq!((o.code, o.stderr.as_str()), (0, ""));
    let n: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM events WHERE actor='hook:watch' AND ev='note'
               AND json_extract(data,'$.op')='watch-mismatch'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    let st = status_text(&s);
    assert!(st.contains("Banto watcher: not running"), "{st}");
    assert!(st.contains("banto register"), "{st}");
    // brief shows it too
    let o = run(s.banto().args(["status", "--brief"]), None);
    assert!(
        o.stdout.contains("Banto watcher: not running"),
        "{}",
        o.stdout
    );
    // register again with the right session_id: it goes away and the watcher runs
    run(
        s.banto()
            .env("CLAUDE_CODE_SESSION_ID", "NEW")
            .args(["banto", "register"]),
        None,
    )
    .ok();
    assert!(!status_text(&s).contains("Banto watcher"));
    let o = Bg::spawn(
        &mut watch_cmd(&s, BANTO_TERM),
        &watch_input("NEW", "Stop", None),
    )
    .wait_for(Duration::from_secs(5))
    .unwrap();
    assert_eq!(o.code, 2, "{}", o.stderr);
}

/// When the banto restarted claude in the same terminal (the registered claude ended), the new claude's watcher does
/// not run (another pid) and status shows it
#[test]
fn restarted_banto_claude_is_shown_in_status_until_reregister() {
    let s = Sandbox::new();
    s.hc();
    s.seed_job(JOB, "active");
    // make the pid of an ended process the pid of the registered claude
    let mut gone = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    let gone_pid = gone.id();
    gone.wait().unwrap();
    run(
        s.banto()
            .env(names::env_var("DEV"), "1")
            .env(names::env_var("DEV_CLAUDE_PID"), gone_pid.to_string())
            .args(["banto", "register"]),
        None,
    )
    .ok();
    run(
        s.dev().args([
            "dev",
            "bind",
            "--job",
            JOB,
            "--role",
            "lead",
            "--bind",
            BIND,
            "--session",
            SID,
        ]),
        None,
    )
    .ok();
    run(s.lead().args(["post", "info", "--wake"]), Some("notice")).ok();
    for (ev, src) in [("SessionStart", Some("startup")), ("Stop", None)] {
        let o = Bg::spawn(
            &mut watch_cmd(&s, BANTO_TERM),
            &watch_input("RESTARTED", ev, src),
        )
        .wait_for(Duration::from_secs(3))
        .unwrap();
        assert_eq!(o.code, 0, "{ev}");
    }
    let st = status_text(&s);
    assert!(st.contains("Banto watcher: not running"), "{st}");
    assert!(st.contains("has ended"), "{st}");
    // register again from the new claude (here the test process): the watcher runs
    run(
        s.banto()
            .env("CLAUDE_CODE_SESSION_ID", "RESTARTED")
            .args(["banto", "register"]),
        None,
    )
    .ok();
    assert!(!status_text(&s).contains("Banto watcher"));
    let o = Bg::spawn(
        &mut watch_cmd(&s, BANTO_TERM),
        &watch_input("RESTARTED", "Stop", None),
    )
    .wait_for(Duration::from_secs(5))
    .unwrap();
    assert_eq!(o.code, 2, "{}", o.stderr);
}

// ---- redelivery by the watcher: a lead that ended its turn (done) and the input box ----------------

/// The watcher's minute stays the default (shortening it shortens the 30 minutes of undelivered too, and under load the
/// watcher would pass it and end). The post time is moved back a little over a minute to make it the first redelivery
fn watch_with_due_message(
    s: &Sandbox,
    kind: &str,
    sender: &str,
    recipient: &str,
    body: &str,
) -> (i64, Bg) {
    let at = banto_cli::timefmt::now_ms() - banto_cli::deliver::MINUTE_MS - 1000;
    let id = s.insert_message_at(kind, sender, recipient, body, at);
    let mut c = watch_cmd(s, BANTO_TERM);
    (id, Bg::spawn(&mut c, &watch_input(BANTO_SID, "Stop", None)))
}

#[test]
fn watch_redelivers_to_done_lead_clearing_own_leftover_wake() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "done");
    s.set_input(
        LEAD_TERM,
        &banto_cli::deliver::wake_text(&[(1, banto_cli::message::MessageKind::Answer)]),
    );
    let (id, _w) = watch_with_due_message(&s, "answer", "banto", "lead", "go with A");
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .delivery_count(id, Some("sent"))
            == 1),
        "delivered by the watcher's redelivery: {:?} {:?}",
        s.delivery_rows(id),
        s.hc_calls()
    );
    let sent = s.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].1.matches("new message").count(), 1, "{sent:?}");
    assert!(
        s.hc_calls()
            .iter()
            .any(|c| c.starts_with("keys") && c.ends_with(" ctrl+u")),
        "{:?}",
        s.hc_calls()
    );
}

/// When the child ends before reading stdin (under load the hook can panic and end first), the BrokenPipe of the write
/// does not fail the test (it judges by the child's exit code and output)
#[test]
fn write_stdin_tolerates_child_that_exited_without_reading() {
    use std::process::{Command, Stdio};
    let mut ch = Command::new("/bin/sh")
        .args(["-c", "exec 0<&-; exit 0"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // write after the child has ended (a pipe without a reader)
    let deadline = Instant::now() + Duration::from_secs(10);
    while ch.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the child does not end");
        std::thread::sleep(Duration::from_millis(10));
    }
    write_stdin(&mut ch, &"x".repeat(200_000));
    assert_eq!(ch.wait().unwrap().code(), Some(0));
}

// ---- the "not asked" lines per role ----------------------------------------------------------------

/// A config that removes other-decisions and pr-create (like the brief example), so the "not asked" lines show
const REMOVE_TWO: &str = "schema = 1\n[ask]\nremove = [\"pr-create\", \"other-decisions\"]\n";

/// The additionalContext of session-start with only the role (BANTO_ROLE; no binding)
fn role_context(s: &Sandbox, role: &str) -> String {
    let mut c = s.cmd();
    c.env(names::env_var("ROLE"), role)
        .env(names::env_var("JOB"), JOB);
    let o = run(
        c.args(["hook", "session-start"]),
        Some(&input(&json!({"session_id": "S1", "source": "startup"}))),
    );
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).expect(&o.stdout);
    v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The lines after "Not asked (removed in the config):"
fn removed_lines(text: &str) -> Vec<String> {
    text.lines()
        .skip_while(|l| !l.starts_with("Not asked (removed in the config):"))
        .skip(1)
        .take_while(|l| l.starts_with("- "))
        .map(str::to_string)
        .collect()
}

/// The always-ask lines (the `- ` lines before the "Not asked" heading)
fn ask_lines(text: &str) -> Vec<String> {
    text.lines()
        .skip_while(|l| !l.starts_with("Always-ask ("))
        .skip(1)
        .take_while(|l| l.starts_with("- "))
        .map(str::to_string)
        .collect()
}

#[test]
fn worker_and_reviewer_get_assumed_for_removed_items() {
    let s = Sandbox::new();
    s.write_config(REMOVE_TWO);
    let lead = role_context(&s, "lead");
    let lead_removed = removed_lines(&lead);
    assert_eq!(lead_removed.len(), 2, "{lead}");
    // the lead as before (tells in an info)
    assert!(
        lead_removed.iter().all(|l| l.contains("info")) && !lead.contains("ASSUMED"),
        "{lead}"
    );
    assert!(
        lead.contains(&{
            let a = banto_cli::config::ask_item("other-decisions").unwrap();
            format!("- other-decisions: {}. {}", a.what, a.when_removed)
        }),
        "{lead}"
    );
    for role in ["worker", "reviewer"] {
        let t = role_context(&s, role);
        let removed = removed_lines(&t);
        assert_eq!(removed.len(), 2, "{role}:\n{t}");
        for l in &removed {
            assert!(!l.contains("in an info"), "{role}: {l}");
        }
        // what to do is the same for both, so the heading says it
        let head = t
            .lines()
            .find(|l| l.starts_with("Not asked (removed in the config):"));
        assert!(head.is_some_and(|l| l.contains("ASSUMED")), "{role}:\n{t}");
        // the always-ask lines do not change by role
        assert_eq!(ask_lines(&t), ask_lines(&lead), "{role}");
    }
    // the SessionStart of a bound worker has the ASSUMED lines too
    s.seed_job(JOB, "active");
    s.bind(JOB, "worker", Some("t1"), BIND, None);
    let mut c = s.cmd();
    c.env(names::env_var("ROLE"), "worker")
        .env(names::env_var("JOB"), JOB)
        .env(names::env_var("TASK"), "t1")
        .env(names::env_var("BIND"), BIND)
        .env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), PARENT_PID.to_string());
    let o = run(
        c.args(["hook", "session-start"]),
        Some(&input(&json!({"session_id": "S9", "source": "startup"}))),
    );
    o.ok();
    assert!(!o.stdout.contains("in an info"), "{}", o.stdout);
    assert!(o.stdout.contains("ASSUMED"), "{}", o.stdout);
}

// ---- only messages that need an answer and urgent infos wake the banto --------------------------------

/// After making sure the watcher took the lock and is watching, no exit 2 comes for a while
fn assert_watch_stays_quiet(s: &Sandbox, w: &mut Bg, why: &str) {
    s.assert_watch_stays_quiet(w, why);
}

/// A lead stops on its usage limit (the alarm agent-limited): the watcher wakes the idle terminal banto with the alarm,
/// and the next watcher stays quiet while the alarm stays
#[test]
fn watch_wakes_once_for_a_new_alarm() {
    let s = Sandbox::seeded();
    s.hc();
    s.lead_turn_end(true);
    let o = watch(&s)
        .wait_for(Duration::from_secs(5))
        .expect("wakes and ends");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains(JOB), "{}", o.stderr);
    let mut w = watch(&s);
    assert_watch_stays_quiet(&s, &mut w, "the same alarm stays");
}

/// The banto tells the stopped lead to go on and its turn fails again, with no wake check between: the next watcher
/// wakes the banto for the second failure, and the one after it stays quiet
#[test]
fn watch_wakes_again_when_the_retried_turn_fails() {
    let s = Sandbox::seeded();
    s.hc();
    let woken = |why: &str| {
        let o = watch(&s).wait_for(Duration::from_secs(5)).expect(why);
        assert_eq!(o.code, 2, "{why}: {}", o.stderr);
        assert!(o.stderr.contains(JOB), "{why}: {}", o.stderr);
    };
    s.lead_turn_end(true);
    woken("the first failure");
    let go_on = serde_json::json!({
        "session_id": SID, "hook_event_name": "UserPromptSubmit", "prompt": "go on",
    });
    run(
        s.lead().args(["hook", names::HOOK_USER_PROMPT]),
        Some(&go_on.to_string()),
    )
    .ok();
    s.lead_turn_end(true);
    woken("the second failure");
    let mut w = watch(&s);
    assert_watch_stays_quiet(&s, &mut w, "the same failure stays");
}

fn post_info(s: &Sandbox, body: &str) {
    run(s.lead().args(["post", "info"]), Some(body)).ok();
}

/// An ordinary info (also `Decided:` and the later one) does not wake, whatever the job's state. A question wakes, and
/// inbox shows the question in full and each info bundled into one line
#[test]
fn watch_does_not_wake_on_plain_info_and_inbox_bundles_it() {
    let s = Sandbox::seeded();
    s.hc();
    post_info(&s, "notice\nthe second line is not in the bundle");
    post_info(&s, "Decided: named it foo\nundo: back to bar");
    post_info(&s, "Decided (later): swapped the order");
    s.db()
        .execute("UPDATE jobs SET state='held' WHERE name=?1", [JOB])
        .unwrap();
    let mut w = watch(&s);
    assert_watch_stays_quiet(&s, &mut w, "ordinary infos only: no wake");
    s.db()
        .execute("UPDATE jobs SET state='active' WHERE name=?1", [JOB])
        .unwrap();
    run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .ok();
    let o = w
        .wait_for(Duration::from_secs(5))
        .expect("a question wakes");
    assert_eq!(o.code, 2, "{}", o.stderr);
    let o = run(s.banto().arg("inbox"), None);
    o.ok();
    assert!(o.stdout.contains("## Decision 1:"), "{}", o.stdout);
    assert!(o.stdout.contains(&format!("{JOB} notice")), "{}", o.stdout);
    assert!(o.stdout.contains("named it foo"), "{}", o.stdout);
    assert!(
        !o.stdout.contains("the second line is not in the bundle"),
        "{}",
        o.stdout
    );
    assert!(!o.stdout.contains("undo: back to bar"), "{}", o.stdout);
}

#[test]
fn watch_wakes_on_info_posted_with_wake() {
    let s = Sandbox::seeded();
    s.hc();
    let mut w = watch(&s);
    run(s.lead().args(["post", "info", "--wake"]), Some("merged")).ok();
    let o = w
        .wait_for(Duration::from_secs(5))
        .expect("an info with --wake wakes");
    assert_eq!(o.code, 2, "{}", o.stderr);
}

/// The info of finish (here wait) wakes even without --wake. A `Decided:` info under the same conditions does not
#[test]
fn watch_wakes_on_finish_info_without_wake_flag() {
    let s = Sandbox::seeded();
    s.hc();
    post_info(&s, "Decided: named it foo");
    let mut w = watch(&s);
    assert_watch_stays_quiet(&s, &mut w, "a Decided: info does not wake");
    s.db()
        .execute("UPDATE jobs SET wait_ok=1 WHERE name=?1", [JOB])
        .unwrap();
    run(
        s.lead().args(["finish", "wait"]),
        Some("waiting for the PR"),
    )
    .ok();
    let o = w
        .wait_for(Duration::from_secs(5))
        .expect("the info of finish wakes");
    assert_eq!(o.code, 2, "{}", o.stderr);
}

/// done --digest marks done only the bundled infos that inbox showed; it does not touch questions, urgent infos or unread infos
#[test]
fn done_info_closes_only_read_bundled_info() {
    let s = Sandbox::seeded();
    post_info(&s, "notice 1");
    run(s.lead().args(["post", "info", "--wake"]), Some("urgent")).ok();
    run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .ok();
    run(s.banto().arg("inbox"), None).ok();
    post_info(&s, "notice 2 (not read yet)");
    run(s.banto().args(["done", "--digest"]), None).ok();
    let done: Vec<(String, String, bool)> = {
        let db = s.db();
        let mut st = db
            .prepare("SELECT kind, body, done_at IS NOT NULL FROM messages WHERE recipient='banto' ORDER BY id")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let flags: Vec<(&str, bool)> = done.iter().map(|(k, _, d)| (k.as_str(), *d)).collect();
    assert_eq!(
        flags,
        vec![
            ("info", true),
            ("info", false),
            ("question", false),
            ("info", false)
        ],
        "{done:?}"
    );
}

// ---- waking on a free slot and the queue -------------------------------------------------------------

/// Queues a kind scratch item (the title is `<short>-theme`)
fn queue_add(s: &Sandbox, short: &str) {
    run(
        s.banto().args([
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

/// Wakes the watcher with the limit and extra environment (seeded has one running job). The load average and free
/// space limits are fixed through the test switches (not the real machine's). `extra` overrides them after
fn queue_watch(s: &Sandbox, max: &str, extra: &[(&str, &str)]) -> Bg {
    let mut c = watch_cmd(s, BANTO_TERM);
    c.env(names::env_var("MAX_LEADS"), max);
    gate_env(&mut c, "0.5", "0");
    for (k, v) in extra {
        c.env(names::env_var(k), v);
    }
    Bg::spawn(&mut c, &watch_input(BANTO_SID, "Stop", None))
}

fn wake_line(n: u32, max: u32, id: i64, short: &str) -> String {
    format!(
        "{bin} free slot: leads {n}/{max}, queue {id} can start ({short}-theme). {bin} start --from-queue {id}",
        bin = names::BIN
    )
}

#[test]
fn watch_wakes_once_when_a_slot_is_free_and_queue_has_a_startable_item() {
    let s = Sandbox::seeded();
    s.hc();
    queue_add(&s, "qa");
    let o = queue_watch(&s, "4", &[])
        .wait_for(Duration::from_secs(5))
        .expect("wakes on a free slot and an item that can start");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains(&wake_line(1, 4, 1, "qa")), "{}", o.stderr);
    // no second wake for the same queue ID and the same free count
    let mut w = queue_watch(&s, "4", &[]);
    assert_watch_stays_quiet(&s, &mut w, "after waking for the same pair");
    // wakes when the head changes (cancel, then the next item)
    run(
        s.banto()
            .args(["queue", "cancel", "1", "--reason", "not needed"]),
        None,
    )
    .ok();
    queue_add(&s, "qb");
    let o = w
        .wait_for(Duration::from_secs(5))
        .expect("wakes for another item");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains(&wake_line(1, 4, 2, "qb")), "{}", o.stderr);
    // wakes for the same ID when the free count changes
    let o = queue_watch(&s, "5", &[])
        .wait_for(Duration::from_secs(5))
        .expect("wakes when the free count changes");
    assert!(o.stderr.contains(&wake_line(1, 5, 2, "qb")), "{}", o.stderr);
}

/// When the queue does not wake (nothing can start, hold, pause, load, free space, no lead slot), and that it wakes when
/// that clears. Checked one after another on the same ledger. The same queue ID and free count do not wake twice, so
/// each step that clears and wakes changes the limit (the free count)
#[test]
fn watch_does_not_wake_for_queue_until_startable() {
    let s = Sandbox::seeded();
    s.hc();
    // nothing queued
    let mut w = queue_watch(&s, "4", &[]);
    assert_watch_stays_quiet(&s, &mut w, "queue empty");
    drop(w);
    // only cancelled ones
    queue_add(&s, "qa");
    run(
        s.banto()
            .args(["queue", "cancel", "1", "--reason", "not needed"]),
        None,
    )
    .ok();
    let mut w = queue_watch(&s, "4", &[]);
    assert_watch_stays_quiet(&s, &mut w, "only cancelled ones");
    drop(w);

    // a held item does not wake; unhold wakes
    queue_add(&s, "qb");
    run(s.banto().args(["queue", "hold", "2"]), None).ok();
    let mut w = queue_watch(&s, "4", &[]);
    assert_watch_stays_quiet(&s, &mut w, "held item");
    run(s.banto().args(["queue", "unhold", "2"]), None).ok();
    let o = w.wait_for(Duration::from_secs(5)).expect("unhold wakes");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains(&wake_line(1, 4, 2, "qb")), "{}", o.stderr);

    // paused: no wake; resume wakes
    run(s.banto().args(["pause", "--reason", "maintenance"]), None).ok();
    let mut w = queue_watch(&s, "5", &[]);
    assert_watch_stays_quiet(&s, &mut w, "paused");
    run(s.banto().arg("resume"), None).ok();
    let o = w.wait_for(Duration::from_secs(5)).expect("resume wakes");
    assert!(o.stderr.contains(&wake_line(1, 5, 2, "qb")), "{}", o.stderr);

    // load and free space
    let mut w = queue_watch(&s, "6", &[("DEV_LOADAVG", "20.0")]);
    assert_watch_stays_quiet(&s, &mut w, "1-minute load average 20");
    drop(w);
    // the free space under the limit is the alarm space-low: it wakes the banto once, with no free slot
    let low = [("WORKTREE_MIN_FREE_MB", "999999999")];
    let o = queue_watch(&s, "6", &low)
        .wait_for(Duration::from_secs(5))
        .expect("the alarm wakes");
    assert!(
        !o.stderr.contains(&wake_line(1, 6, 2, "qb")),
        "{}",
        o.stderr
    );
    let mut w = queue_watch(&s, "6", &low);
    assert_watch_stays_quiet(&s, &mut w, "worktree free space under the limit");
    drop(w);
    // a load that cannot be read leans to not waking (start and worker lean to passing)
    let mut w = queue_watch(&s, "6", &[("DEV_LOADAVG", "unreadable")]);
    assert_watch_stays_quiet(&s, &mut w, "load average cannot be read");
    drop(w);
    // a load under the watcher's limit (gate limit - margin) wakes (no wake record while it did not wake)
    let o = queue_watch(&s, "6", &[("DEV_LOADAVG", "17.9")])
        .wait_for(Duration::from_secs(5))
        .expect("wakes when the load goes down");
    assert!(o.stderr.contains(&wake_line(1, 6, 2, "qb")), "{}", o.stderr);
    // with no threshold set there is no load gate: a high or unreadable load does not hold the wake back
    for (max, load) in [(7, "1000.0"), (8, "unreadable")] {
        let mut c = watch_cmd(&s, BANTO_TERM);
        c.env(names::env_var("MAX_LEADS"), max.to_string());
        gate_env(&mut c, load, "0").env_remove(names::env_var(names::LOAD_MAX));
        let o = Bg::spawn(&mut c, &watch_input(BANTO_SID, "Stop", None))
            .wait_for(Duration::from_secs(5))
            .expect("wakes with no load gate");
        assert!(
            o.stderr.contains(&wake_line(1, max, 2, "qb")),
            "{}",
            o.stderr
        );
    }

    // no lead slot
    let mut w = queue_watch(&s, "1", &[]);
    assert_watch_stays_quiet(&s, &mut w, "1 running job, limit 1");
    drop(w);
    // live lead terminals count too (the same count as start)
    for t in ["h1", "h2"] {
        s.set_status(t, "idle");
        s.set_labels(t, &json!({ names::label("role"): "lead" }));
    }
    let mut w = queue_watch(&s, "2", &[]);
    assert_watch_stays_quiet(&s, &mut w, "ledger 1 but 2 live lead terminals, limit 2");
}

/// When the watcher sees the load at or over the limit after waking, it drops the wake mark. When the load goes down, it
/// wakes again for the same pair
#[test]
fn watch_wakes_again_for_the_same_queue_item_after_the_load_gate_closed() {
    let s = Sandbox::seeded();
    s.hc();
    queue_add(&s, "qa");
    let o = queue_watch(&s, "4", &[("DEV_LOADAVG", "10")])
        .wait_for(Duration::from_secs(5))
        .expect("wakes at load 10");
    assert!(o.stderr.contains(&wake_line(1, 4, 1, "qa")), "{}", o.stderr);
    let mut w = queue_watch(&s, "4", &[("DEV_LOADAVG", "25")]);
    assert_watch_stays_quiet(&s, &mut w, "load 25");
    drop(w);
    let o = queue_watch(&s, "4", &[("DEV_LOADAVG", "10")])
        .wait_for(Duration::from_secs(5))
        .expect("after the gate closed, wakes again for the same pair when the load goes down");
    assert!(o.stderr.contains(&wake_line(1, 4, 1, "qa")), "{}", o.stderr);
}

/// While the ledger has a free slot but live lead terminals in hc fill it, it does not wake and does not remember the
/// pair as woken. When a terminal goes away, it wakes for the same pair (right after a job is done its lead terminal is still live)
#[test]
fn watch_wakes_for_queue_after_a_lingering_lead_terminal_goes() {
    let s = Sandbox::seeded();
    s.hc();
    queue_add(&s, "qa");
    for t in ["h1", "h2"] {
        s.set_status(t, "idle");
        s.set_labels(t, &json!({ names::label("role"): "lead" }));
    }
    let mut w = queue_watch(&s, "2", &[]);
    assert_watch_stays_quiet(&s, &mut w, "ledger 1 but 2 live lead terminals, limit 2");
    s.set_status("h2", "finished");
    // the watcher reads again when the ledger changes (the queued item is not the head, so the pair is the same)
    queue_add(&s, "qb");
    let o = w
        .wait_for(Duration::from_secs(5))
        .expect("wakes when a terminal goes away and frees a slot");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains(&wake_line(1, 2, 1, "qa")), "{}", o.stderr);
}

// ---- the banto's context breaks ---------------------------------------------------------------------

/// Writes a fake transcript (the earlier assistant lines are large; the usage of the last assistant line is `last`)
fn transcript(s: &Sandbox, last: u64) -> std::path::PathBuf {
    let p = s.dir.join("transcript.jsonl");
    let usage = |n: u64| json!({"input_tokens": n / 2, "cache_creation_input_tokens": n / 4, "cache_read_input_tokens": n - n / 2 - n / 4, "output_tokens": 10});
    let lines = [
        json!({"type": "assistant", "message": {"role": "assistant", "usage": usage(900_000)}}),
        json!({"type": "user", "message": {"role": "user", "content": "x"}}),
        json!({"type": "assistant", "message": {"role": "assistant", "usage": usage(last)}}),
        json!({"type": "system", "subtype": "stop_hook_summary"}),
    ];
    let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(&p, body).unwrap();
    p
}

/// The banto's Stop (the limit is 1k)
fn banto_stop(s: &Sandbox, tr: &std::path::Path) -> Out {
    let mut c = s.banto();
    c.env(names::env_var("CONTEXT_K"), "1")
        .args(["hook", "stop"]);
    let o = run(
        &mut c,
        Some(&input(
            &json!({"session_id": BANTO_SID, "hook_event_name": "Stop",
                            "stop_hook_active": false, "transcript_path": tr}),
        )),
    );
    o.ok();
    o
}

#[test]
fn banto_stop_blocks_once_over_the_threshold() {
    let s = Sandbox::seeded();
    let tr = transcript(&s, 5_000);
    let r = block_reason(&banto_stop(&s, &tr)).expect("blocks over the limit");
    assert!(r.contains("banto handoff --file"), "{r}");
    assert_eq!(block_reason(&banto_stop(&s, &tr)), None, "no second block");
}

#[test]
fn banto_stop_below_the_threshold_does_nothing() {
    let s = Sandbox::seeded();
    let tr = transcript(&s, 500);
    assert_eq!(block_reason(&banto_stop(&s, &tr)), None);
}

#[test]
fn banto_stop_waits_while_a_question_is_unanswered() {
    let s = Sandbox::seeded();
    run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .ok();
    let tr = transcript(&s, 5_000);
    assert_eq!(block_reason(&banto_stop(&s, &tr)), None);
}

const MEMO_OK: &str =
    "## Where we left off\nworking on A\n\n## On hold\nnone\n\n## User preferences\nshort\n";

fn handoff(s: &Sandbox, body: &str) -> Out {
    let p = s.dir.join("memo.md");
    std::fs::write(&p, body).unwrap();
    run(s.banto().args(["banto", "handoff", "--file"]).arg(&p), None)
}

#[test]
fn handoff_refuses_missing_heading_and_keeps_one_previous_memo() {
    let s = Sandbox::seeded();
    let dir = s.root().join(names::BANTO_DIR);
    let o = handoff(&s, "## Where we left off\nA\n\n## On hold\nnone\n");
    assert_ne!(o.code, 0);
    assert!(o.stderr.contains("User preferences"), "{}", o.stderr);
    assert!(!dir.join(names::HANDOFF_FILE).exists());

    handoff(&s, MEMO_OK).ok();
    let second = MEMO_OK.replace("working on A", "working on B");
    handoff(&s, &second).ok();
    assert_eq!(
        std::fs::read_to_string(dir.join(names::HANDOFF_FILE)).unwrap(),
        second
    );
    assert_eq!(
        std::fs::read_to_string(dir.join(names::HANDOFF_PREV_FILE)).unwrap(),
        MEMO_OK
    );
    assert!(dir.join(names::HANDOFF_PENDING_FILE).exists());
}

/// The banto's SessionStart (no BANTO_ROLE; the pid fixed to PARENT_PID)
fn banto_session_start(s: &Sandbox, sid: &str, source: &str) -> Out {
    let mut c = s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), PARENT_PID.to_string())
        .args(["hook", "session-start"]);
    let o = run(
        &mut c,
        Some(&input(
            &json!({"session_id": sid, "source": source, "hook_event_name": "SessionStart"}),
        )),
    );
    o.ok();
    o
}

/// The banto's SessionStart gives no permission mode warning even when `permission_mode` is default (the field does
/// not come in practice; only UserPromptSubmit warns)
#[test]
fn banto_session_start_does_not_warn_about_mode() {
    let s = Sandbox::new();
    let v = json!({"session_id": "S1", "source": "startup", "hook_event_name": "SessionStart",
        "permission_mode": "default"});
    let o = run(s.banto().args(["hook", "session-start"]), Some(&input(&v)));
    o.ok();
    assert!(
        !context_of(&o)
            .unwrap_or_default()
            .contains("permission mode")
    );
}

/// When the banto is not in auto, UserPromptSubmit tells too. In auto, or without the field, it stays silent as before.
/// Another session without a role (the user's own claude, or a session of another program on the same machine) is not
/// the banto and is told nothing
#[test]
fn banto_user_prompt_warns_when_not_auto() {
    let s = Sandbox::seeded();
    let prompt = |sid: &str, mode: Option<&str>| {
        let mut v =
            json!({"session_id": sid, "hook_event_name": "UserPromptSubmit", "prompt": "go on"});
        if let Some(m) = mode {
            v["permission_mode"] = json!(m);
        }
        let mut c = s.cmd();
        c.env("CLAUDE_CODE_SESSION_ID", sid)
            .args(["hook", "user-prompt"]);
        let o = run(&mut c, Some(&input(&v)));
        o.ok();
        o.stdout
    };
    let v: Value = serde_json::from_str(prompt(BANTO_SID, Some("default")).trim()).unwrap();
    assert!(
        v["hookSpecificOutput"]["additionalContext"].is_string(),
        "{v}"
    );
    assert_eq!(prompt(BANTO_SID, Some("auto")), "");
    assert_eq!(prompt(BANTO_SID, None), "");
    assert_eq!(prompt("another-session", Some("default")), "");
}

/// Waking again: with the handoff note's mark, the clear SessionStart gets the note and the unread count, and the
/// banto's registration moves to the new conversation. A second SessionStart does not get them
#[test]
fn banto_wake_reads_the_memo_once_and_registers() {
    let s = Sandbox::new();
    s.seed_job(JOB, "active");
    s.bind(JOB, "lead", None, BIND, Some(SID));
    let mut c = s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), PARENT_PID.to_string())
        .args(["banto", "register"]);
    run(&mut c, None).ok();
    run(s.lead().args(["post", "info"]), Some("notice")).ok();
    // handoff runs from the registered claude (PARENT_PID) too (the banto role also checks the pid)
    let p = s.dir.join("memo.md");
    std::fs::write(
        &p,
        MEMO_OK.replace("working on A", "counting swallow nests"),
    )
    .unwrap();
    let mut c = s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), PARENT_PID.to_string())
        .args(["banto", "handoff", "--file"])
        .arg(&p);
    run(&mut c, None).ok();

    let ctx = context_of(&banto_session_start(&s, "NEW", "clear")).expect("the note is in");
    assert!(ctx.contains("counting swallow nests"), "{ctx}");
    assert!(ctx.contains("Unread for the banto: 1"), "{ctx}");
    assert_eq!(banto_sid(&s).as_deref(), Some("NEW"));

    let again = context_of(&banto_session_start(&s, "NEW2", "clear")).unwrap_or_default();
    assert!(!again.contains("counting swallow nests"), "{again}");
}

/// Waking again while another banto is alive: the registration is refused and the handoff mark stays as it was. After
/// that banto has ended, the next SessionStart gets the note and the mark is gone. The SDK banto's SessionStart is used:
/// its conversation is found in convs, so only the registration itself refuses
#[test]
fn banto_wake_refused_by_a_live_banto_keeps_the_mark() {
    use std::os::unix::process::CommandExt;
    let s = Sandbox::new();
    // the other banto's claude: alive until it is dropped
    let mut other = std::process::Command::new("/bin/cat");
    other.env_clear().process_group(0);
    let other = Bg::spawn(&mut other, "");
    let other_pid = other.pid().to_string();
    let as_other = |c: &mut std::process::Command| {
        c.env(names::env_var("DEV"), "1")
            .env(names::env_var("DEV_CLAUDE_PID"), &other_pid);
    };
    let mut c = s.banto();
    as_other(&mut c);
    run(c.args(["banto", "register"]), None).ok();
    let p = s.dir.join("memo.md");
    std::fs::write(&p, MEMO_OK.replace("working on A", "sorting acorns")).unwrap();
    let mut h = s.banto();
    as_other(&mut h);
    run(h.args(["banto", "handoff", "--file"]).arg(&p), None).ok();
    let mark = s
        .root()
        .join(names::BANTO_DIR)
        .join(names::HANDOFF_PENDING_FILE);
    let before = std::fs::read(&mark).unwrap();
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, sock)
             VALUES ('NEW', 'term-sdk-1', NULL, 'banto', 'sdk', 1, '/work', '/no/such.sock')",
            [],
        )
        .unwrap();
    let wake = || {
        let mut c = s.cmd();
        c.env(names::env_var("DEV"), "1")
            .env(names::env_var("DEV_CLAUDE_PID"), PARENT_PID.to_string())
            .env(names::env_var(names::SURFACE), "sdk")
            .args(["hook", "session-start"]);
        let o = run(
            &mut c,
            Some(&input(
                &json!({"session_id": "NEW", "source": "startup", "hook_event_name": "SessionStart"}),
            )),
        );
        o.ok();
        context_of(&o).unwrap_or_default()
    };

    let refused = wake();
    assert!(!refused.contains("sorting acorns"), "{refused}");
    assert_eq!(std::fs::read(&mark).ok(), Some(before));

    drop(other);
    let woke = wake();
    assert!(woke.contains("sorting acorns"), "{woke}");
    assert!(!mark.exists());
}

/// Registers the banto with PARENT_PID, puts a handoff note, then wakes it again with the clear SessionStart (NEW)
fn banto_cleared_after_handoff() -> Sandbox {
    let s = Sandbox::new();
    s.hc();
    s.seed_job(JOB, "active");
    s.bind(JOB, "lead", None, BIND, Some(SID));
    let mut c = s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), PARENT_PID.to_string())
        .args(["banto", "register"]);
    run(&mut c, None).ok();
    // the role is also checked by the pid of the registered claude, so put it from the same pid
    let p = s.dir.join("memo.md");
    std::fs::write(&p, MEMO_OK).unwrap();
    let mut h = s.banto();
    h.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), PARENT_PID.to_string())
        .args(["banto", "handoff", "--file"])
        .arg(&p);
    run(&mut h, None).ok();
    assert!(context_of(&banto_session_start(&s, "NEW", "clear")).is_some());
    s
}

/// The watcher of the banto's claude (PARENT_PID)
fn banto_watch(s: &Sandbox, event: &str, source: Option<&str>) -> Bg {
    let mut c = watch_cmd(s, BANTO_TERM);
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), PARENT_PID.to_string());
    Bg::spawn(&mut c, &watch_input("NEW", event, source))
}

/// Waking again after /clear: even with nothing unread, the SessionStart watcher wakes once
#[test]
fn watch_kicks_the_banto_once_after_clear_with_handoff() {
    let s = banto_cleared_after_handoff();
    let o = banto_watch(&s, "SessionStart", Some("clear"))
        .wait_for(Duration::from_secs(5))
        .expect("wakes again");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(
        o.stderr.contains("handoff memo (it is in the context)"),
        "{}",
        o.stderr
    );
}

/// When the user sent first and the turn went round (the Stop watcher ran first), the SessionStart watcher does not wake
#[test]
fn watch_does_not_kick_after_the_turn_already_ran() {
    let s = banto_cleared_after_handoff();
    let mut stop = banto_watch(&s, "Stop", None);
    assert!(s.wait_until(Duration::from_secs(5), || lock_pid(&s) == Some(stop.pid())));
    let mut w = banto_watch(&s, "SessionStart", Some("clear"));
    assert_watch_stays_quiet(&s, &mut w, "no wake after the turn went round");
    assert_ne!(
        stop.wait_for(Duration::from_secs(5)).map(|o| o.code),
        Some(2)
    );
}

/// A /clear with no handoff note: with nothing unread the new conversation gets nothing; with an unread message it
/// gets a start context and the SessionStart watcher wakes it once
#[test]
fn banto_clear_without_note_tells_of_unread() {
    let s = Sandbox::new();
    s.hc();
    s.seed_job(JOB, "active");
    s.bind(JOB, "lead", None, BIND, Some(SID));
    let mut c = s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), PARENT_PID.to_string())
        .args(["banto", "register"]);
    run(&mut c, None).ok();
    assert_eq!(context_of(&banto_session_start(&s, "EMPTY", "clear")), None);

    run(s.lead().args(["post", "info"]), Some("notice")).ok();
    assert!(context_of(&banto_session_start(&s, "NEW", "clear")).is_some());
    let o = banto_watch(&s, "SessionStart", Some("clear"))
        .wait_for(Duration::from_secs(5))
        .expect("wakes again");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains("no handoff memo"), "{}", o.stderr);
    assert!(
        !o.stderr.contains("go on from the handoff memo"),
        "{}",
        o.stderr
    );
}

/// A /clear with no handoff note of a claude that is not the banto gets no context, even with unread messages for the
/// banto and while another process holds the ledger's write lock
#[test]
fn clear_without_note_of_another_claude_gives_nothing() {
    let s = Sandbox::seeded();
    run(s.lead().args(["post", "info"]), Some("notice")).ok();
    let lock = s.db();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    for term in [None, Some("another-term")] {
        let mut c = s.cmd();
        if let Some(t) = term {
            c.env("HC_TERMINAL_ID", t);
        }
        c.args(["hook", "session-start"]);
        let o = run(
            &mut c,
            Some(&input(
                &json!({"session_id": "OTHER", "source": "clear", "hook_event_name": "SessionStart"}),
            )),
        );
        o.ok();
        assert_eq!(context_of(&o), None, "{term:?}");
    }
    lock.execute_batch("ROLLBACK").unwrap();
}

/// Waking again: while the registered banto's claude (this test process) is alive, the startup of another claude does
/// not overwrite the registration and returns a failure warning
#[test]
fn banto_wake_does_not_take_over_live_banto() {
    let s = Sandbox::new();
    run(s.banto().args(["banto", "register"]), None).ok();
    let p = s.dir.join("memo.md");
    std::fs::write(&p, MEMO_OK).unwrap();
    run(s.banto().args(["banto", "handoff", "--file"]).arg(&p), None).ok();
    let mut c = s.banto();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), "41004")
        .args(["hook", "session-start"]);
    let o = run(
        &mut c,
        Some(&input(
            &json!({"session_id": "OTHER", "source": "startup", "hook_event_name": "SessionStart"}),
        )),
    );
    o.ok();
    let ctx = context_of(&o).expect("the warning is in");
    assert!(ctx.contains("failed"), "{ctx}");
    assert_eq!(banto_sid(&s).as_deref(), Some(BANTO_SID));
}

// ---- the approval notice ----------------------------------------------------------------------------

/// A fake transcript (the text of the last assistant line is `text`; small usage, so no context break)
fn transcript_text(s: &Sandbox, text: &str) -> std::path::PathBuf {
    let p = s.dir.join("transcript-notify.jsonl");
    let usage = json!({"input_tokens": 10, "output_tokens": 10});
    let lines = [
        json!({"type": "user", "message": {"role": "user", "content": "merge it"}}),
        json!({"type": "assistant", "message": {"role": "assistant", "usage": usage,
            "content": [{"type": "text", "text": text}]}}),
        json!({"type": "system", "subtype": "stop_hook_summary"}),
    ];
    let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(&p, body).unwrap();
    p
}

fn banto_stop_plain(s: &Sandbox, tr: &std::path::Path) -> Out {
    let o = run(
        s.banto().args(["hook", "stop"]),
        Some(&input(
            &json!({"session_id": BANTO_SID, "hook_event_name": "Stop",
                            "stop_hook_active": false, "transcript_path": tr}),
        )),
    );
    o.ok();
    o
}

/// The banto's conversation that recorded an approval: a reply without the fixed line is blocked, one with it passes. A conversation without an approval passes
#[test]
fn banto_stop_makes_the_approval_line_reach_the_reply() {
    let s = Sandbox::seeded();
    let tr = transcript_text(&s, "Going on with the merge.");
    assert_eq!(
        block_reason(&banto_stop_plain(&s, &tr)),
        None,
        "passes without an approval"
    );
    let q = run(
        s.lead().args(["post", "question"]),
        Some(&asking_body("merge", false)),
    );
    q.ok();
    let qid = q.message_id().to_string();
    s.approve_button(JOB);
    run(
        s.banto()
            .args(["post", "answer", &qid, "--approve", "merge"]),
        Some("go on"),
    )
    .ok();
    assert!(
        block_reason(&banto_stop_plain(&s, &tr)).is_some(),
        "a reply without the line is blocked"
    );
    let line = format!("Recorded as approval: {JOB} merge via=button");
    let tr = transcript_text(&s, &format!("Going on with the merge.\n{line}\n"));
    assert_eq!(
        block_reason(&banto_stop_plain(&s, &tr)),
        None,
        "a reply with the line passes"
    );
}

/// After `[[delegate]]` changes, the banto's Stop blocks once with "the delegation config changed" and names the changed items
#[test]
fn banto_stop_tells_delegate_config_change_once() {
    let s = Sandbox::seeded();
    let tr = transcript_text(&s, "Going on.");
    let conf = |until: &str, core: &str| {
        s.write_config(&format!(
            "[[delegate]]\nname = \"docs\"\napprove = [\"merge\"]\nrepos = [\"/r\"]\nuntil = {until}\nwhy = \"w\"\n{core}\n[[delegate]]\nname = \"keep\"\napprove = [\"merge\"]\nrepos = [\"/k\"]\nuntil = 2099-12-31\nwhy = \"w\"\n"
        ));
    };
    let changed = |o: &Out| {
        block_reason(o)
            .filter(|r| r.contains("Delegation changed"))
            .map(|r| {
                let line = r
                    .lines()
                    .find(|l| l.contains("Delegation changed"))
                    .unwrap()
                    .to_string();
                (line.contains("docs"), line.contains("keep"))
            })
    };
    assert_eq!(
        changed(&banto_stop_plain(&s, &tr)),
        None,
        "passes without the config"
    );
    conf("2099-12-31", "");
    assert_eq!(changed(&banto_stop_plain(&s, &tr)), Some((true, true)));
    assert_eq!(
        changed(&banto_stop_plain(&s, &tr)),
        None,
        "nothing for the same config"
    );
    conf("2098-12-31", "");
    assert_eq!(
        changed(&banto_stop_plain(&s, &tr)),
        Some((true, false)),
        "only the changed items"
    );
    conf("2098-12-31", "core = [\"internal/answer/**\"]\n");
    assert_eq!(
        changed(&banto_stop_plain(&s, &tr)),
        Some((true, false)),
        "a change of core alone"
    );
}

/// The line of the banto's Stop that names what the config asks about now and before
fn ask_list_line(o: &Out) -> Option<String> {
    let r = block_reason(o)?;
    let line = r.lines().find(|l| l.starts_with("Always-ask list"))?;
    Some(line.to_string())
}

/// An item that the config takes off the always-ask list is told once, and so is one that comes back. The first Stop has
/// no record and passes
#[test]
fn banto_stop_tells_a_change_of_the_always_ask_list_once() {
    let s = Sandbox::seeded();
    let tr = transcript_text(&s, "Going on.");
    let stop = || banto_stop_plain(&s, &tr);
    s.write_config("[ask]\nremove = [\"pr-create\"]\n");
    assert_eq!(block_reason(&stop()), None, "no record yet");

    s.write_config("[ask]\nremove = [\"pr-create\", \"main-merge\"]\n");
    assert_eq!(
        ask_list_line(&stop()).as_deref(),
        Some("Always-ask list of the config changed: no longer asked: main-merge")
    );
    assert_eq!(block_reason(&stop()), None, "told once");

    s.write_config("[ask]\nremove = [\"billing\"]\n");
    assert_eq!(
        ask_list_line(&stop()).as_deref(),
        Some(
            "Always-ask list of the config changed: no longer asked: billing; asked again: main-merge, pr-create"
        )
    );
    assert_eq!(block_reason(&stop()), None, "told once");
}

/// A config that cannot be read tells nothing and keeps the record: the next readable one is compared with the list
/// before it. The same list in another order is no change
#[test]
fn banto_stop_compares_the_always_ask_list_over_a_broken_config() {
    let s = Sandbox::seeded();
    let tr = transcript_text(&s, "Going on.");
    let stop = || banto_stop_plain(&s, &tr);
    s.write_config("[ask]\nremove = [\"pr-create\", \"main-merge\"]\n");
    assert_eq!(block_reason(&stop()), None, "no record yet");
    s.write_config("[ask\n");
    assert_eq!(block_reason(&stop()), None, "a broken config");
    s.write_config(
        "# a comment\n[ask]\nchannel = \"ledger\"\nremove = [\"main-merge\", \"pr-create\"]\n",
    );
    assert_eq!(block_reason(&stop()), None, "the same list");
    s.write_config("[ask\n");
    assert_eq!(block_reason(&stop()), None, "a broken config");
    s.write_config("[ask]\nremove = [\"pr-create\"]\n");
    assert_eq!(
        ask_list_line(&stop()).as_deref(),
        Some("Always-ask list of the config changed: asked again: main-merge")
    );
}

/// A change of the delegation and of the always-ask list at once come in one block, and a continuation
/// (stop_hook_active) neither tells them nor uses them up
#[test]
fn banto_stop_tells_both_config_changes_in_one_block() {
    let s = Sandbox::seeded();
    let tr = transcript_text(&s, "Going on.");
    assert_eq!(block_reason(&banto_stop_plain(&s, &tr)), None);
    s.write_config(
        "[ask]\nremove = [\"main-merge\"]\n[[delegate]]\nname = \"docs\"\napprove = [\"merge\"]\nrepos = [\"/r\"]\nuntil = 2099-12-31\nwhy = \"w\"\n",
    );
    let active = run(
        s.banto().args(["hook", "stop"]),
        Some(&input(
            &json!({"session_id": BANTO_SID, "hook_event_name": "Stop",
                            "stop_hook_active": true, "transcript_path": tr}),
        )),
    );
    active.ok();
    assert_eq!(block_reason(&active), None, "a continuation");
    let r = block_reason(&banto_stop_plain(&s, &tr)).expect("blocks");
    assert!(r.contains("Delegation changed: docs"), "{r}");
    assert!(r.contains("no longer asked: main-merge"), "{r}");
    assert_eq!(block_reason(&banto_stop_plain(&s, &tr)), None, "told once");
}

// ---- next steps in the banto's reply that have no row in bnt -----------------------------------------

/// The banto's Stop with the next-steps heading set, for a reply that ends with `steps` under that heading
fn banto_stop_next(s: &Sandbox, steps: &str, active: bool) -> Out {
    let tr = transcript_text(s, &format!("Merged.\n\n**Next steps**\n{steps}\n"));
    let o = run(
        s.banto()
            .env(names::env_var(names::NEXT_STEPS_HEAD), "## Next steps")
            .args(["hook", "stop"]),
        Some(&input(
            &json!({"session_id": BANTO_SID, "hook_event_name": "Stop",
                            "stop_hook_active": active, "transcript_path": tr}),
        )),
    );
    o.ok();
    o
}

/// A next step with no ID is blocked and named; in a continuation (stop_hook_active) it passes
#[test]
fn banto_stop_blocks_a_next_step_without_an_id_once() {
    let s = Sandbox::seeded();
    let r = block_reason(&banto_stop_next(&s, "- fill the PR numbers", false))
        .expect("blocks a step with no ID");
    assert!(r.contains("fill the PR numbers"), "{r}");
    assert_eq!(
        block_reason(&banto_stop_next(&s, "- fill the PR numbers", true)),
        None,
        "no block in the continuation"
    );
}

/// A step that carries q<N> of a queued item passes; once that item is cancelled, the same step is blocked again
#[test]
fn banto_stop_counts_only_a_live_queue_item_as_recorded() {
    let s = Sandbox::seeded();
    queue_add(&s, "qa");
    let step = "- fill the PR numbers (q1)";
    assert_eq!(block_reason(&banto_stop_next(&s, step, false)), None);
    run(
        s.banto()
            .args(["queue", "cancel", "1", "--reason", "not needed"]),
        None,
    )
    .ok();
    assert!(
        block_reason(&banto_stop_next(&s, step, false)).is_some(),
        "a cancelled item does not count"
    );
}

// ---- asks whose answer was not passed on to the lead -------------------------------------------------

/// Posts a lead's question and puts an ask that refers to that message in the ledger (state `state`). Returns the message ID
fn question_with_ask(s: &Sandbox, state: &str) -> i64 {
    question_n_with_ask(s, state, 1)
}

/// [`question_with_ask`] with a question of `n` decisions (a body that differs from the other questions)
fn question_n_with_ask(s: &Sandbox, state: &str, n: usize) -> i64 {
    let q = run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(n, false)),
    );
    q.ok();
    let qid = q.message_id();
    s.db()
        .execute(
            r#"INSERT INTO asks(at, job, ref, asker, questions, state, answers, answered_at, answered_by)
               VALUES (1, ?1, ?2, 'banto',
               '[{"question":"q1","header":"","options":[{"label":"A","description":""}],"recommend_index":1,"multi_select":false}]',
               ?3, CASE WHEN ?3='answered' THEN '[{"question":"q1","answer":"A"}]' END,
               CASE WHEN ?3='answered' THEN 2 END, CASE WHEN ?3='answered' THEN 'ui' END)"#,
            rusqlite::params![JOB, qid, state],
        )
        .unwrap();
    qid
}

/// While the message of an ask the user answered has no post answer, it blocks and names the message ID. After post answer it passes
#[test]
fn banto_stop_blocks_until_the_answered_ask_is_relayed() {
    let s = Sandbox::seeded();
    let tr = transcript_text(&s, "Going on.");
    let qid = question_with_ask(&s, "answered");
    let r = block_reason(&banto_stop_plain(&s, &tr)).expect("blocks on an answer not passed on");
    assert!(r.contains(&qid.to_string()), "{r}");
    run(s.banto().arg("inbox"), None).ok();
    run(
        s.banto().args(["post", "answer", &qid.to_string()]),
        Some("go with A"),
    )
    .ok();
    assert_eq!(block_reason(&banto_stop_plain(&s, &tr)), None);
}

/// Besides a post answer, an answered ask counts as relayed when its message is done, its job is done, or a newer
/// ask is on the same message: each one alone lets the banto's Stop pass
#[test]
fn banto_stop_passes_once_the_answered_ask_is_relayed_in_any_way() {
    let ways: [(&str, &str); 3] = [
        (
            "the message is done",
            "UPDATE messages SET read_at=2, done_at=2 WHERE id=?1",
        ),
        (
            "the job is done",
            "UPDATE jobs SET state='done' WHERE name=(SELECT job FROM messages WHERE id=?1)",
        ),
        (
            "a newer ask is on the message",
            r#"INSERT INTO asks(at, job, ref, asker, questions, state)
               SELECT 3, job, id, 'banto', '[{"question":"q2","header":"","options":[],"multi_select":false}]', 'open'
               FROM messages WHERE id=?1"#,
        ),
    ];
    for (why, sql) in ways {
        let s = Sandbox::seeded();
        let tr = transcript_text(&s, "Going on.");
        let qid = question_with_ask(&s, "answered");
        assert!(
            block_reason(&banto_stop_plain(&s, &tr)).is_some(),
            "{why}: blocks before"
        );
        s.db().execute(sql, [qid]).unwrap();
        assert_eq!(block_reason(&banto_stop_plain(&s, &tr)), None, "{why}");
    }
}

/// An open ask or an info only passes. On the same ledger, it blocks when the answer comes
#[test]
fn banto_stop_passes_open_asks_and_info_then_blocks_once_answered() {
    let s = Sandbox::seeded();
    let tr = transcript_text(&s, "Going on.");
    run(s.lead().args(["post", "info"]), Some("progress so far")).ok();
    let qid = question_with_ask(&s, "open");
    assert_eq!(block_reason(&banto_stop_plain(&s, &tr)), None);
    s.db()
        .execute(
            r#"UPDATE asks SET state='answered', answers='[{"question":"q1","answer":"A"}]', answered_at=2 WHERE ref=?1"#,
            [qid],
        )
        .unwrap();
    let r = block_reason(&banto_stop_plain(&s, &tr)).expect("blocks when the answer comes");
    assert!(r.contains("a1"), "{r}");
}

/// Marks the open ask on message `qid` answered by the user
fn answer_ask(s: &Sandbox, qid: i64) {
    s.db()
        .execute(
            r#"UPDATE asks SET state='answered', answers='[{"question":"q1","answer":"A"}]', answered_at=2, answered_by='ui' WHERE ref=?1"#,
            [qid],
        )
        .unwrap();
}

/// One answered, unrelayed ask blocks the first normal Stop only; a second ask answered later blocks the next Stop once
#[test]
fn banto_stop_blocks_once_per_unrelayed_ask() {
    let s = Sandbox::seeded();
    let tr = transcript_text(&s, "Going on.");
    let q1 = question_with_ask(&s, "answered");
    let r = block_reason(&banto_stop_plain(&s, &tr)).expect("the first Stop blocks");
    assert!(r.contains(&q1.to_string()), "{r}");
    assert_eq!(block_reason(&banto_stop_plain(&s, &tr)), None);
    let q2 = question_n_with_ask(&s, "open", 2);
    assert_eq!(block_reason(&banto_stop_plain(&s, &tr)), None);
    answer_ask(&s, q2);
    let r = block_reason(&banto_stop_plain(&s, &tr)).expect("a newly answered ask blocks");
    assert!(
        r.contains(&q1.to_string()) && r.contains(&q2.to_string()),
        "{r}"
    );
    assert_eq!(block_reason(&banto_stop_plain(&s, &tr)), None);
}

/// An ask with a smaller ID answered after a larger one was named still blocks the Stop once
#[test]
fn banto_stop_blocks_once_for_an_ask_answered_out_of_order() {
    let s = Sandbox::seeded();
    let tr = transcript_text(&s, "Going on.");
    let q1 = question_with_ask(&s, "open");
    let q2 = question_n_with_ask(&s, "answered", 2);
    let r = block_reason(&banto_stop_plain(&s, &tr)).expect("the larger ask blocks");
    assert!(r.contains(&q2.to_string()), "{r}");
    assert_eq!(block_reason(&banto_stop_plain(&s, &tr)), None);
    answer_ask(&s, q1);
    let r = block_reason(&banto_stop_plain(&s, &tr)).expect("the smaller ask blocks");
    assert!(
        r.contains(&q1.to_string()) && r.contains(&q2.to_string()),
        "{r}"
    );
    assert_eq!(block_reason(&banto_stop_plain(&s, &tr)), None);
}

// ---- The hc status for an agent that does not report it -----------------------------------------

const WORKER_HC_TERM: &str = "t7";

/// The worker's command for `hook` with its hc terminal and the door file `door` that replaces its pty
fn worker_osc_hook(s: &Sandbox, door: &std::path::Path, hook: &str, v: &Value) {
    let mut c = s.worker("t1", WORKER_BIND, WORKER_SID);
    c.env("HC_TERMINAL_ID", WORKER_HC_TERM)
        .env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_CLAUDE_PID"), PARENT_PID.to_string())
        .env(names::env_var("DEV_CLAUDE_TTY"), door);
    run(s.with_hc(c.args(["hook", hook])), Some(&input(v))).ok();
}

/// The worker's pre-tool calls of `tools` in order, with hc showing `hc_word`; returns the bytes written to its pty
fn worker_pre_tool_osc(s: &Sandbox, hc_word: &str, tools: &[&str]) -> Vec<u8> {
    s.set_status(WORKER_HC_TERM, hc_word);
    let door = s.dir.join("worker-pty");
    std::fs::write(&door, b"").unwrap();
    for tool in tools {
        let v = json!({"session_id": WORKER_SID, "tool_name": tool, "tool_input": {}});
        worker_osc_hook(s, &door, "pre-tool", &v);
    }
    std::fs::read(&door).unwrap()
}

#[test]
fn pre_tool_writes_working_for_a_claude_that_does_not_report() {
    let s = worker_t1("worker");
    assert_eq!(
        worker_pre_tool_osc(&s, "unreported", &["Read"]),
        b"\x1b]7501;state=working:app=claude-code\x07".to_vec()
    );
}

#[test]
fn pre_tool_writes_nothing_for_a_claude_that_reports() {
    let s = worker_t1("worker");
    assert_eq!(
        worker_pre_tool_osc(&s, "reportedidle", &["Read"]),
        Vec::<u8>::new()
    );
}

/// The ask tool writes blocked on a question; the next tool writes working again
#[test]
fn pre_tool_of_the_ask_tool_writes_blocked_question() {
    let s = worker_t1("worker");
    assert_eq!(
        worker_pre_tool_osc(&s, "unreported", &["AskUserQuestion", "Read"]),
        b"\x1b]7501;state=blocked:kind=question:app=claude-code\x07\
          \x1b]7501;state=working:app=claude-code\x07"
            .to_vec()
    );
}

/// A permission prompt writes blocked on a permission after the decision of the first tool call
#[test]
fn permission_prompt_writes_blocked_permission() {
    let s = worker_t1("worker");
    worker_pre_tool_osc(&s, "unreported", &["Read"]);
    let door = s.dir.join("worker-pty");
    let v = json!({"session_id": WORKER_SID, "hook_event_name": "Notification",
                   "notification_type": "permission_prompt", "message": "Claude needs your permission to use Bash"});
    worker_osc_hook(&s, &door, "notification", &v);
    assert_eq!(
        std::fs::read(&door).unwrap(),
        b"\x1b]7501;state=working:app=claude-code\x07\
          \x1b]7501;state=blocked:kind=permission:app=claude-code\x07"
            .to_vec()
    );
}

// ---- The kept hook inputs (ev `names::HOOK_INPUT_EVENT`) ------------------------------------------------------

/// The rows of the kept hook inputs: job, actor and data, in the order they were written
fn hook_inputs(s: &Sandbox) -> Vec<(Option<String>, String, Value)> {
    let db = s.db();
    let mut st = db
        .prepare("SELECT job, actor, data FROM events WHERE ev=?1 ORDER BY seq")
        .unwrap();
    st.query_map([names::HOOK_INPUT_EVENT], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?))
    })
    .unwrap()
    .map(Result::unwrap)
    .map(|(job, actor, data)| (job, actor, serde_json::from_str(&data).unwrap()))
    .collect()
}

/// A StopFailure of the worker leaves one row: the names of all fields, and only the values that are short words,
/// numbers or bools. The paths, the ids and the message text are nowhere in it
#[test]
fn stop_failure_keeps_the_fields_and_the_short_values() {
    let s = worker_t1("worker");
    let v = json!({
        "session_id": WORKER_SID,
        "prompt_id": "prompt-0001",
        "transcript_path": "/home/user/.claude/projects/work/session.jsonl",
        "cwd": "/home/user/work",
        "scratchpad_dir": "/home/user/scratch",
        "permission_mode": "auto",
        "effort": {"level": "high"},
        "hook_event_name": "StopFailure",
        "error": "rate_limit",
        "error_details": "429 Too Many Requests",
        "last_assistant_message": "API Error: Rate limit reached",
        "resets_at": 1798160400,
        "retryable": true,
        "account": "someone",
    });
    run(
        s.worker("t1", WORKER_BIND, WORKER_SID)
            .args(["hook", names::HOOK_STOP_FAILURE]),
        Some(&input(&v)),
    )
    .ok();
    assert_eq!(
        hook_inputs(&s),
        vec![(
            Some(JOB.to_string()),
            "worker:t1".to_string(),
            json!({
                "hook": "stop-failure",
                "fields": [
                    "account", "cwd", "effort", "error", "error_details", "hook_event_name",
                    "last_assistant_message", "permission_mode", "prompt_id", "resets_at", "retryable",
                    "scratchpad_dir", "session_id", "transcript_path",
                ],
                "values": {
                    "error": "rate_limit",
                    "error_details": "429 Too Many Requests",
                    "hook_event_name": "StopFailure",
                    "permission_mode": "auto",
                    "resets_at": 1798160400,
                    "retryable": true,
                },
            })
        )]
    );
}

/// The end of the banto's wait for its usage limit leaves one row with no job, and tells the banto nothing. Another
/// notification type leaves no row
#[test]
fn quota_notification_of_the_banto_keeps_a_row_and_tells_nobody() {
    let s = Sandbox::seeded();
    let messages = s.message_count();
    for kind in ["idle_prompt", "quota_auto_resume_stale"] {
        let v = json!({
            "session_id": BANTO_SID,
            "transcript_path": "/home/user/.claude/projects/work/session.jsonl",
            "cwd": "/home/user/work",
            "hook_event_name": "Notification",
            "notification_type": kind,
            "title": "Usage limit",
            "message": "Your usage limit has reset",
        });
        run(
            s.banto().args(["hook", names::HOOK_NOTIFICATION]),
            Some(&input(&v)),
        )
        .ok();
    }
    assert_eq!(
        hook_inputs(&s),
        vec![(
            None,
            "banto".to_string(),
            json!({
                "hook": "notification",
                "fields": [
                    "cwd", "hook_event_name", "message", "notification_type", "session_id", "title",
                    "transcript_path",
                ],
                "values": {
                    "hook_event_name": "Notification",
                    "notification_type": "quota_auto_resume_stale",
                },
            })
        )]
    );
    assert_eq!(s.message_count(), messages);
}

/// An `error_details` that is long, has a path, an address or a second line leaves only its name; so does a long
/// `error`
#[test]
fn stop_failure_keeps_no_long_or_path_like_value() {
    let s = Sandbox::seeded();
    let long = "x".repeat(65);
    let cases = [
        ("rate_limit", long.as_str()),
        ("rate_limit", "see /home/user/work"),
        ("rate_limit", "C:\\work"),
        ("rate_limit", "user@example.com"),
        ("rate_limit", "429\nToo Many Requests"),
        (long.as_str(), "429 Too Many Requests"),
    ];
    for (error, details) in cases {
        let v = json!({"session_id": SID, "error": error, "error_details": details});
        run(
            s.lead().args(["hook", names::HOOK_STOP_FAILURE]),
            Some(&input(&v)),
        )
        .ok();
    }
    let got: Vec<Value> = hook_inputs(&s).into_iter().map(|(_, _, d)| d).collect();
    let row = |values: Value| {
        json!({
            "hook": "stop-failure",
            "fields": ["error", "error_details", "session_id"],
            "values": values,
        })
    };
    let only_error = row(json!({"error": "rate_limit"}));
    assert_eq!(
        got,
        vec![
            only_error.clone(),
            only_error.clone(),
            only_error.clone(),
            only_error.clone(),
            only_error,
            row(json!({"error_details": "429 Too Many Requests"})),
        ]
    );
}

// ---- The watcher's timed re-read --------------------------------------------------------------

/// An answered, unrelayed ask that is due for a rewake wakes the terminal banto on the timed re-read. The answer is
/// put 4 minutes back after the watcher's first read; that write itself makes the watcher read again, but only
/// the timed re-read gives the rewake, so without it the watcher stays quiet
#[test]
fn watch_rewakes_for_unrelayed_answer_on_the_timed_re_read() {
    let s = Sandbox::seeded();
    s.hc();
    let qid = question_with_ask(&s, "answered");
    let now = banto_cli::timefmt::now_ms();
    let db = s.db();
    db.execute("UPDATE messages SET read_at=1 WHERE id=?1", [qid])
        .unwrap();
    db.execute(
        "UPDATE asks SET answered_at=?1 WHERE ref=?2",
        rusqlite::params![now, qid],
    )
    .unwrap();
    let mut c = watch_cmd(&s, BANTO_TERM);
    c.env(names::env_var("WATCH_TICK_MS"), "100");
    let mut w = Bg::spawn(&mut c, &watch_input(BANTO_SID, "Stop", None));
    assert_watch_stays_quiet(&s, &mut w, "answered just now");
    db.execute(
        "UPDATE asks SET answered_at=?1 WHERE ref=?2",
        rusqlite::params![now - 4 * 60_000, qid],
    )
    .unwrap();
    let o = w
        .wait_for(Duration::from_secs(10))
        .expect("the timed re-read wakes once the ask is due");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(
        o.stderr
            .contains(&format!("{} post answer {qid}", names::BIN)),
        "{}",
        o.stderr
    );
}

/// The free-slot wake fires when the load falls under the gate, which is neither a ledger write nor an hc event
#[test]
fn watch_wakes_for_queue_when_the_load_falls_on_the_timed_re_read() {
    let s = Sandbox::seeded();
    s.hc();
    queue_add(&s, "qa");
    let load = s.dir.join("loadavg");
    std::fs::write(&load, "25").unwrap();
    let load_s = load.display().to_string();
    let mut w = queue_watch(
        &s,
        "4",
        &[(names::DEV_LOADAVG_FILE, &load_s), ("WATCH_TICK_MS", "100")],
    );
    assert_watch_stays_quiet(&s, &mut w, "load 25");
    std::fs::write(&load, "10").unwrap();
    let o = w
        .wait_for(Duration::from_secs(5))
        .expect("wakes after the load falls");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains(&wake_line(1, 4, 1, "qa")), "{}", o.stderr);
}

// ---- the approval ledger (button answers, the user's words) -------------------------------------------

/// The data of events with ev (in seq order)
fn event_data(s: &Sandbox, ev: &str) -> Vec<Value> {
    let db = s.db();
    let mut st = db
        .prepare("SELECT data FROM events WHERE ev=?1 ORDER BY seq")
        .unwrap();
    st.query_map([ev], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|d| serde_json::from_str(&d.unwrap()).unwrap())
        .collect()
}

fn ask_answer(s: &Sandbox, sid: &str, v: &Value) -> Out {
    let mut base = json!({"session_id": sid, "hook_event_name": "PostToolUse",
                          "tool_name": "AskUserQuestion", "tool_use_id": "toolu_1"});
    for (k, x) in v.as_object().unwrap() {
        base[k] = x.clone();
    }
    let o = run(s.banto().args(["hook", "ask-answer"]), Some(&input(&base)));
    o.ok();
    assert_eq!(o.stdout, "", "the hook prints nothing");
    o
}

#[test]
fn ask_answer_records_answers_from_tool_response() {
    let s = Sandbox::seeded();
    ask_answer(
        &s,
        BANTO_SID,
        &json!({"tool_input": {"questions": [{"question": "merge into main?"}]},
               "tool_response": {"answers": {"merge into main?": "merge"}}}),
    );
    let d = event_data(&s, names::ASK_ANSWER_EVENT);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0]["session"], BANTO_SID);
    assert_eq!(d[0]["tool_use_id"], "toolu_1");
    assert_eq!(
        d[0]["answers"],
        json!([{"question": "merge into main?", "answer": "merge"}])
    );
}

#[test]
fn ask_answer_reads_the_transcript_when_the_input_has_no_answers() {
    let s = Sandbox::seeded();
    let tr = s.dir.join("ask.jsonl");
    let lines = [
        json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_0"}]},
               "toolUseResult": {"answers": {"the earlier question": "the earlier answer"}}}),
        json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1"}]},
               "toolUseResult": {"answers": {"put it in?": "put it in"}}}),
        json!({"type": "assistant", "message": {"role": "assistant", "content": "x"}}),
    ];
    let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(&tr, body).unwrap();
    ask_answer(
        &s,
        BANTO_SID,
        &json!({"transcript_path": tr, "tool_input": {"questions": []}, "tool_response": "ok"}),
    );
    let d = event_data(&s, names::ASK_ANSWER_EVENT);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(
        d[0]["answers"],
        json!([{"question": "put it in?", "answer": "put it in"}])
    );
}

#[test]
fn approval_ledger_hooks_write_nothing_for_other_sessions() {
    let s = Sandbox::seeded();
    let before = s
        .db()
        .query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0))
        .unwrap();
    ask_answer(
        &s,
        SID,
        &json!({"tool_response": {"answers": {"question": "answer"}}}),
    );
    let o = run(
        s.banto().args(["hook", "user-prompt"]),
        Some(&input(
            &json!({"session_id": SID, "hook_event_name": "UserPromptSubmit", "prompt": "go on"}),
        )),
    );
    o.ok();
    let after = s
        .db()
        .query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0))
        .unwrap();
    assert_eq!(after, before);
    // in the banto's session the words are kept in full
    let o = run(
        s.banto().args(["hook", "user-prompt"]),
        Some(&input(
            &json!({"session_id": BANTO_SID, "hook_event_name": "UserPromptSubmit", "prompt": "go on\nmerge too"}),
        )),
    );
    o.ok();
    assert_eq!(o.stdout, "");
    let d = event_data(&s, names::USER_PROMPT_EVENT);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0]["session"], BANTO_SID);
    assert_eq!(d[0]["prompt"], "go on\nmerge too");
}

// ---- sync-settings ------------------------------------------------------------------------

/// With CLAUDE_CONFIG_DIR (an absolute path), bnt's hooks are removed from the settings.json under it, and
/// ~/.claude/settings.json is not made
#[test]
fn sync_settings_follows_claude_config_dir() {
    let s = Sandbox::new();
    let home = s.dir.display().to_string();
    let cc = s.dir.join("cc");
    std::fs::create_dir_all(&cc).unwrap();
    std::fs::write(
        cc.join("settings.json"),
        format!(
            r#"{{"hooks": {{"Stop": [{{"hooks": [{{"type": "command", "command": "{home}/.local/share/banto/bin/bnt hook stop"}}]}}]}}}}"#
        ),
    )
    .unwrap();
    let o = run(
        s.cmd()
            .env("CLAUDE_CONFIG_DIR", &cc)
            .args(["hook", names::HOOK_SYNC_SETTINGS]),
        None,
    );
    o.ok();
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(cc.join("settings.json")).unwrap()).unwrap();
    assert_eq!(v, serde_json::json!({"hooks": {}}));
    assert!(!s.dir.join(".claude/settings.json").exists());
}

/// The banto's help ask-rules (no `BANTO_ROLE`) names no lead-only `post info --decided` for a removed item.
#[test]
fn banto_not_asked_list_has_no_lead_only_command() {
    let s = Sandbox::new();
    s.write_config(REMOVE_TWO);
    let o = run(s.banto().args(["help", names::HELP_ASK_RULES]), None);
    o.ok();
    assert!(!removed_lines(&o.stdout).is_empty(), "{}", o.stdout);
    assert!(!o.stdout.contains("post info --decided"), "{}", o.stdout);
}

// ---- held jobs waiting on auto-merge --------------------------------------------------------------------------

const HELD_HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

/// A held job whose PR auto-merge waits on: while gh cannot read the PR and while it is OPEN with nothing changed, the
/// watcher stays quiet and the job stays held; once the PR is MERGED and bnt cannot reopen the job itself (the lead's
/// agent still runs in its terminal), the watcher wakes the banto with `reopen <job>`.
#[test]
fn watch_wakes_for_a_merged_held_job_that_reopen_refuses() {
    let s = Sandbox::seeded();
    s.hc();
    s.fake_claude();
    s.set_status(LEAD_TERM, "idle");
    let gh = s.fake_gh();
    s.hold_with_pr(JOB, 7, HELD_HEAD);
    let mut c = watch_cmd(&s, BANTO_TERM);
    s.with_claude(&mut c)
        .env(names::env_var("WATCH_TICK_MS"), "100")
        .env(names::env_var("GH_BIN"), &gh);
    let mut w = Bg::spawn(&mut c, &watch_input(BANTO_SID, "Stop", None));
    let pr = s.dir.join("gh/pr-7.json");
    let quiet = |s: &Sandbox, w: &mut Bg, why: &str| {
        let seen = s.gh_pr_views(7);
        assert!(
            s.wait_until(Duration::from_secs(10), || s.gh_pr_views(7) >= seen + 2),
            "{why}: the watcher reads the PR on its ticks"
        );
        if let Some(o) = w.wait_for(Duration::from_millis(QUIET_AFTER_LISTEN_MS)) {
            panic!("{why}: the watcher ended (exit {}): {}", o.code, o.stderr);
        }
        assert_eq!(s.state(JOB), "held", "{why}");
    };
    quiet(&s, &mut w, "gh cannot read the PR");
    std::fs::write(
        &pr,
        json!({"state": "OPEN", "mergeStateStatus": "BLOCKED", "autoMergeRequest": {},
               "headRefOid": HELD_HEAD, "statusCheckRollup": []})
        .to_string(),
    )
    .unwrap();
    quiet(&s, &mut w, "the PR is open and unchanged");
    std::fs::write(
        &pr,
        json!({"state": "MERGED", "mergeStateStatus": "UNKNOWN", "autoMergeRequest": null,
               "mergeCommit": {"oid": "fedcba9876543210fedcba9876543210fedcba98"},
               "headRefOid": HELD_HEAD, "statusCheckRollup": []})
        .to_string(),
    )
    .unwrap();
    let o = w
        .wait_for(Duration::from_secs(10))
        .expect("the watcher wakes once the PR is merged");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains(&format!("reopen {JOB}")), "{}", o.stderr);
    assert_eq!(s.state(JOB), "held");
}

/// Writes what the fake gh answers for the open PR 7 with auto-merge on
fn open_pr(s: &Sandbox, merge_state: &str) {
    std::fs::write(
        s.dir.join("gh/pr-7.json"),
        json!({"state": "OPEN", "mergeStateStatus": merge_state, "autoMergeRequest": {},
               "headRefOid": HELD_HEAD, "statusCheckRollup": []})
        .to_string(),
    )
    .unwrap();
}

/// A watcher that reads the held PRs every 100 ms, with a "minute" of `minute_ms`
fn held_watcher(s: &Sandbox, gh: &std::path::Path, minute_ms: u64) -> Bg {
    let mut c = watch_cmd(s, BANTO_TERM);
    c.env(names::env_var("WATCH_TICK_MS"), "100")
        .env(
            names::env_var(names::WATCH_MINUTE_MS_VAR),
            minute_ms.to_string(),
        )
        .env(names::env_var("GH_BIN"), gh);
    Bg::spawn(&mut c, &watch_input(BANTO_SID, "Stop", None))
}

/// The watcher reads PR 7 three more times and does not wake
fn quiet_over_reads(s: &Sandbox, w: &mut Bg, why: &str) {
    let seen = s.gh_pr_views(7);
    assert!(
        s.wait_until(Duration::from_secs(10), || s.gh_pr_views(7) >= seen + 3),
        "{why}: the watcher reads the PR on its ticks"
    );
    if let Some(o) = w.wait_for(Duration::from_millis(QUIET_AFTER_LISTEN_MS)) {
        panic!("{why}: the watcher ended (exit {}): {}", o.code, o.stderr);
    }
}

fn wakes_to_reopen(w: &mut Bg, why: &str) {
    let o = w
        .wait_for(Duration::from_secs(10))
        .unwrap_or_else(|| panic!("{why}: no wake"));
    assert_eq!(o.code, 2, "{why}: {}", o.stderr);
    assert!(
        o.stderr.contains(&format!("reopen {JOB}")),
        "{why}: {}",
        o.stderr
    );
}

/// The reasons the banto was woken for about the PR of the job, oldest first
fn held_wake_reasons(s: &Sandbox) -> Vec<String> {
    let db = s.db();
    let mut st = db
        .prepare(
            "SELECT json_extract(data, '$.reason') FROM events
              WHERE job=?1 AND json_extract(data, '$.op')='held-pr-wake' ORDER BY seq",
        )
        .unwrap();
    st.query_map([JOB], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// The hold the job is in (the seq of its last transition)
fn held_round(s: &Sandbox) -> i64 {
    s.db()
        .query_row(
            "SELECT max(seq) FROM events WHERE job=?1 AND ev='transition'",
            [JOB],
            |r| r.get(0),
        )
        .unwrap()
}

/// What the reader keeps after it read the PR ready from `from` to `to` minutes ago in the hold `round`
fn seed_ready(s: &Sandbox, from: i64, to: i64, round: i64) {
    let now = banto_cli::timefmt::now_ms();
    let row = json!({JOB: {"read_at": now - to * 60_000,
                           "ready": {"since": now - from * 60_000, "round": round}}});
    s.db()
        .execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2)",
            [names::HELD_PR_META, &row.to_string()],
        )
        .unwrap();
}

/// A held job whose PR stays ready (CLEAN, auto-merge on) past the limit and is not merged: the banto is woken once, not
/// again while the PR stays ready, and again when the PR stopped being ready and then stalls once more
#[test]
fn watch_wakes_once_per_stall_of_a_ready_held_pr() {
    let s = Sandbox::seeded();
    s.hc();
    let gh = s.fake_gh();
    s.hold_with_pr(JOB, 7, HELD_HEAD);
    open_pr(&s, "CLEAN");
    wakes_to_reopen(&mut held_watcher(&s, &gh, 1), "the PR stalled");
    let mut w = held_watcher(&s, &gh, 1);
    quiet_over_reads(&s, &mut w, "the same stall");
    open_pr(&s, "BLOCKED");
    quiet_over_reads(&s, &mut w, "the PR is blocked again");
    open_pr(&s, "CLEAN");
    wakes_to_reopen(&mut w, "a second stall");
    assert_eq!(held_wake_reasons(&s), ["stalled", "stalled"]);
}

/// The same time with the PR BLOCKED is a normal wait
#[test]
fn watch_stays_quiet_for_a_blocked_held_pr_past_the_stall_limit() {
    let s = Sandbox::seeded();
    s.hc();
    let gh = s.fake_gh();
    s.hold_with_pr(JOB, 7, HELD_HEAD);
    open_pr(&s, "BLOCKED");
    quiet_over_reads(&s, &mut held_watcher(&s, &gh, 1), "BLOCKED");
}

/// Reads that fail do not make a stall, and do not end the run of ready reads before them: the next ready read counts
/// from its start. Here the PR was ready from 11 to 5 minutes ago, with the real minute
#[test]
fn failed_reads_neither_make_nor_clear_a_stall() {
    let s = Sandbox::seeded();
    s.hc();
    let gh = s.fake_gh();
    s.hold_with_pr(JOB, 7, HELD_HEAD);
    seed_ready(&s, 11, 5, held_round(&s));
    let mut w = held_watcher(&s, &gh, 60_000);
    quiet_over_reads(&s, &mut w, "gh cannot read the PR");
    open_pr(&s, "CLEAN");
    wakes_to_reopen(&mut w, "read ready again");
    assert_eq!(held_wake_reasons(&s), ["stalled"]);
}

/// Ready reads of an earlier hold do not count in a new one (the lead may have pushed in between)
#[test]
fn a_stall_counts_from_the_current_hold() {
    let s = Sandbox::seeded();
    s.hc();
    let gh = s.fake_gh();
    s.hold_with_pr(JOB, 7, HELD_HEAD);
    seed_ready(&s, 60, 30, held_round(&s));
    s.hold_with_pr(JOB, 7, HELD_HEAD);
    open_pr(&s, "CLEAN");
    quiet_over_reads(&s, &mut held_watcher(&s, &gh, 60_000), "a new hold");
}

/// The watcher starts the reader for the PR of a done job too (auto-merge on, nobody was asked), with no held job. The
/// merge goes in the ledger; nobody is woken and the job stays done
#[test]
fn watch_reads_the_unasked_pr_of_a_done_job_and_wakes_nobody() {
    let s = Sandbox::seeded();
    s.hc();
    let gh = s.fake_gh();
    s.seed_job(HELD_JOB, "active");
    let db = s.db();
    let now = banto_cli::timefmt::now_ms();
    db.execute(
        "UPDATE jobs SET state='done', closed_at=?2, pr_url='https://github.com/o/r/pull/7' WHERE name=?1",
        rusqlite::params![HELD_JOB, now],
    )
    .unwrap();
    db.execute(
        "INSERT INTO events(at, job, actor, ev, data) VALUES (?2, ?1, 'lead', 'go', '{}')",
        rusqlite::params![HELD_JOB, now],
    )
    .unwrap();
    let step = json!({"op": "enable", "pr": 7, "head": HELD_HEAD, "go": db.last_insert_rowid()});
    db.execute(
        "INSERT INTO events(at, job, actor, ev, data) VALUES (?2, ?1, 'lead', 'automerge', ?3)",
        rusqlite::params![HELD_JOB, now, step.to_string()],
    )
    .unwrap();
    std::fs::write(
        s.dir.join("gh/pr-7.json"),
        json!({"state": "MERGED", "mergeCommit": {"oid": "fedcba9876543210fedcba9876543210fedcba98"},
               "headRefOid": HELD_HEAD})
        .to_string(),
    )
    .unwrap();
    let mut w = held_watcher(&s, &gh, 60_000);
    let merged = || {
        db.query_row(
            "SELECT count(*) FROM events WHERE job=?1 AND json_extract(data, '$.op')='merged'",
            [HELD_JOB],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert!(
        s.wait_until(Duration::from_secs(10), || merged() == 1),
        "the merge is in the ledger"
    );
    if let Some(o) = w.wait_for(Duration::from_millis(QUIET_AFTER_LISTEN_MS)) {
        panic!("the watcher ended (exit {}): {}", o.code, o.stderr);
    }
    assert_eq!((merged(), s.gh_pr_views(7)), (1, 1));
    assert_eq!(s.state(HELD_JOB), "done");
}

/// A job was closed with abort, and gh cannot turn its auto-merge off: the banto is woken once with the PR and its job,
/// and the tries come only every half an hour after that. Once gh works, the next try turns it off
#[test]
fn watch_wakes_once_for_an_auto_merge_that_cannot_be_turned_off() {
    let s = Sandbox::seeded();
    s.hc();
    let gh = s.fake_gh();
    s.hold_with_pr(JOB, 7, HELD_HEAD);
    s.db()
        .execute(
            "UPDATE jobs SET state='done', result='abort', closed_at=1 WHERE name=?1",
            [JOB],
        )
        .unwrap();
    open_pr(&s, "BLOCKED");
    std::fs::write(s.dir.join("gh/merge-fail"), "").unwrap();
    let o = held_watcher(&s, &gh, 60_000)
        .wait_for(Duration::from_secs(10))
        .expect("a wake");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(
        o.stderr.contains("PR #7") && o.stderr.contains(JOB),
        "{}",
        o.stderr
    );
    let mut w = held_watcher(&s, &gh, 60_000);
    let quiet = |w: &mut Bg| {
        if let Some(o) = w.wait_for(Duration::from_millis(QUIET_AFTER_LISTEN_MS)) {
            panic!("the watcher ended (exit {}): {}", o.code, o.stderr);
        }
        s.gh_pr_views(7)
    };
    // the banto knows: no try for half an hour, then one that fails and does not wake again
    let tries = quiet(&mut w);
    assert_eq!(quiet(&mut w), tries);
    let half_an_hour_passes = || {
        s.db()
            .execute(
                "UPDATE meta SET value=json_set(value, ?2, 0) WHERE key=?1",
                [names::LEFT_ON_META, &format!("$.\"{JOB}\".tried")],
            )
            .unwrap();
    };
    half_an_hour_passes();
    assert!(s.wait_until(Duration::from_secs(10), || s.gh_pr_views(7) > tries));
    let tries = quiet(&mut w);
    assert_eq!(quiet(&mut w), tries);
    std::fs::remove_file(s.dir.join("gh/merge-fail")).unwrap();
    half_an_hour_passes();
    let on = || {
        s.db()
            .query_row(
                "SELECT pr_head IS NOT NULL FROM jobs WHERE name=?1",
                [JOB],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
    };
    assert!(s.wait_until(Duration::from_secs(10), || !on()));
    assert_eq!(held_wake_reasons(&s).len(), 1);
}

// ---- the terminal watcher and the SDK tick wake for the same reasons -----------------------------------------

const SDK_TERM: &str = "term-sdk-1";
const SDK_SID: &str = "session-sdk-1";
const HELD_JOB: &str = "20261116-held-x";

/// Puts a ledger where every time-based wake is due at once: the rewake (a read question whose ask the user answered
/// long ago and nobody relayed), the stale notice (a request to a worker undelivered for 31 minutes, tried once), a
/// held job whose PR gh already read as closed without a merge, and a queue item that can start
fn every_time_based_wake_due(s: &Sandbox, gh: &std::path::Path) {
    s.hc();
    let qid = question_with_ask(s, "answered");
    s.db()
        .execute("UPDATE messages SET read_at=1 WHERE id=?1", [qid])
        .unwrap();
    let now = banto_cli::timefmt::now_ms();
    let id = s.insert_message_at("request", "lead", "worker:a", "do it", now - 31 * 60_000);
    run(
        s.with_hc(s.cmd().args(["hook", "redeliver", &id.to_string()])),
        None,
    )
    .ok();
    s.seed_job(HELD_JOB, "active");
    s.hold_with_pr(HELD_JOB, 7, HELD_HEAD);
    std::fs::write(
        s.dir.join("gh/pr-7.json"),
        json!({"state": "CLOSED", "mergeStateStatus": "UNKNOWN", "autoMergeRequest": null,
               "headRefOid": HELD_HEAD, "statusCheckRollup": []})
        .to_string(),
    )
    .unwrap();
    run(
        s.cmd()
            .env(names::env_var("GH_BIN"), gh)
            .args(["hook", names::HOOK_HELD_PR]),
        None,
    )
    .ok();
    queue_add(s, "qa");
}

/// The environment both paths share: the fake gh, the slot limit and the load gate's test switches
fn wake_env<'a>(
    c: &'a mut std::process::Command,
    gh: &std::path::Path,
) -> &'a mut std::process::Command {
    c.env(names::env_var("GH_BIN"), gh)
        .env(names::env_var("MAX_LEADS"), "4");
    gate_env(c, "0.5", "0")
}

/// The lines of a wake text, as a set
fn lines_of(text: &str, into: &mut std::collections::BTreeSet<String>) {
    into.extend(text.lines().filter(|l| !l.is_empty()).map(str::to_string));
}

/// On the same ledger, the terminal watcher's exit 2 texts and the texts that `bnt sdk tick` passes to the host, tick
/// after tick until it has nothing more, hold the same lines: both paths wake for the same time-based reasons
/// (stale, rewake, held PR, free slot). Unread messages and the kick are not here: the SDK banto gets unread
/// messages in other ways too (tests/idle_banto.rs), and it has no kick
#[test]
fn watch_and_tick_wake_for_the_same_reasons() {
    let t = Sandbox::seeded();
    let gh = t.fake_gh();
    every_time_based_wake_due(&t, &gh);
    let mut watched = std::collections::BTreeSet::new();
    let watcher = |t: &Sandbox| {
        let mut c = watch_cmd(t, BANTO_TERM);
        wake_env(&mut c, &gh).env(names::env_var("WATCH_TICK_MS"), "100");
        Bg::spawn(&mut c, &watch_input(BANTO_SID, "Stop", None))
    };
    // the first read gives what is due now; the rewake comes on the timed re-read of the next watcher
    for why in ["the first read", "the timed re-read"] {
        let o = watcher(&t)
            .wait_for(Duration::from_secs(10))
            .unwrap_or_else(|| panic!("{why} wakes"));
        assert_eq!(o.code, 2, "{why}: {}", o.stderr);
        lines_of(&o.stderr, &mut watched);
    }
    let mut w = watcher(&t);
    assert_watch_stays_quiet(&t, &mut w, "after every reason was woken for");
    drop(w);

    // the SDK banto takes over the registration after the ledger is put (queue add is a banto command)
    let s = Sandbox::seeded();
    let gh = s.fake_gh();
    every_time_based_wake_due(&s, &gh);
    let h = common::fakehost::FakeHost::start(true);
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, sock)
             VALUES (?1, ?2, NULL, 'banto', 'sdk', 1, '/work', ?3)",
            rusqlite::params![SDK_SID, SDK_TERM, h.path.to_string_lossy()],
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
            &std::process::id().to_string(),
            "--cc-version",
            "9.9.9",
        ]),
        None,
    )
    .ok();
    let before = h.inputs().len();
    let mut ticked = std::collections::BTreeSet::new();
    let mut quiet = false;
    for _ in 0..8 {
        let mut c = s.cmd();
        s.with_hc(&mut c);
        wake_env(&mut c, &gh).args(["sdk", "tick", SDK_TERM, "--epoch", "1"]);
        let o = run(&mut c, None);
        o.ok();
        if o.stdout.contains("No wake") {
            quiet = true;
            break;
        }
    }
    assert!(quiet, "the tick runs out of wakes");
    for i in &h.inputs()[before..] {
        lines_of(i["text"].as_str().unwrap(), &mut ticked);
    }
    assert!(!watched.is_empty());
    assert_eq!(watched, ticked);
}

/// When the rewake and the free slot are due at the same timed re-read, the watcher gives the rewake and leaves the
/// free slot for its next read (one time-based wake at a time, the same order as `bnt sdk tick`). The load falls
/// after the watcher's first reads, so only the timed re-read sees both
#[test]
fn watch_gives_the_rewake_before_the_free_slot() {
    let s = Sandbox::seeded();
    s.hc();
    let qid = question_with_ask(&s, "answered");
    s.db()
        .execute("UPDATE messages SET read_at=1 WHERE id=?1", [qid])
        .unwrap();
    queue_add(&s, "qa");
    let load = s.dir.join("loadavg");
    std::fs::write(&load, "25").unwrap();
    let load_s = load.display().to_string();
    let extra = [
        (names::DEV_LOADAVG_FILE, load_s.as_str()),
        ("WATCH_TICK_MS", "3000"),
    ];
    let mut w = queue_watch(&s, "4", &extra);
    assert_watch_stays_quiet(&s, &mut w, "load 25 and no timed re-read yet");
    std::fs::write(&load, "10").unwrap();
    let o = w
        .wait_for(Duration::from_secs(10))
        .expect("the timed re-read wakes");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(
        o.stderr
            .contains(&format!("{} post answer {qid}", names::BIN)),
        "{}",
        o.stderr
    );
    assert!(
        !o.stderr.contains(&wake_line(1, 4, 1, "qa")),
        "{}",
        o.stderr
    );
    let o = queue_watch(&s, "4", &extra)
        .wait_for(Duration::from_secs(10))
        .expect("the next watcher gives the free slot");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains(&wake_line(1, 4, 1, "qa")), "{}", o.stderr);
}

/// While the registered banto is an SDK conversation, a terminal watcher that is already running gives none of the
/// time-based wakes that `bnt sdk tick` gives (the stale notice, the rewake, the held PR), so the two paths never both
/// act for one ledger. Once the conversation is gone, the same watcher gives them
#[test]
fn watch_leaves_the_tick_wakes_to_an_sdk_banto() {
    let s = Sandbox::seeded();
    s.hc();
    let gh = s.fake_gh();
    let mut c = watch_cmd(&s, BANTO_TERM);
    wake_env(&mut c, &gh).env(names::env_var("WATCH_TICK_MS"), "100");
    let mut w = Bg::spawn(&mut c, &watch_input(BANTO_SID, "Stop", None));
    assert_watch_stays_quiet(&s, &mut w, "nothing is due");
    // an SDK conversation of the banto on the watcher's terminal (the watcher checks the surface only at its start)
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, sock)
             VALUES (?1, ?2, NULL, 'banto', 'sdk', 1, '/work', '/no/such.sock')",
            rusqlite::params![SDK_SID, BANTO_TERM],
        )
        .unwrap();
    // the rewake: a question the banto read, whose ask the user answered long ago and nobody relayed
    let now = banto_cli::timefmt::now_ms();
    let db = s.db();
    db.execute(
        "INSERT INTO messages(job, kind, sender, recipient, body, created_at, read_at)
         VALUES (?1, 'question', 'lead', 'banto', 'which?', ?2, ?2)",
        rusqlite::params![JOB, now - 10 * 60_000],
    )
    .unwrap();
    let qid = db.last_insert_rowid();
    db.execute(
        r#"INSERT INTO asks(at, job, ref, asker, questions, state, answers, answered_at, answered_by)
           VALUES (1, ?1, ?2, 'banto',
           '[{"question":"q1","header":"","options":[{"label":"A","description":""}],"recommend_index":1,"multi_select":false}]',
           'answered', '[{"question":"q1","answer":"A"}]', 2, 'ui')"#,
        rusqlite::params![JOB, qid],
    )
    .unwrap();
    // the stale notice: a request to a worker undelivered for 31 minutes, tried once
    let id = s.insert_message_at("request", "lead", "worker:a", "do it", now - 31 * 60_000);
    run(
        s.with_hc(s.cmd().args(["hook", "redeliver", &id.to_string()])),
        None,
    )
    .ok();
    // the held PR: a held job whose PR gh read as closed without a merge
    s.seed_job(HELD_JOB, "active");
    s.hold_with_pr(HELD_JOB, 7, HELD_HEAD);
    std::fs::write(
        s.dir.join("gh/pr-7.json"),
        json!({"state": "CLOSED", "mergeStateStatus": "UNKNOWN", "autoMergeRequest": null,
               "headRefOid": HELD_HEAD, "statusCheckRollup": []})
        .to_string(),
    )
    .unwrap();
    run(
        s.cmd()
            .env(names::env_var("GH_BIN"), &gh)
            .args(["hook", names::HOOK_HELD_PR]),
        None,
    )
    .ok();
    assert_watch_stays_quiet(&s, &mut w, "the tick gives these to an SDK banto");
    db.execute(
        "UPDATE convs SET state='lost' WHERE session_id=?1",
        [SDK_SID],
    )
    .unwrap();
    let o = w
        .wait_for(Duration::from_secs(10))
        .expect("the watcher wakes once the banto is not SDK");
    assert_eq!(o.code, 2, "{}", o.stderr);
    for want in [
        format!("{} post answer {qid}", names::BIN),
        format!("{id} request → worker:a"),
        format!("reopen {HELD_JOB}"),
    ] {
        assert!(o.stderr.contains(&want), "{want}: {}", o.stderr);
    }
}

/// The watcher waits for the settle time after it first sees a reason and reads again, so a message that comes during
/// the settle rides in the same wake. The ready mark that the watcher is in its settle: it hands an undelivered
/// message to the redelivery child just before its first read, and the child records its attempt
#[test]
fn watch_gathers_a_message_that_comes_during_the_settle_into_the_same_wake() {
    let s = Sandbox::seeded();
    s.hc();
    let now = banto_cli::timefmt::now_ms();
    // one transaction, so that the watcher's first read sees both: an answer to the lead due for redelivery, and a
    // question to the banto
    s.db()
        .execute_batch(&format!(
            "BEGIN;
             INSERT INTO messages(job, kind, sender, recipient, body, created_at)
               VALUES ('{JOB}', 'answer', 'banto', 'lead', 'go with A', {due});
             INSERT INTO messages(job, kind, sender, recipient, body, created_at)
               VALUES ('{JOB}', 'question', 'lead', 'banto', 'first?', {now});
             COMMIT;",
            due = now - banto_cli::deliver::MINUTE_MS - 1000
        ))
        .unwrap();
    let answer: i64 = s
        .db()
        .query_row("SELECT id FROM messages WHERE kind='answer'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let mut c = watch_cmd(&s, BANTO_TERM);
    c.env(names::env_var("WATCH_SETTLE_MS"), "5000");
    let mut w = Bg::spawn(&mut c, &watch_input(BANTO_SID, "Stop", None));
    assert!(
        s.wait_until(Duration::from_secs(10), || s.delivery_count(answer, None)
            > 0),
        "the redelivery child records its attempt: {:?}",
        s.hc_calls()
    );
    s.insert_message_at("question", "lead", "banto", "second?", now);
    let o = w
        .wait_for(Duration::from_secs(15))
        .expect("the watcher wakes after the settle");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains("2 unread"), "{}", o.stderr);
}

// ---- the backlog hold: wakes the banto once when its wait is over --------------------------------------------------

/// Adds backlog item B1 (title `title`) and holds it with `reason`
fn backlog_held(s: &Sandbox, title: &str, reason: &str) {
    run(s.banto().args(["backlog", "add", title]), None).ok();
    run(
        s.banto()
            .args(["backlog", "hold", "B1", "--reason", reason]),
        None,
    )
    .ok();
}

fn backlog_events(s: &Sandbox, ev: &str) -> i64 {
    s.db()
        .query_row("SELECT count(*) FROM events WHERE ev=?1", [ev], |r| {
            r.get(0)
        })
        .unwrap()
}

/// A hold until a date that has come: the watcher wakes the banto once with the item and the next step, and the next
/// watcher stays quiet. backlog list reads the item as not held after the release
#[test]
fn watch_wakes_once_for_a_backlog_hold_whose_date_came() {
    let s = Sandbox::seeded();
    s.hc();
    backlog_held(
        &s,
        "check the release notes",
        "until:2000-01-01 after the release",
    );
    let o = watch(&s)
        .wait_for(Duration::from_secs(5))
        .expect("wakes for the hold that is over");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(
        o.stderr.contains("backlog B1 check the release notes"),
        "{}",
        o.stderr
    );
    assert!(
        o.stderr
            .contains(&format!("{} queue add --closes <B>", names::BIN)),
        "{}",
        o.stderr
    );
    assert_eq!(backlog_events(&s, "backlog-hold-released"), 1);
    let mut w = watch(&s);
    assert_watch_stays_quiet(&s, &mut w, "the same hold woke the banto already");
    assert_eq!(backlog_events(&s, "backlog-hold-released"), 1);
    let o = run(s.banto().args(["backlog", "list", "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(&o.stdout).unwrap();
    assert_eq!(v["backlog"][0]["hold_effective"], false);
    assert_eq!(v["backlog"][0]["state"], "kept");
}

/// A hold after a running job: no wake while it runs; once it is done with success, one wake
#[test]
fn watch_wakes_for_a_backlog_hold_once_its_job_is_done() {
    let s = Sandbox::seeded();
    s.hc();
    backlog_held(&s, "follow up", &format!("after:{JOB} wait for it"));
    let o = run(s.banto().args(["backlog", "list"]), None);
    o.ok();
    assert!(
        o.stdout.contains(&format!(
            "hold=after:{JOB} wait for it (after waiting for: {JOB} ("
        )),
        "{}",
        o.stdout
    );
    let mut w = watch(&s);
    assert_watch_stays_quiet(&s, &mut w, "the job still runs");
    drop(w);
    s.db()
        .execute(
            "UPDATE jobs SET state='done', result='success' WHERE name=?1",
            [JOB],
        )
        .unwrap();
    let o = watch(&s)
        .wait_for(Duration::from_secs(5))
        .expect("wakes once the job is done");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains("backlog B1 follow up"), "{}", o.stderr);
    let mut w = watch(&s);
    assert_watch_stays_quiet(&s, &mut w, "the same hold woke the banto already");
}

/// A hold after a job that ends without success (failure, abort): one release and one wake that names the job and how
/// it ended, so the banto decides
#[test]
fn watch_wakes_for_a_backlog_hold_whose_job_ended_without_success() {
    for outcome in ["failure", "abort"] {
        let s = Sandbox::seeded();
        s.hc();
        backlog_held(&s, "follow up", &format!("after:{JOB} wait for it"));
        s.db()
            .execute(
                "UPDATE jobs SET state='done', result=?2 WHERE name=?1",
                [JOB, outcome],
            )
            .unwrap();
        let o = watch(&s)
            .wait_for(Duration::from_secs(5))
            .expect("wakes once the job ended");
        assert_eq!(o.code, 2, "{}", o.stderr);
        assert!(o.stderr.contains("backlog B1 follow up"), "{}", o.stderr);
        assert!(
            o.stderr.contains(&format!("{JOB} (done, {outcome})")),
            "{}",
            o.stderr
        );
        assert_eq!(backlog_events(&s, "backlog-hold-released"), 1);
        let mut w = watch(&s);
        assert_watch_stays_quiet(&s, &mut w, "the same hold woke the banto already");
        assert_eq!(backlog_events(&s, "backlog-hold-released"), 1);
    }
}

/// A hold after a queue item that was cancelled: the hold is released and the wake says it was cancelled
#[test]
fn watch_wakes_for_a_backlog_hold_after_a_cancelled_queue_item() {
    let s = Sandbox::seeded();
    s.hc();
    queue_add(&s, "qa");
    backlog_held(&s, "follow up", "after:q1 wait for it");
    run(
        s.banto()
            .args(["queue", "cancel", "1", "--reason", "not needed"]),
        None,
    )
    .ok();
    let o = watch(&s)
        .wait_for(Duration::from_secs(5))
        .expect("wakes once the queue item was cancelled");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains("backlog B1 follow up"), "{}", o.stderr);
    assert!(o.stderr.contains("q1 (cancelled)"), "{}", o.stderr);
    assert_eq!(backlog_events(&s, "backlog-hold-released"), 1);
}

/// A hold with an after: name that matches nothing is exit 2 and writes no hold; so are an after: list that ends with
/// `,` and a reason with neither after: nor until:
#[test]
fn backlog_hold_with_unknown_after_name_is_refused() {
    let s = Sandbox::seeded();
    run(s.banto().args(["backlog", "add", "later"]), None).ok();
    for reason in ["after:no-such wait", "after:a, until", "just a note"] {
        run(
            s.banto()
                .args(["backlog", "hold", "B1", "--reason", reason]),
            None,
        )
        .fails(2);
    }
    let holds: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM events WHERE ev='backlog' AND json_extract(data, '$.op')='backlog-hold'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(holds, 0);
}

/// A hold with another condition after `／` is never released, so it is exit 2 and the item stays without a hold
#[test]
fn backlog_hold_with_other_condition_is_refused() {
    let s = Sandbox::seeded();
    run(s.banto().args(["backlog", "add", "later"]), None).ok();
    let reason = format!("after:{JOB} wait{}other", names::QUEUE_AFTER_OTHER_SEP);
    run(
        s.banto()
            .args(["backlog", "hold", "B1", "--reason", &reason]),
        None,
    )
    .fails(2);
    let o = run(s.banto().args(["backlog", "list", "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(&o.stdout).unwrap();
    assert_eq!(v["backlog"][0]["hold_reason"], Value::Null);
}

/// An unhold before the release: no release and no wake
#[test]
fn backlog_unhold_before_release_does_not_wake() {
    let s = Sandbox::seeded();
    s.hc();
    backlog_held(&s, "maybe later", "until:2000-01-01 long ago");
    run(s.banto().args(["backlog", "unhold", "B1"]), None).ok();
    let mut w = watch(&s);
    assert_watch_stays_quiet(&s, &mut w, "the hold was removed");
    assert_eq!(backlog_events(&s, "backlog-hold-released"), 0);
}

// ---- the ui role runs keep, drop, hold and unhold ------------------------------------------------

/// The UI terminal (only BANTO_ROLE=ui; no BANTO_JOB, no HC_TERMINAL_ID)
fn ui(s: &Sandbox) -> std::process::Command {
    let mut c = s.cmd();
    s.as_ui(&mut c);
    c
}

/// The state of backlog item `id` read back from backlog list --all --json
fn backlog_item(s: &Sandbox, id: i64) -> Value {
    let o = run(s.banto().args(["backlog", "list", "--all", "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(&o.stdout).unwrap();
    v["backlog"]
        .as_array()
        .unwrap()
        .iter()
        .find(|it| it["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("B{id} not in {v}"))
}

/// The actors of the backlog events with op `op`
fn backlog_actors(s: &Sandbox, op: &str) -> Vec<String> {
    let db = s.db();
    let mut st = db
        .prepare("SELECT actor FROM events WHERE ev='backlog' AND json_extract(data, '$.op')=?1 ORDER BY rowid")
        .unwrap();
    st.query_map([op], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// From the ui terminal, keep and drop write the item (the actor is ui), and hold with an after: reason then unhold
/// both exit 0
#[test]
fn ui_keeps_drops_holds_and_unholds_backlog_items() {
    let s = Sandbox::seeded();
    run(s.banto().args(["backlog", "add", "one"]), None).ok();
    run(s.banto().args(["backlog", "add", "two"]), None).ok();
    // an unseen item (as a final's next candidate leaves it) for keep to change
    s.db()
        .execute("UPDATE backlog SET state='new' WHERE id=1", [])
        .unwrap();

    run(ui(&s).args(["backlog", "keep", "B1"]), None).ok();
    assert_eq!(backlog_item(&s, 1)["state"], "kept");
    assert_eq!(backlog_actors(&s, "backlog-keep"), ["ui"]);

    let reason = format!("after:{JOB} wait");
    run(
        ui(&s).args(["backlog", "hold", "B1", "--reason", &reason]),
        None,
    )
    .ok();
    assert_eq!(backlog_item(&s, 1)["hold_reason"], reason.as_str());
    run(ui(&s).args(["backlog", "unhold", "B1"]), None).ok();
    assert_eq!(backlog_item(&s, 1)["hold_reason"], Value::Null);

    run(ui(&s).args(["backlog", "drop", "B2", "--why", "x"]), None).ok();
    assert_eq!(backlog_item(&s, 2)["state"], "dropped");
    assert_eq!(backlog_actors(&s, "backlog-drop"), ["ui"]);
}

/// close stays the banto's: from the ui terminal it is a context refusal and the item stays open
#[test]
fn ui_cannot_close_a_backlog_item() {
    let s = Sandbox::seeded();
    run(s.banto().args(["backlog", "add", "one"]), None).ok();
    run(ui(&s).args(["backlog", "close", "B1", "--why", "x"]), None).fails(3);
    assert_eq!(backlog_item(&s, 1)["state"], "kept");
}

/// The SDK tick wakes the banto for a released hold while the watcher of the terminal banto is between its read of the
/// reasons and its marks, and the banto is a terminal one again by the time the watcher marks: the watcher reads the
/// hold again inside its write, finds it woken for, and gives no second wake
#[test]
fn watch_does_not_wake_again_for_a_backlog_hold_the_tick_woke_for() {
    let s = Sandbox::seeded();
    s.hc();
    backlog_held(&s, "read the notes", "until:2000-01-01 later");
    let hold = s.dir.join("watch-mark-hold");
    std::fs::write(&hold, "").unwrap();
    let mut c = watch_cmd(&s, BANTO_TERM);
    c.env(names::env_var(names::DEV), "1")
        .env(names::env_var(names::DEV_WATCH_MARK_HOLD), &hold);
    let mut w = Bg::spawn(&mut c, &watch_input(BANTO_SID, "Stop", None));
    let ready = hold.with_extension("ready");
    assert!(
        s.wait_until(Duration::from_secs(10), || ready.exists()),
        "the watcher read the hold as due"
    );
    // the banto runs on the Agent SDK for a while: its tick wakes it for the hold and marks it
    let h = common::fakehost::FakeHost::start(true);
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, sock)
             VALUES (?1, ?2, NULL, 'banto', 'sdk', 1, '/work', ?3)",
            rusqlite::params![SDK_SID, SDK_TERM, h.path.to_string_lossy()],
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
            &std::process::id().to_string(),
            "--cc-version",
            "9.9.9",
        ]),
        None,
    )
    .ok();
    let before = h.inputs().len();
    run(
        s.cmd().args(["sdk", "tick", SDK_TERM, "--epoch", "1"]),
        None,
    )
    .ok();
    let texts: Vec<String> = h.inputs()[before..]
        .iter()
        .map(|i| i["text"].as_str().unwrap().to_string())
        .collect();
    assert!(
        texts.len() == 1 && texts[0].contains("backlog B1 read the notes"),
        "{texts:?}"
    );
    // its conversation ends: the banto is not an SDK one any more when the watcher goes on
    s.db()
        .execute(
            "UPDATE convs SET state='closed' WHERE session_id=?1",
            [SDK_SID],
        )
        .unwrap();
    std::fs::remove_file(&hold).unwrap();
    // the claim moved the banto's registration to the SDK terminal, so the watcher ends quietly after its check
    let o = w
        .wait_for(Duration::from_secs(10))
        .expect("the watcher ends");
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(!o.stderr.contains("backlog B1"), "{}", o.stderr);
    assert_eq!(backlog_events(&s, "backlog-hold-woken"), 1);
}

// ---- the queue hold whose after: job ended without success: stays held, wakes the banto once ----------------------

/// Queues q1 and holds it until JOB finishes
fn queue_held_after_job(s: &Sandbox) {
    queue_add(s, "qa");
    run(
        s.banto().args([
            "queue",
            "hold",
            "1",
            "--reason",
            &format!("after:{JOB} then go"),
        ]),
        None,
    )
    .ok();
}

/// Whether q1 is still in effect held (`queue list --json`)
fn q1_hold_effective(s: &Sandbox) -> Value {
    let o = run(s.banto().args(["queue", "list", "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(&o.stdout).unwrap();
    v["queue"][0]["hold_effective"].clone()
}

/// A queue hold whose after: job was aborted: the watcher wakes the banto once with the item and how the job ended,
/// the item stays held and not started, and the next watcher stays quiet
#[test]
fn watch_wakes_once_for_a_queue_hold_whose_job_was_aborted() {
    let s = Sandbox::seeded();
    s.hc();
    queue_held_after_job(&s);
    s.db()
        .execute(
            "UPDATE jobs SET state='done', result='abort' WHERE name=?1",
            [JOB],
        )
        .unwrap();
    let o = watch(&s)
        .wait_for(Duration::from_secs(5))
        .expect("wakes once the job ended");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains("queue q1 "), "{}", o.stderr);
    assert!(
        o.stderr.contains(&format!("{JOB} (done, abort)")),
        "{}",
        o.stderr
    );
    assert_eq!(q1_hold_effective(&s), json!(true));
    assert_eq!(backlog_events(&s, "queue-hold-ended-woken"), 1);
    assert_eq!(backlog_events(&s, "queue-after-released"), 0);
    let mut w = watch(&s);
    assert_watch_stays_quiet(&s, &mut w, "the same hold woke the banto already");
    assert_eq!(backlog_events(&s, "queue-hold-ended-woken"), 1);
    assert_eq!(q1_hold_effective(&s), json!(true));
}

/// Holding the item again with a new reason re-arms the wake: when the new hold's after: job also ended without
/// success, the banto is woken again
#[test]
fn queue_hold_again_rearms_the_ended_wake() {
    let s = Sandbox::seeded();
    s.hc();
    queue_held_after_job(&s);
    s.db()
        .execute(
            "UPDATE jobs SET state='done', result='failure' WHERE name=?1",
            [JOB],
        )
        .unwrap();
    let o = watch(&s)
        .wait_for(Duration::from_secs(5))
        .expect("wakes for the first hold");
    assert_eq!(o.code, 2, "{}", o.stderr);
    run(s.banto().args(["queue", "unhold", "1"]), None).ok();
    run(
        s.banto().args([
            "queue",
            "hold",
            "1",
            "--reason",
            &format!("after:{JOB} try again"),
        ]),
        None,
    )
    .ok();
    let o = watch(&s)
        .wait_for(Duration::from_secs(5))
        .expect("wakes for the new hold");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains("try again"), "{}", o.stderr);
    assert_eq!(backlog_events(&s, "queue-hold-ended-woken"), 2);
}
