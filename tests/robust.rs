//! Robustness of the ledger and of delivery: the free-space check before writing (exit 11), the lock of the banto's
//! inbox (exit 14), creating the ledger at the same time, the rules for taking and removing backups, the watcher's
//! redelivery (1, 2, 5, 10, 20 minutes) and its wake for "undelivered 30 minutes", that every bnt call ends by sending
//! its own undelivered messages once, double delivery during a send, and the undelivered count of `bnt status`. Only
//! the fake hc and a throwaway HOME are used.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs::File;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use banto_cli::names;
use banto_cli::timefmt;
use common::*;
use serde_json::{Value, json};

/// The terminal name of worker t1 in seeded (dev bind writes `<lead name>-<task>`).
const WORKER_TERM: &str = "bnt-demox-t1";
const WORKER_BIND: &str = "bind-worker-1";
const WORKER_SID: &str = "session-worker-1";

fn with_worker() -> Sandbox {
    let s = Sandbox::seeded();
    s.hc();
    s.bind(JOB, "worker", Some("t1"), WORKER_BIND, Some(WORKER_SID));
    s
}

fn unread(s: &Sandbox) -> i64 {
    s.db()
        .query_row(
            "SELECT count(*) FROM messages WHERE read_at IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

// ---- free space --------------------------------------------------------------------------------------------------

/// A limit far too high (100 TB).
const HUGE_MB: &str = "100000000";

#[test]
fn low_space_refuses_writes_with_exit_11_and_keeps_reads() {
    let s = Sandbox::seeded();
    run(s.lead().args(["post", "info"]), Some("earlier note")).ok();
    let before = s.message_count();
    let var = names::env_var("MIN_FREE_MB");

    // a write: nothing is written, exit 11 and a fix
    let o = run(
        s.lead().env(&var, HUGE_MB).args(["post", "info"]),
        Some("note while full"),
    );
    o.fails(11);
    assert!(o.stderr.contains("free space"), "{}", o.stderr);
    assert!(
        o.stderr.contains("run the same command again"),
        "{}",
        o.stderr
    );
    assert_eq!(s.message_count(), before, "nothing was written");
    let o = run(
        s.banto().env(&var, HUGE_MB).args(["post", "request", JOB]),
        Some("full"),
    );
    o.fails(11);
    assert_eq!(s.message_count(), before);

    // reads are not stopped
    run(s.banto().env(&var, HUGE_MB).args(["status"]), None).ok();
    run(s.lead().env(&var, HUGE_MB).args(["show"]), None).ok();
    run(s.lead().env(&var, HUGE_MB).args(["whoami"]), None).ok();
    // inbox shows the messages, and read writes nothing
    let o = run(s.banto().env(&var, HUGE_MB).arg("inbox"), None);
    o.ok();
    assert!(o.stdout.contains("earlier note"), "{}", o.stdout);
    assert_eq!(unread(&s), 1);
    // doctor shows the missing space as NG
    let o = run(s.banto().env(&var, HUGE_MB).arg("doctor"), None);
    assert!(
        o.stdout.contains("NG: not enough free space"),
        "{}",
        o.stdout
    );

    // with the limit back it writes (default 100 MB; this machine has more free space)
    run(s.lead().args(["post", "info"]), Some("note while full")).ok();
    assert_eq!(s.message_count(), before + 1);

    // a lead that just started (starting) can read without enough space; T2 (starting to active) cannot be written, so it waits for the next call
    let (sjob, sbind, ssid) = ("20261116-start", "bind-start", "sid-start");
    s.seed_job(sjob, "starting");
    s.bind(sjob, "lead", None, sbind, Some(ssid));
    let starting = || s.lead_with(sjob, sbind, ssid);
    run(starting().env(&var, HUGE_MB).arg("status"), None).ok();
    run(starting().env(&var, HUGE_MB).arg("whoami"), None).ok();
    assert_eq!(
        s.state(sjob),
        "starting",
        "T2 cannot be written, so it waits for the next call"
    );
    run(starting().arg("status"), None).ok();
    assert_eq!(s.state(sjob), "active");
}

#[test]
fn low_space_does_not_create_a_new_ledger() {
    let s = Sandbox::new();
    let o = run(
        s.cmd()
            .env(names::env_var("MIN_FREE_MB"), HUGE_MB)
            .arg("status"),
        None,
    );
    o.fails(11);
    assert!(!s.root().join(names::DB_FILE).exists());
}

// ---- the lock of the banto's inbox -------------------------------------------------------------------------------

#[test]
fn banto_inbox_lock_held_elsewhere_is_exit_14_then_works() {
    let s = Sandbox::seeded();
    run(s.lead().args(["post", "info"]), Some("lock-test note")).ok();
    let dir = s.root().join(names::LOCKS_DIR);
    std::fs::create_dir_all(&dir).unwrap();
    let held = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("inbox"))
        .unwrap();
    held.lock().unwrap();

    let start = Instant::now();
    let o = run(
        s.banto()
            .env(names::env_var("INBOX_LOCK_MS"), "300")
            .arg("inbox"),
        None,
    );
    let took = start.elapsed();
    o.fails(14);
    assert!(
        took >= Duration::from_millis(300),
        "waits, then gives up: {took:?}"
    );
    assert_eq!(unread(&s), 1, "read was not set");
    assert!(
        !o.stdout.contains("lock-test note"),
        "nothing shown either: {}",
        o.stdout
    );

    // the lead's inbox does not take the banto's lock
    run(
        s.banto().args(["post", "request", JOB]),
        Some("one more point"),
    )
    .ok();
    run(
        s.lead()
            .env(names::env_var("INBOX_LOCK_MS"), "300")
            .arg("inbox"),
        None,
    )
    .ok();

    // it reads once the lock is released
    drop(held);
    let o = run(s.banto().arg("inbox"), None);
    o.ok();
    assert!(o.stdout.contains("lock-test note"), "{}", o.stdout);
}

#[test]
fn banto_inbox_waits_for_a_lock_released_in_time() {
    let s = Sandbox::seeded();
    run(s.lead().args(["post", "info"]), Some("lock-test note")).ok();
    let dir = s.root().join(names::LOCKS_DIR);
    std::fs::create_dir_all(&dir).unwrap();
    let held = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("inbox"))
        .unwrap();
    held.lock().unwrap();
    let mut c = s.banto();
    c.env(names::env_var("INBOX_LOCK_MS"), "60000").arg("inbox");
    let mut bg = Bg::spawn(&mut c, "");
    // Release only after the inbox has opened the lock file (it then retries the lock). No fixed wait
    let lock = dir.join("inbox");
    assert!(
        s.wait_until(Duration::from_secs(20), || has_open(bg.pid(), &lock)),
        "inbox does not open the lock file"
    );
    assert!(
        bg.wait_for(Duration::ZERO).is_none(),
        "returned while the lock was held"
    );
    drop(held);
    let o = bg
        .wait_for(Duration::from_secs(20))
        .expect("returns once the lock is released");
    o.ok();
    assert!(o.stdout.contains("lock-test note"), "{}", o.stdout);
    assert_eq!(unread(&s), 0);
}

/// Whether the process `pid` has `path` open (lsof: there is no ready mark for the inbox lock wait)
fn has_open(pid: u32, path: &std::path::Path) -> bool {
    let lsof = ["/usr/sbin/lsof", "/usr/bin/lsof"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
        .expect("lsof");
    Command::new(lsof)
        .env_clear()
        .args(["-t", "-a", "-p", &pid.to_string()])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success())
}

// ---- creating the ledger at the same time ------------------------------------------------------------------------

#[test]
fn many_processes_creating_the_ledger_at_once_all_succeed() {
    const N: usize = 8;
    for round in 0..3 {
        let s = Sandbox::new();
        let go = s.dir.join("go");
        let ready = s.dir.join("ready");
        std::fs::create_dir_all(&ready).unwrap();
        // put a ready mark (ready/<pid>), spin until the go file exists and exec all at once (shrinks the start skew)
        let script = format!(
            ": > '{}'/$$; while [ ! -e '{}' ]; do :; done; exec '{}' \"$@\"",
            ready.display(),
            go.display(),
            env!("CARGO_BIN_EXE_bnt")
        );
        let children: Vec<_> = (0..N)
            .map(|i| {
                let mut c = Command::new("/bin/sh");
                c.env_clear()
                    .env("HOME", &s.dir)
                    .env(names::env_var(names::ROOT), s.root())
                    .args(["-c", &script, "sh"]);
                // mix reads and writes (both open the ledger for the first time)
                if i % 2 == 0 {
                    c.arg("status");
                } else {
                    c.env("HC_TERMINAL_ID", format!("term-{i}"))
                        .env("CLAUDE_CODE_SESSION_ID", format!("sid-{i}"))
                        .args(["banto", "register"]);
                }
                c.stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        // Give the go signal once every child is spinning (no fixed wait)
        assert!(
            s.wait_until(Duration::from_secs(20), || std::fs::read_dir(&ready)
                .unwrap()
                .count()
                == N),
            "round {round}: the children are not all ready"
        );
        File::create(&go).unwrap();
        for c in children {
            let o = c.wait_with_output().unwrap();
            assert!(
                o.status.success(),
                "round {round}: {:?}\nstdout:\n{}\nstderr:\n{}",
                o.status,
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
        }
        let db = s.db();
        let created: i64 = db
            .query_row(
                "SELECT count(*) FROM meta WHERE key IN ('schema_version','created_at')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(created, 2);
        let mode: String = db
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let ic: String = db
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ic, "ok");
        // banto register wrote for everyone (the earlier registration is dropped, so there is one banto)
        let n: i64 = db
            .query_row("SELECT count(*) FROM terms WHERE role='banto'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, 1);
    }
}

// ---- backup ---------------------------------------------------------------------------

const DAY_MS: i64 = 86_400_000;
const MIN_MS: i64 = 60_000;

fn backups(s: &Sandbox) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(s.root().join(names::BACKUP_DIR))
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn backup_name(ms: i64) -> String {
    format!(
        "{}{}.db",
        names::BACKUP_PREFIX,
        timefmt::compact_at(ms, TEST_TZ_OFFSET_MS)
    )
}

/// Writes as the lead with the clock at `at`.
fn write_at(s: &Sandbox, at: i64, body: &str) {
    run(
        s.lead()
            .env(names::env_var(names::DEV), "1")
            .env(names::env_var("DEV_BACKUP_NOW_MS"), at.to_string())
            .args(["post", "info"]),
        Some(body),
    )
    .ok();
}

#[test]
fn backup_every_10_minutes_keeps_12_recent_and_one_per_day_for_7_days() {
    let s = Sandbox::seeded();
    let seeded = backups(&s);
    assert_eq!(seeded.len(), 1, "{seeded:?}");
    // put the clock 30 days ahead at 01:00 in the test time zone (no day boundary is crossed)
    let jst = 9 * 3600 * 1000;
    let base = ((timefmt::now_ms() + jst) / DAY_MS + 30) * DAY_MS - jst + 3600 * 1000;

    write_at(&s, base, "0");
    assert_eq!(backups(&s).len(), 2, "taken when the state changed");
    write_at(&s, base + 5 * MIN_MS, "1");
    assert_eq!(backups(&s).len(), 2, "not taken within 10 minutes");
    // a read does not change the state, so no backup
    run(
        s.banto()
            .env(names::env_var(names::DEV), "1")
            .env(
                names::env_var("DEV_BACKUP_NOW_MS"),
                (base + 30 * MIN_MS).to_string(),
            )
            .arg("status"),
        None,
    )
    .ok();
    assert_eq!(backups(&s).len(), 2, "not taken on a read");
    write_at(&s, base + 10 * MIN_MS, "2");
    assert_eq!(backups(&s).len(), 3, "taken again after 10 minutes");
    assert!(backups(&s).contains(&backup_name(base + 10 * MIN_MS)));

    // one a day (days 1 to 10), and 14 on day 11, 10 minutes apart
    for d in 1..=10 {
        write_at(&s, base + d * DAY_MS, &format!("day {d}"));
    }
    let d11 = base + 11 * DAY_MS;
    for i in 0..14 {
        write_at(&s, d11 + i * 10 * MIN_MS, &format!("d11 {i}"));
    }
    // kept: the latest 12 (the 2nd to 13th of day 11) and the newest of each of the last 7 days (days 11 to 5)
    let mut want: Vec<String> = (2..14)
        .map(|i| backup_name(d11 + i * 10 * MIN_MS))
        .collect();
    for d in 5..=10 {
        want.push(backup_name(base + d * DAY_MS));
    }
    want.sort();
    assert_eq!(backups(&s), want);
    // the kept backups are ledgers that open
    let b = rusqlite::Connection::open(
        s.root()
            .join(names::BACKUP_DIR)
            .join(backup_name(d11 + 13 * 10 * MIN_MS)),
    )
    .unwrap();
    let n: i64 = b
        .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert!(n >= 24, "{n}");
}

#[test]
fn dev_backup_clock_needs_banto_dev() {
    let s = Sandbox::seeded();
    let far = timefmt::now_ms() + 40 * DAY_MS;
    run(
        s.lead()
            .env(names::env_var("DEV_BACKUP_NOW_MS"), far.to_string())
            .args(["post", "info"]),
        Some("the clock has no effect"),
    )
    .ok();
    assert!(
        !backups(&s).contains(&backup_name(far)),
        "without BANTO_DEV=1 the clock is not replaced"
    );
    assert_eq!(backups(&s).len(), 1);
}

// ---- the watcher's redelivery ------------------------------------------------------------------------------------

/// A watcher whose minute is `minute_ms` (the banto's claude; the test process registered it).
fn watch_with_minute(s: &Sandbox, minute_ms: u64) -> Bg {
    spawn_watch(&mut watch_cmd(s, minute_ms))
}

fn watch_cmd(s: &Sandbox, minute_ms: u64) -> Command {
    let mut c = s.cmd();
    s.with_hc(&mut c);
    c.env("HC_TERMINAL_ID", BANTO_TERM)
        .env(names::env_var("WATCH_SETTLE_MS"), "100")
        .env(names::env_var("WATCH_POLL_MS"), "50")
        .env(names::env_var("WATCH_MINUTE_MS"), minute_ms.to_string())
        .args(["hook", "watch"]);
    c
}

fn spawn_watch(c: &mut Command) -> Bg {
    Bg::spawn(
        c,
        &json!({"session_id": BANTO_SID, "hook_event_name": "Stop"}).to_string(),
    )
}

#[test]
fn watch_tells_gone_recipient_and_leads_moves_before_30_minutes() {
    const UNIT: i64 = 200;
    let s = with_worker();
    // the worker's terminal has ended (the rework can never arrive)
    s.set_status(WORKER_TERM, "finished");
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    let t0 = timefmt::now_ms();
    let mut w = watch_with_minute(&s, UNIT as u64);
    let o = w
        .wait_for(Duration::from_secs(20))
        .expect("wakes for an undelivered message whose recipient ended");
    let woke_at = timefmt::now_ms();
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(!o.stderr.contains("undelivered 30 min"), "{}", o.stderr);
    assert!(
        o.stderr.contains("the recipient's terminal has ended"),
        "{}",
        o.stderr
    );
    assert!(
        o.stderr.contains(&format!("{id} rework → worker:t1")),
        "{}",
        o.stderr
    );
    assert!(
        o.stderr.contains(&format!("{} worker t1", names::BIN))
            && o.stderr
                .contains(&format!("{} cleanup --discard t1", names::BIN)),
        "the lead's next step: {}",
        o.stderr
    );
    assert!(
        woke_at - t0 >= 5 * UNIT,
        "does not wake before 5 units: {}",
        woke_at - t0
    );
    assert!(
        s.delivery_rows(id).iter().any(|(_, r)| r == "gone"),
        "{:?}",
        s.delivery_rows(id)
    );
    // not twice for the same message
    let mut w = watch_with_minute(&s, UNIT as u64);
    s.assert_watch_stays_quiet(&mut w, "once per message also when the recipient ended");
}

/// A message already sent to the worker but still unread when the worker's terminal ends: no delivery will come, so the
/// banto is told of it, once
#[test]
fn watch_tells_sent_unread_message_whose_recipient_ended() {
    const UNIT: i64 = 200;
    let s = with_worker();
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    add_tries(&s, id, timefmt::now_ms(), &["sent"]);
    // after the send, the worker's terminal ends with the message unread (the watcher hears it from hc)
    s.set_status(WORKER_TERM, "finished");
    std::fs::write(
        s.dir.join("hc-events.jsonl"),
        format!(
            "{}\n",
            json!({"jsonrpc":"2.0","method":"event","params":{"seq":2,"terminal":"t9","type":"status",
                "data":{"name": WORKER_TERM, "state":"finished"}}})
        ),
    )
    .unwrap();
    let mut w = watch_with_minute(&s, UNIT as u64);
    let o = w
        .wait_for(Duration::from_secs(20))
        .expect("wakes for a sent unread message whose recipient ended");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(
        o.stderr.contains(&format!("{id} rework → worker:t1")),
        "{}",
        o.stderr
    );
    // not twice for the same message
    let mut w = watch_with_minute(&s, UNIT as u64);
    s.assert_watch_stays_quiet(&mut w, "once per sent message whose recipient ended");
}

#[test]
fn watch_ignores_message_to_discarded_task() {
    const UNIT: i64 = 200;
    let s = with_worker();
    s.set_status(WORKER_TERM, "finished");
    let now = timefmt::now_ms();
    // undelivered from before 30 units (would wake at once unless the task was discarded)
    s.insert_message_at("rework", "lead", "worker:t1", "fix it", now - 31 * UNIT);
    s.db()
        .execute(
            "INSERT INTO tasks(job, task, verify, review, removed_at) VALUES (?1, 't1', 'true', 0, ?2)
             ON CONFLICT(job, task) DO UPDATE SET removed_at=excluded.removed_at",
            rusqlite::params![JOB, now],
        )
        .unwrap();
    let mut w = watch_with_minute(&s, UNIT as u64);
    s.assert_watch_stays_quiet(&mut w, "a message to a discarded task is not undelivered");
}

#[test]
fn withdrawn_message_is_neither_redelivered_nor_woken_for() {
    const UNIT: i64 = 200;
    let s = with_worker();
    s.set_status(WORKER_TERM, "idle");
    let now = timefmt::now_ms();
    // undelivered from before 30 units (would be redelivered and woken for at once unless withdrawn)
    let id = s.insert_message_at("rework", "lead", "worker:t1", "fix it", now - 31 * UNIT);
    run(
        s.with_hc(
            s.trace_redeliver(&mut s.lead())
                .args(["withdraw", &id.to_string()]),
        ),
        None,
    )
    .ok();
    run(
        s.with_hc(s.trace_redeliver(&mut s.lead()).arg("status")),
        None,
    )
    .ok();
    assert_eq!(
        s.wait_redelivers_done(),
        0,
        "a withdrawn message is not redelivered"
    );
    assert!(s.sent().is_empty(), "{:?}", s.sent());
    assert_eq!(s.delivery_count(id, None), 0);
    let mut w = watch_with_minute(&s, UNIT as u64);
    s.assert_watch_stays_quiet(&mut w, "a withdrawn message is not undelivered");
}

#[test]
fn watch_redelivers_at_1_2_5_10_minutes_then_wakes_at_30_minutes_once() {
    // A long watcher minute, so time alone never redelivers nor reaches "undelivered 30 minutes" (a slow machine does
    // not fail it). Time moves by setting back the try times (deliveries.at) and the post time (messages.created_at),
    // and each step waits for the number of tries the children recorded.
    const UNIT: i64 = 60_000;
    let s = with_worker();
    s.set_status(WORKER_TERM, "working");
    let id = s.insert_message_at(
        "rework",
        "lead",
        "worker:t1",
        "fix it",
        timefmt::now_ms() - UNIT,
    );
    let mut w = watch_with_minute(&s, UNIT as u64);
    let back = |units: i64| {
        s.db()
            .execute(
                "UPDATE deliveries SET at=at-?2 WHERE message=?1",
                rusqlite::params![id, units * UNIT],
            )
            .unwrap();
    };
    // the sign that the watcher ran the redelivery check again: a try of another message (1 minute after its post) was recorded
    let pass_loop = || {
        let m = s.insert_message_at(
            "rework",
            "lead",
            "worker:t1",
            "marker",
            timefmt::now_ms() - UNIT,
        );
        assert!(
            s.wait_until(Duration::from_secs(10), || s.delivery_count(m, None) == 1),
            "the watcher tries the marker message: {:?}",
            s.delivery_rows(m)
        );
    };
    // the first try is 1 minute after the post; after the n-th try the gap is 1, 2, 5, 10 minutes (not one unit before)
    assert!(
        s.wait_until(Duration::from_secs(10), || s.delivery_count(id, None) == 1),
        "tried 1 minute after the post: {:?}",
        s.delivery_rows(id)
    );
    for (n, gap) in (1_i64..).zip([1, 2, 5, 10]) {
        back(gap - 1);
        pass_loop();
        assert_eq!(
            s.delivery_count(id, None),
            n,
            "not tried {} minutes after try {n}: {:?}",
            gap - 1,
            s.delivery_rows(id)
        );
        back(1);
        assert!(
            s.wait_until(Duration::from_secs(10), || s.delivery_count(id, None)
                == n + 1),
            "tried {gap} minutes after try {n}: {:?}",
            s.delivery_rows(id)
        );
    }
    let rows = s.delivery_rows(id);
    assert!(
        rows.iter().all(|(_, r)| r == "working"),
        "nothing is sent while working: {rows:?}"
    );
    assert!(s.sent().is_empty(), "{:?}", s.sent());

    let age = |units: i64| {
        s.db()
            .execute(
                "UPDATE messages SET created_at=?2 WHERE id=?1",
                rusqlite::params![id, timefmt::now_ms() - units * UNIT],
            )
            .unwrap();
    };
    // no wake 29 minutes after the post (once the check has run again, it would have woken and ended)
    age(29);
    pass_loop();
    pass_loop();
    if let Some(o) = w.wait_for(Duration::ZERO) {
        panic!("woke before 30 minutes: exit {}: {}", o.code, o.stderr);
    }
    // at 30 minutes it wakes for "undelivered 30 minutes"
    age(30);
    let o = w
        .wait_for(Duration::from_secs(20))
        .expect("wakes at undelivered 30 minutes");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains("undelivered 30 min"), "{}", o.stderr);
    assert!(
        o.stderr.contains(&format!("{id} rework → worker:t1")),
        "{}",
        o.stderr
    );

    // not twice for the same message (checked after the watcher's first check and its hc events subscription)
    let mut w = watch_with_minute(&s, UNIT as u64);
    s.assert_watch_stays_quiet(&mut w, "undelivered 30 minutes is once per message");
}

#[test]
fn watch_does_not_send_to_blocked_and_sends_once_idle() {
    // A long watcher minute, so time alone never redelivers nor wakes. The redelivery time moves by setting back the
    // ledger times by the gap, and each step waits for the number of tries the children recorded.
    const UNIT: i64 = 60_000;
    let s = with_worker();
    s.set_status(WORKER_TERM, "blocked");
    let id = s.insert_message_at(
        "rework",
        "lead",
        "worker:t1",
        "fix it",
        timefmt::now_ms() - UNIT,
    );
    let _w = watch_with_minute(&s, UNIT as u64);
    let back = |units: i64| {
        s.db()
            .execute(
                "UPDATE deliveries SET at=at-?2 WHERE message=?1",
                rusqlite::params![id, units * UNIT],
            )
            .unwrap();
    };
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .delivery_count(id, Some("blocked"))
            == 1),
        "the try while waiting for permission is recorded: {:?}",
        s.delivery_rows(id)
    );
    // the gap after the first try is 1 minute
    back(1);
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .delivery_count(id, Some("blocked"))
            == 2),
        "{:?}",
        s.delivery_rows(id)
    );
    assert!(s.sent().is_empty());
    assert!(
        !s.hc_calls().iter().any(|c| c.contains("--force")),
        "--force is not used: {:?}",
        s.hc_calls()
    );
    assert!(
        !s.hc_calls().iter().any(|c| c.starts_with("send")),
        "no send while waiting for permission"
    );
    // once permission is given, the next try (gap 2 minutes after the second) sends; a delivered message is not redelivered
    s.set_status(WORKER_TERM, "idle");
    back(2);
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .delivery_count(id, Some("sent"))
            == 1),
        "{:?}",
        s.delivery_rows(id)
    );
    let n = s.delivery_count(id, None);
    // Even with the delivered message's tries older than the longest gap (20 units, the last of REDELIVER_MINUTES), it is
    // not tried. No fixed wait: the sign is that another message added later was delivered (the check ran again).
    s.db()
        .execute(
            "UPDATE deliveries SET at=at-?2 WHERE message=?1",
            rusqlite::params![id, 100 * UNIT],
        )
        .unwrap();
    let next = s.insert_message_at(
        "rework",
        "lead",
        "worker:t1",
        "fix this too",
        timefmt::now_ms() - UNIT,
    );
    assert!(s.wait_until(
        Duration::from_secs(10),
        || s.delivery_count(next, Some("sent")) == 1
    ));
    assert_eq!(s.delivery_count(id, None), n, "no tries after delivery");
    assert_eq!(s.sent().len(), 2, "{:?}", s.sent());
    assert!(
        s.sent().iter().all(|(t, _)| t == WORKER_TERM),
        "{:?}",
        s.sent()
    );
}

#[test]
fn watch_redelivers_at_once_when_hc_events_says_idle() {
    let s = with_worker();
    s.set_status(WORKER_TERM, "idle");
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    // the ledger says waiting for permission, tried just now (time alone would not redeliver yet)
    {
        let db = s.db();
        db.execute(
            "UPDATE terms SET status='blocked', status_at=?2 WHERE name=?1",
            rusqlite::params![WORKER_TERM, timefmt::now_ms()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO deliveries(message, at, peer_status, result) VALUES (?1, ?2, 'blocked', 'blocked')",
            rusqlite::params![id, timefmt::now_ms()],
        )
        .unwrap();
    }
    std::fs::write(
        s.dir.join("hc-events.jsonl"),
        format!(
            "{}\n",
            json!({"jsonrpc":"2.0","method":"event","params":{"seq":2,"terminal":"t9","type":"status",
                "data":{"name": WORKER_TERM, "state":"live","status":{"state":"idle"}}}})
        ),
    )
    .unwrap();
    let _w = watch_with_minute(&s, 60_000);
    assert!(
        s.wait_until(Duration::from_secs(5), || s
            .delivery_count(id, Some("sent"))
            == 1),
        "sent as soon as it is idle"
    );
}

/// An hc event line that waited in the pipe of the watcher (worker idle, as hc saw it a minute ago) does not overwrite a
/// newer state that another process stored meanwhile (the worker's end). The watcher reads the line
/// after the store; a line behind it, about the lead, shows that the watcher handled it.
#[test]
fn watch_old_event_line_does_not_overwrite_a_newer_status() {
    let s = with_worker();
    let now = timefmt::now_ms();
    {
        let db = s.db();
        for (term, word) in [(WORKER_TERM, "working"), (LEAD_TERM, "idle")] {
            db.execute(
                "UPDATE terms SET status=?2, status_at=?3 WHERE name=?1",
                rusqlite::params![term, word, now - 120_000],
            )
            .unwrap();
        }
    }
    let line = |term: &str, data: Value| json!({"jsonrpc":"2.0","method":"event","params":{"seq":2,"terminal":term,"type":"status","data":data}});
    std::fs::write(
        s.dir.join("hc-events.jsonl"),
        format!(
            "{}\n{}\n",
            line(
                "t9",
                json!({"name": WORKER_TERM, "state":"live", "status":{"state":"idle"}, "status_ms": now - 60_000})
            ),
            line(
                "t5",
                json!({"name": LEAD_TERM, "state":"live", "status":{"state":"working"}})
            ),
        ),
    )
    .unwrap();
    let hold = s.dir.join("line-hold");
    std::fs::write(&hold, "").unwrap();
    let mut c = watch_cmd(&s, 60_000);
    c.env(names::env_var(names::DEV), "1")
        .env(names::env_var(names::DEV_WATCH_LINE_HOLD), &hold);
    let _w = spawn_watch(&mut c);
    assert!(
        s.wait_until(Duration::from_secs(10), || hold
            .with_extension("ready")
            .exists()),
        "the watcher read the first line of hc events and stopped"
    );
    // the worker ended, and another reader (a lead's wait, next, a delivery) stored that with its ask time
    s.db()
        .execute(
            "UPDATE terms SET status='gone', status_at=?2 WHERE name=?1",
            rusqlite::params![WORKER_TERM, timefmt::now_ms()],
        )
        .unwrap();
    std::fs::remove_file(&hold).unwrap();
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .term_status(LEAD_TERM)
            .as_deref()
            == Some("working")),
        "the watcher handled the lines"
    );
    assert_eq!(s.term_status(WORKER_TERM).as_deref(), Some("gone"));
}

/// The tries of `id`: rows with these results, each at `at` (the order is the rowid order)
fn add_tries(s: &Sandbox, id: i64, at: i64, results: &[&str]) {
    let db = s.db();
    for r in results {
        db.execute(
            "INSERT INTO deliveries(message, at, peer_status, result) VALUES (?1, ?2, NULL, ?3)",
            rusqlite::params![id, at, r],
        )
        .unwrap();
    }
}

/// A message that Stop handed back (its last try is `returned`) is not sent at once when hc says its recipient is idle,
/// so an agent that does not read is not woken at the speed of its turns; it is sent once its interval has passed
#[test]
fn watch_redelivers_a_handed_back_message_only_after_its_interval() {
    const UNIT: i64 = 60_000;
    let s = with_worker();
    s.set_status(WORKER_TERM, "idle");
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    add_tries(&s, id, timefmt::now_ms(), &["sent", "returned"]);
    // never tried: the idle event sends it at once (the sign that the watcher handled the event)
    let other = s.insert_message("rework", "lead", "worker:t1", "and this");
    std::fs::write(
        s.dir.join("hc-events.jsonl"),
        format!(
            "{}\n",
            json!({"jsonrpc":"2.0","method":"event","params":{"seq":2,"terminal":"t9","type":"status",
                "data":{"name": WORKER_TERM, "state":"live","status":{"state":"idle"}}}})
        ),
    )
    .unwrap();
    let _w = watch_with_minute(&s, UNIT as u64);
    assert!(
        s.wait_until(Duration::from_secs(5), || s
            .delivery_count(other, Some("sent"))
            == 1),
        "the message never tried is sent as soon as it is idle"
    );
    s.wait_redelivers_done();
    assert_eq!(
        s.delivery_count(id, Some("sent")),
        1,
        "the handed back message is not sent on the idle event: {:?}",
        s.delivery_rows(id)
    );
    // after its two tries the gap is 2 minutes
    s.db()
        .execute(
            "UPDATE deliveries SET at=at-?2 WHERE message=?1",
            rusqlite::params![id, 2 * UNIT],
        )
        .unwrap();
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .delivery_count(id, Some("sent"))
            == 2),
        "sent once its interval has passed: {:?}",
        s.delivery_rows(id)
    );
}

/// The stale notice names a message once, also when the message goes back and forth between delivered and handed back
#[test]
fn watch_wakes_once_for_a_stale_message_that_was_handed_back() {
    const UNIT: i64 = 60_000;
    let s = with_worker();
    s.set_status(WORKER_TERM, "working");
    let old = timefmt::now_ms() - 31 * UNIT;
    let a = s.insert_message_at("rework", "lead", "worker:t1", "fix it", old);
    let mut w = watch_with_minute(&s, UNIT as u64);
    let o = w.wait_for(Duration::from_secs(20)).expect("wakes for a");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains(&format!("{a} rework")), "{}", o.stderr);
    // a is delivered, then another message is stale (its notice is written while a is delivered)
    add_tries(&s, a, timefmt::now_ms(), &["sent"]);
    let b = s.insert_message_at("rework", "lead", "worker:t1", "and this", old);
    let mut w = watch_with_minute(&s, UNIT as u64);
    let o = w.wait_for(Duration::from_secs(20)).expect("wakes for b");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains(&format!("{b} rework")), "{}", o.stderr);
    // a is handed back: undelivered again, and already named
    add_tries(&s, a, timefmt::now_ms(), &["returned"]);
    let mut w = watch_with_minute(&s, UNIT as u64);
    s.assert_watch_stays_quiet(&mut w, "a handed back message is named once");
}

/// A message pushed 6 times (each `sent`, then handed back) and still unread is not pushed again, and the banto is told
/// once; a new message to the same recipient is still delivered
#[test]
fn watch_stops_redelivering_after_six_pushes_and_tells_the_banto_once() {
    const UNIT: i64 = 60_000;
    let s = with_worker();
    s.set_status(WORKER_TERM, "idle");
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    let long_ago = timefmt::now_ms() - 100 * UNIT;
    for _ in 0..5 {
        add_tries(&s, id, long_ago, &["sent", "returned"]);
    }
    let mut w = watch_with_minute(&s, UNIT as u64);
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .delivery_count(id, Some("sent"))
            == 6),
        "the 6th push: {:?}",
        s.delivery_rows(id)
    );
    // handed back again, and its interval long past
    add_tries(&s, id, timefmt::now_ms(), &["returned"]);
    s.db()
        .execute(
            "UPDATE deliveries SET at=at-?2 WHERE message=?1",
            rusqlite::params![id, 100 * UNIT],
        )
        .unwrap();
    let o = w
        .wait_for(Duration::from_secs(20))
        .expect("wakes for the stopped pushes");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(
        o.stderr.contains(&format!("{id} rework → worker:t1")),
        "{}",
        o.stderr
    );
    // the watcher ran the redelivery check again: a new message to the same recipient is sent
    let next = s.insert_message_at(
        "rework",
        "lead",
        "worker:t1",
        "and this",
        timefmt::now_ms() - UNIT,
    );
    let mut w = watch_with_minute(&s, UNIT as u64);
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .delivery_count(next, Some("sent"))
            == 1),
        "{:?}",
        s.delivery_rows(next)
    );
    s.assert_watch_stays_quiet(&mut w, "the banto is told once");
    assert_eq!(
        s.delivery_count(id, Some("sent")),
        6,
        "{:?}",
        s.delivery_rows(id)
    );
    assert_eq!(s.sent().len(), 2, "{:?}", s.sent());
    assert_eq!(unread(&s), 2);
}

/// The 6th push was a background wait that took the message and was killed before it printed: the watcher hands it back
/// but does not push it again, and tells the banto that the pushes stopped
#[test]
fn watch_hands_back_but_does_not_push_a_killed_waits_sixth_push() {
    const UNIT: i64 = 60_000;
    let s = with_worker();
    s.set_status(WORKER_TERM, "idle");
    s.db()
        .execute(
            "UPDATE terms SET status='idle' WHERE name=?1",
            [WORKER_TERM],
        )
        .unwrap();
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    for _ in 0..5 {
        add_tries(
            &s,
            id,
            timefmt::now_ms() - 100 * UNIT,
            &["sent", "returned"],
        );
    }
    s.db()
        .execute(
            "INSERT INTO deliveries(message, at, peer_status, result) VALUES (?1, ?2, 'wait', 'sent')",
            rusqlite::params![id, timefmt::now_ms() - 2 * UNIT],
        )
        .unwrap();
    let mut w = watch_with_minute(&s, UNIT as u64);
    let o = w
        .wait_for(Duration::from_secs(20))
        .expect("wakes for the stopped pushes");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(
        o.stderr.contains(&format!("{id} rework → worker:t1")),
        "{}",
        o.stderr
    );
    assert_eq!(s.delivery_count(id, Some("returned")), 6);
    s.wait_redelivers_done();
    assert_eq!(
        s.delivery_count(id, Some("sent")),
        6,
        "{:?}",
        s.delivery_rows(id)
    );
    assert!(s.sent().is_empty(), "{:?}", s.sent());
}

/// hc that holds `send` until `send-go` is next to it (the Sandbox is found from its own path; it stops waiting when
/// the Sandbox is gone)
const HC_SEND_GATE: &str = r#"#!/bin/sh
D=${0%/*}
if [ "$1" = send ]; then
  while [ ! -e "$D/send-go" ]; do [ -d "$D" ] || exit 9; sleep 0.05; done
fi
exec "$D/hc" "$@"
"#;

// ---- every bnt call ends with one round --------------------------------------------------------------------------

#[test]
fn every_call_ends_by_sending_own_undelivered_once_but_not_to_banto_also_from_banto() {
    let s = with_worker();
    s.set_status(WORKER_TERM, "idle");
    s.set_status(BANTO_TERM, "idle");
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    s.insert_message("info", "lead", "banto", "note");
    // a read command sends at its end too. The send runs in a child that is not waited for: the command returns even
    // with hc's send held until a signal (the wall clock is not used)
    let go = s.dir.join("send-go");
    let gate = s.dir.join("hc-gate");
    std::fs::write(&gate, HC_SEND_GATE).unwrap();
    make_executable(&gate);
    let mut c = s.lead();
    s.with_hc(s.trace_redeliver(&mut c));
    run(c.env(Tool::Hc.var(), &gate).arg("status"), None).ok();
    assert_eq!(s.delivery_count(id, None), 0, "returns before sending");
    std::fs::write(&go, "").unwrap();
    // count after every child ended (committed its ledger record); no fixed wait
    assert_eq!(s.wait_redelivers_done(), 1, "one child");
    assert_eq!(s.delivery_count(id, Some("sent")), 1);
    assert_eq!(s.sent().len(), 1, "{:?}", s.sent());
    assert_eq!(s.sent()[0].0, WORKER_TERM);
    assert!(
        s.sent().iter().all(|(t, _)| t != BANTO_TERM),
        "nothing is sent to the banto"
    );
    // a banto call also ends by sending its own undelivered messages (a request to the lead)
    s.set_status(LEAD_TERM, "blocked");
    let o = run(
        s.with_hc(s.banto().args(["post", "request", JOB])),
        Some("to one waiting for permission"),
    );
    o.fails(10);
    let id = o.message_id();
    s.db()
        .execute(
            "UPDATE deliveries SET at=at-60000 WHERE message=?1",
            rusqlite::params![id],
        )
        .unwrap();
    s.set_status(LEAD_TERM, "idle");
    run(s.with_hc(s.banto().arg("status")), None).ok();
    assert!(s.wait_until(
        Duration::from_secs(10),
        || s.delivery_count(id, Some("sent")) == 1
    ));
}

#[test]
fn failed_call_also_sends_and_recent_attempts_are_skipped() {
    let s = with_worker();
    s.set_status(WORKER_TERM, "idle");
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    // a message tried just now is skipped (just posted, or commands in a row)
    s.db()
        .execute(
            "INSERT INTO deliveries(message, at, peer_status, result) VALUES (?1, ?2, 'working', 'working')",
            rusqlite::params![id, timefmt::now_ms()],
        )
        .unwrap();
    run(
        s.with_hc(s.trace_redeliver(&mut s.lead()).arg("status")),
        None,
    )
    .ok();
    // whether a child starts is decided before the return; if one started, wait for it to end before counting
    assert_eq!(s.wait_redelivers_done(), 0, "no child when tried just now");
    assert_eq!(s.delivery_count(id, None), 1, "{:?}", s.delivery_rows(id));
    // once time has passed since the try, it sends even at the end of a failed command
    s.db()
        .execute(
            "UPDATE deliveries SET at=at-60000 WHERE message=?1",
            rusqlite::params![id],
        )
        .unwrap();
    let o = run(s.with_hc(s.lead().args(["done", "99999"])), None);
    o.fails(2);
    assert!(s.wait_until(
        Duration::from_secs(10),
        || s.delivery_count(id, Some("sent")) == 1
    ));
}

// ---- double delivery during a send -------------------------------------------------------------------------------

fn redeliver(s: &Sandbox, id: i64) -> Bg {
    let mut c = s.cmd();
    s.with_hc(&mut c);
    c.args(["hook", "redeliver", &id.to_string()]);
    Bg::spawn(&mut c, "")
}

#[test]
fn concurrent_redelivery_to_the_same_recipient_sends_once() {
    let s = with_worker();
    s.set_status(WORKER_TERM, "slow"); // send takes 1 s
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    let mut a = redeliver(&s, id);
    // start the second after the first entered the slow send (a fixed wait would not overlap them under load)
    assert!(s.wait_until(Duration::from_secs(10), || {
        s.hc_calls().iter().any(|c| c.starts_with("send"))
    }));
    let mut b = redeliver(&s, id);
    a.wait_for(Duration::from_secs(10)).expect("ends").ok();
    b.wait_for(Duration::from_secs(10)).expect("ends").ok();
    assert_eq!(s.sent().len(), 1, "{:?}", s.sent());
    assert_eq!(s.delivery_count(id, Some("sent")), 1);
}

#[test]
fn second_stop_during_a_slow_send_does_not_send_twice() {
    let s = with_worker();
    s.set_status(WORKER_TERM, "slow");
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    let stop = json!({"session_id": SID, "hook_event_name": "Stop", "stop_hook_active": false})
        .to_string();
    let hook_stop = || {
        let mut c = s.lead();
        s.trace_redeliver(s.with_hc(&mut c)).args(["hook", "stop"]);
        run(&mut c, Some(&stop)).ok();
    };
    hook_stop();
    // the second Stop after the first child entered the slow send (1 s)
    assert!(s.wait_until(Duration::from_secs(10), || {
        s.hc_calls().iter().any(|c| c.starts_with("send"))
    }));
    hook_stop();
    // count after every child ended (committed its ledger record); no fixed wait
    assert_eq!(s.wait_redelivers_done(), 2, "one child per Stop");
    assert_eq!(s.delivery_count(id, Some("sent")), 1);
    assert_eq!(s.sent().len(), 1, "{:?}", s.sent());
    // the later delivery checks read and delivered again after taking the lock (it does not send after the earlier one)
    hook_stop();
    s.wait_redelivers_done();
    assert_eq!(s.sent().len(), 1, "{:?}", s.sent());
}

// ---- bnt status ------------------------------------------------------------------------

#[test]
fn status_shows_undelivered_minutes() {
    let s = with_worker();
    let id = s.insert_message_at(
        "rework",
        "lead",
        "worker:t1",
        "fix it",
        timefmt::now_ms() - 12 * MIN_MS - 5000,
    );
    // unread messages to the banto do not count as undelivered (the watcher wakes for them)
    s.insert_message("info", "lead", "banto", "note");
    let o = run(s.banto().args(["status", "--brief"]), None);
    o.ok();
    assert!(o.stdout.contains("undelivered 12 min (1)"), "{}", o.stdout);
    let o = run(s.banto().args(["status", "--json"]), None);
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    assert_eq!(v["jobs"][0]["undelivered"], 1, "{v}");
    // status.txt shows it too
    run(s.lead().args(["post", "info"]), Some("a write")).ok();
    let txt = std::fs::read_to_string(s.root().join(names::STATUS_FILE)).unwrap();
    assert!(txt.contains("undelivered 12 min (1)"), "{txt}");
    // gone once delivered
    s.db()
        .execute(
            "INSERT INTO deliveries(message, at, peer_status, result) VALUES (?1, ?2, 'idle', 'sent')",
            rusqlite::params![id, timefmt::now_ms()],
        )
        .unwrap();
    let o = run(s.banto().args(["status", "--brief"]), None);
    assert!(!o.stdout.contains("undelivered"), "{}", o.stdout);
}

// ---- held jobs ---------------------------------------------------------------------------------------------------

#[test]
fn watch_skips_held_jobs_but_status_keeps_undelivered() {
    const UNIT: i64 = 100;
    let s = with_worker();
    s.set_status(WORKER_TERM, "idle");
    // undelivered, posted before 30 units (unless held, it would be redelivered and woken for at once)
    let id = s.insert_message_at(
        "rework",
        "lead",
        "worker:t1",
        "fix it",
        timefmt::now_ms() - 60 * UNIT,
    );
    s.db()
        .execute("UPDATE jobs SET state='held' WHERE name=?1", [JOB])
        .unwrap();
    // control: an undelivered message of the same age in another active job. The watcher wakes for it (a later sign);
    // that wake must not include the held message nor redeliver it (no fixed wait for "does not wake")
    let ctl_job = "20261116-ctl-y";
    s.seed_job(ctl_job, "active");
    let ctl = {
        let db = s.db();
        db.execute(
            "INSERT INTO messages(job, kind, sender, recipient, body, created_at) VALUES (?1, 'rework', 'lead', 'worker:t1', 'control', ?2)",
            rusqlite::params![ctl_job, timefmt::now_ms() - 60 * UNIT],
        )
        .unwrap();
        db.last_insert_rowid()
    };
    let mut c = watch_cmd(&s, UNIT as u64);
    s.trace_redeliver(&mut c);
    let o = spawn_watch(&mut c)
        .wait_for(Duration::from_secs(10))
        .expect("wakes for the control's undelivered 30 minutes");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains(&format!("{ctl} rework")), "{}", o.stderr);
    assert!(
        !o.stderr.contains(JOB),
        "no wake for undelivered messages of a held job: {}",
        o.stderr
    );
    s.wait_redelivers_done();
    assert_eq!(
        s.delivery_count(id, None),
        0,
        "a held job gets no redelivery"
    );
    assert!(
        s.sent().iter().all(|(_, text)| !text.contains("fix it")),
        "{:?}",
        s.sent()
    );
    // clear the control (the status below sees only the held message)
    {
        let db = s.db();
        db.execute("DELETE FROM deliveries WHERE message=?1", [ctl])
            .unwrap();
        db.execute("DELETE FROM messages WHERE id=?1", [ctl])
            .unwrap();
    }
    let o = run(s.banto().args(["status", "--brief"]), None);
    assert!(
        o.stdout.contains("undelivered"),
        "status keeps it: {}",
        o.stdout
    );

    // back to active (reopen and the like) makes it a target again (the recipient is working, so redelivery starts and then the wake)
    s.set_status(WORKER_TERM, "working");
    s.db()
        .execute("UPDATE jobs SET state='active' WHERE name=?1", [JOB])
        .unwrap();
    let o = watch_with_minute(&s, UNIT as u64)
        .wait_for(Duration::from_secs(10))
        .expect("wakes at undelivered 30 minutes");
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert!(o.stderr.contains("undelivered 30 min"), "{}", o.stderr);
    assert!(s.wait_until(
        Duration::from_secs(5),
        || s.delivery_count(id, Some("working")) >= 1
    ));
}

#[test]
fn banto_register_works_on_low_space_without_backup() {
    let s = Sandbox::seeded();
    let n = backups(&s).len();
    let far = timefmt::now_ms() + 40 * DAY_MS;
    let o = run(
        s.banto()
            .env(names::env_var("MIN_FREE_MB"), HUGE_MB)
            .env(names::env_var(names::DEV), "1")
            .env(names::env_var("DEV_BACKUP_NOW_MS"), far.to_string())
            .args(["banto", "register"]),
        None,
    );
    o.ok();
    assert!(o.stdout.contains("Registered as the banto"), "{}", o.stdout);
    assert_eq!(backups(&s).len(), n, "no backup without enough space");
    // other writes stop
    run(
        s.banto()
            .env(names::env_var("MIN_FREE_MB"), HUGE_MB)
            .args(["post", "request", JOB]),
        Some("full"),
    )
    .fails(11);
}

#[test]
fn lifecycle_commands_are_checked_for_space_and_flush_own_undelivered() {
    let s = with_worker();
    s.set_status(WORKER_TERM, "idle");
    let var = names::env_var("MIN_FREE_MB");
    // without enough space, note and finish write nothing either
    let note = |s: &Sandbox| -> String {
        s.db()
            .query_row("SELECT note FROM jobs WHERE name=?1", [JOB], |r| r.get(0))
            .unwrap()
    };
    run(s.lead().env(&var, HUGE_MB).args(["note", "full"]), None).fails(11);
    assert_eq!(note(&s), "");
    run(s.lead().env(&var, HUGE_MB).args(["finish", "wait"]), None).fails(11);
    assert_eq!(s.state(JOB), "active");
    // the last round applies too (at the end of note, the lead's undelivered messages go out)
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    run(s.with_hc(s.lead().args(["note", "in progress"])), None).ok();
    assert!(s.wait_until(
        Duration::from_secs(10),
        || s.delivery_count(id, Some("sent")) == 1
    ));
}

/// A `bnt wait` in the background took a message (its `sent` attempt is the wait's) and was killed before it printed:
/// the worker is idle with it unread. While a wait holds the worker's wait lock the watcher leaves it to that wait; once
/// no wait holds it, the watcher hands it back and sends it to the worker again
#[test]
fn watch_sends_again_what_a_killed_wait_took() {
    const UNIT: i64 = 60_000;
    let s = with_worker();
    s.set_status(WORKER_TERM, "idle");
    s.db()
        .execute(
            "UPDATE terms SET status='idle' WHERE name=?1",
            [WORKER_TERM],
        )
        .unwrap();
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    s.db()
        .execute(
            "INSERT INTO deliveries(message, at, peer_status, result) VALUES (?1, ?2, 'wait', 'sent')",
            rusqlite::params![id, timefmt::now_ms() - 2 * UNIT],
        )
        .unwrap();
    // another wait of the worker holds its wait lock
    let held = banto_cli::wait::try_wait_lock(&s.root(), JOB, "worker_t1")
        .unwrap()
        .expect("no wait holds it yet");
    // due by time: the sign that the watcher looked (the held wait lock leaves it to the wait)
    let other = s.insert_message_at(
        "rework",
        "lead",
        "worker:t1",
        "and this",
        timefmt::now_ms() - UNIT,
    );
    let _w = watch_with_minute(&s, UNIT as u64);
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .delivery_count(other, Some("waiting"))
            == 1),
        "{:?}",
        s.delivery_rows(other)
    );
    s.wait_redelivers_done();
    assert!(
        s.sent().is_empty(),
        "nothing is sent while a wait holds the lock: {:?}",
        s.sent()
    );
    assert_eq!(s.delivery_count(id, Some("returned")), 0);
    // the wait ends: the message the killed wait took goes to the worker again
    drop(held);
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .delivery_count(id, Some("sent"))
            == 2),
        "{:?}",
        s.delivery_rows(id)
    );
    assert!(
        s.sent().iter().any(|(t, _)| t == WORKER_TERM),
        "{:?}",
        s.sent()
    );
}
