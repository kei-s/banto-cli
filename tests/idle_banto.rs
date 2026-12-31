//! A message that wakes the banto reaches an idle Agent SDK banto: at once from the command that wrote it, or at the
//! next `bnt sdk tick` when that send did not work; and it is given once. Arrival is what the fake host got and the
//! `sent` row.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use banto_cli::names;
use common::fakehost::*;
use common::*;

const TERM: &str = "term-sdk-1";
const CONV_SID: &str = "session-sdk-1";

/// A registered and claimed SDK banto whose host at `sock` reported idle, as the real host does after its claim.
fn idle_sdk_banto(sock: &Path) -> Sandbox {
    let s = Sandbox::seeded();
    s.hc();
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, sock)
             VALUES (?1, ?2, NULL, 'banto', 'sdk', 1, '/work', ?3)",
            rusqlite::params![CONV_SID, TERM, sock.to_string_lossy()],
        )
        .unwrap();
    let pid = std::process::id().to_string();
    bnt(
        &s,
        s.cmd().args([
            "sdk",
            "claim",
            TERM,
            "--epoch",
            "1",
            "--pid",
            &pid,
            "--cc-version",
            "9.9.9",
        ]),
        None,
    );
    bnt(
        &s,
        s.cmd().args(["sdk", "state", TERM, "idle", "--epoch", "1"]),
        None,
    );
    assert_eq!(s.term_status(TERM).as_deref(), Some("idle"));
    s
}

/// Runs the command to its end (exit 0), with the redelivery children it started.
fn bnt(s: &Sandbox, c: &mut Command, stdin: Option<&str>) -> Out {
    s.with_hc(c);
    let o = run(s.trace_redeliver(c), stdin);
    o.ok();
    s.wait_redelivers_done();
    o
}

fn tick(s: &Sandbox) -> Out {
    bnt(s, s.cmd().args(["sdk", "tick", TERM, "--epoch", "1"]), None)
}

/// `bnt post info --wake` of the lead, which gives up on a held delivery lock after 100 ms.
fn post_wake(s: &Sandbox) -> Command {
    let mut c = s.lead();
    c.env(names::env_var("LOCK_RETRY_MS"), "100")
        .args(["post", "info", "--wake"]);
    c
}

/// The info that the finish of [`JOB`] wrote.
fn finish_info(s: &Sandbox) -> i64 {
    s.db()
        .query_row(
            "SELECT id FROM messages WHERE job=?1 AND kind='info' AND sender='lead' AND recipient='banto'",
            [JOB],
            |r| r.get(0),
        )
        .unwrap()
}

fn results(s: &Sandbox, id: i64) -> Vec<String> {
    s.delivery_rows(id).into_iter().map(|(_, r)| r).collect()
}

/// Holds the banto's delivery lock, as another delivery does, until the file is dropped.
fn hold_lock(s: &Sandbox, term: &str) -> std::fs::File {
    let dir = s.root().join(names::LOCKS_DIR);
    std::fs::create_dir_all(&dir).unwrap();
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("deliver-{term}")))
        .unwrap();
    lock.lock().unwrap();
    lock
}

/// The host got exactly one input, and it names the info `id`.
fn assert_given_once(h: &FakeHost, id: i64) {
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    let text = inputs[0]["text"].as_str().unwrap();
    assert!(text.contains(&format!("info {id}")), "{text}");
}

fn finish_reaches_the_idle_banto(args: &[&str]) {
    let h = FakeHost::start(true);
    let s = idle_sdk_banto(&h.path);
    // `finish wait` needs a wait instruction; the other routes do not read it
    s.db()
        .execute("UPDATE jobs SET wait_ok=1 WHERE name=?1", [JOB])
        .unwrap();
    bnt(&s, s.lead().arg("finish").args(args), Some("the result"));
    let id = finish_info(&s);
    assert_given_once(&h, id);
    assert_eq!(results(&s, id), ["sent"]);

    tick(&s);
    assert_given_once(&h, id);
    assert_eq!(results(&s, id), ["sent"]);
}

#[test]
fn finish_done_reaches_the_idle_banto() {
    finish_reaches_the_idle_banto(&["done", "--result", "success"]);
}

#[test]
fn finish_hold_reaches_the_idle_banto() {
    finish_reaches_the_idle_banto(&["hold", "--result", "success"]);
}

#[test]
fn finish_wait_reaches_the_idle_banto() {
    finish_reaches_the_idle_banto(&["wait"]);
}

/// The banto waits for a permission: `post` ends with exit 10 for that, but a finish is done and ends with exit 0.
#[test]
fn finish_succeeds_when_its_info_cannot_be_sent() {
    let h = FakeHost::start(true);
    let s = idle_sdk_banto(&h.path);
    s.db()
        .execute("UPDATE convs SET state='blocked' WHERE term=?1", [TERM])
        .unwrap();
    bnt(
        &s,
        s.lead().args(["finish", "done", "--result", "success"]),
        Some("the result"),
    );
    assert_eq!(results(&s, finish_info(&s)), ["blocked"]);
    assert_eq!(s.state(JOB), "done");
}

#[test]
fn a_post_that_gave_up_on_the_lock_goes_out_at_the_next_tick() {
    let h = FakeHost::start(true);
    let s = idle_sdk_banto(&h.path);
    let lock = hold_lock(&s, TERM);
    let id = bnt(&s, &mut post_wake(&s), Some("look")).message_id();
    assert_eq!(results(&s, id), ["busy"]);
    assert!(h.inputs().is_empty(), "{:?}", h.inputs());
    drop(lock);

    tick(&s);
    assert_given_once(&h, id);
    assert_eq!(results(&s, id), ["busy", "sent"]);
    tick(&s);
    assert_given_once(&h, id);
}

#[test]
fn a_post_that_found_a_silent_host_goes_out_at_the_next_tick() {
    // the socket goes with the end of this statement, so nothing answers at the path
    let path = Sock::listen().path.clone();
    let s = idle_sdk_banto(&path);
    let id = bnt(&s, &mut post_wake(&s), Some("look")).message_id();
    assert_eq!(results(&s, id), ["deferred"]);

    let h = FakeHost::start_at(&path);
    tick(&s);
    assert_given_once(&h, id);
    assert_eq!(results(&s, id), ["deferred", "sent"]);
    tick(&s);
    assert_given_once(&h, id);
}

/// The lock is let go after the post found it held: the post itself delivers.
#[test]
fn a_post_waits_for_a_lock_held_for_a_short_time() {
    let h = FakeHost::start(true);
    let s = idle_sdk_banto(&h.path);
    let lock = hold_lock(&s, TERM);
    let door = s.dir.join("lock-held");
    std::fs::write(&door, "").unwrap();
    let mut c = post_wake(&s);
    s.with_hc(&mut c);
    s.trace_redeliver(&mut c)
        .env(names::env_var("DEV_LOCK_HELD"), &door)
        // the lock is free from the second try on, so this limit is not reached
        .env(names::env_var("LOCK_RETRY_MS"), "10000");
    let mut post = Bg::spawn(&mut c, "look");
    let ready = door.with_extension("ready");
    assert!(
        s.wait_until(Duration::from_secs(10), || ready.exists()),
        "the post did not try the held lock again"
    );
    drop(lock);
    std::fs::remove_file(&door).unwrap();
    let o = post
        .wait_for(Duration::from_secs(20))
        .expect("the post ends");
    let id = o.ok().message_id();
    s.wait_redelivers_done();
    assert_given_once(&h, id);
    assert_eq!(results(&s, id), ["sent"]);

    tick(&s);
    assert_given_once(&h, id);
}

/// The banto reads the message between the tick's judgment and its send: the tick gives its next reason, the stale
/// notice, and does not end with nothing.
#[test]
fn a_tick_gives_its_next_reason_when_the_unread_message_is_read_meanwhile() {
    let h = FakeHost::start(true);
    let s = idle_sdk_banto(&h.path);
    let id = s.insert_message("question", "lead", "banto", "which?");
    let old = banto_cli::timefmt::now_ms() - 31 * 60_000;
    let stale = s.insert_message_at("request", "lead", "worker:a", "do it", old);
    let door = s.dir.join("tick-hold");
    std::fs::write(&door, "").unwrap();
    let mut c = s.dev();
    s.with_hc(&mut c)
        .env(names::env_var(names::DEV_TICK_HOLD), &door)
        .args(["sdk", "tick", TERM, "--epoch", "1"]);
    let mut t = Bg::spawn(&mut c, "");
    let ready = door.with_extension("ready");
    assert!(
        s.wait_until(Duration::from_secs(10), || ready.exists()),
        "the tick did not judge"
    );
    s.db()
        .execute("UPDATE messages SET read_at=1 WHERE id=?1", [id])
        .unwrap();
    std::fs::remove_file(&door).unwrap();
    t.wait_for(Duration::from_secs(20))
        .expect("the tick ends")
        .ok();
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    let text = inputs[0]["text"].as_str().unwrap();
    assert!(
        text.contains(&format!("{stale} request → worker:a")),
        "{text}"
    );
    assert_eq!(s.delivery_count(id, None), 0);
}
