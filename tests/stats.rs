//! `bnt-stats`: the read-only bin that counts the judgment-quality numbers from events.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use serde_json::{Value, json};

/// The time base of the fixture events (2026-11-16 05:30:00 in the test time zone); every date is made from it.
const BASE: i64 = 1_794_774_600_000;

fn post(s: &Sandbox, at: i64, actor: &str, kind: &str, to: &str) {
    s.db()
        .execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, ?3, 'post', ?4)",
            rusqlite::params![
                at,
                JOB,
                actor,
                serde_json::json!({"message": 0, "kind": kind, "to": to, "ref": null}).to_string()
            ],
        )
        .unwrap();
}

#[test]
fn rework_rate_and_final_resent() {
    let s = Sandbox::seeded();
    for i in 0..4 {
        post(&s, BASE + i * 1000, "worker:a", "report", "lead");
    }
    post(&s, BASE + 1500, "lead", "rework", "worker:a");
    post(&s, BASE + 5000, "lead", "final", "banto");
    post(&s, BASE + 6000, "lead", "final", "banto");
    let o = run(s.stats().args(["--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    assert_eq!(v["rework_rate"], serde_json::json!(0.25), "{v}");
    assert_eq!(v["final_resent"], serde_json::json!(1), "{v}");
}

#[test]
fn since_without_events_is_zero() {
    let s = Sandbox::seeded();
    post(&s, BASE, "worker:a", "report", "lead");
    let o = run(s.stats().args(["--since", "2099-01-01", "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    assert_eq!(v["reports"], serde_json::json!(0), "{v}");
    assert_eq!(v["rework"], serde_json::json!(0), "{v}");
    assert_eq!(v["final_resent"], serde_json::json!(0), "{v}");
}

#[test]
fn day_bounds_follow_tz() {
    let s = Sandbox::seeded();
    // BASE = 2026-11-15 20:30:00 UTC (the day before); 4 hours later = 2026-11-16 00:30:00 UTC (that day)
    post(&s, BASE, "worker:a", "report", "lead");
    post(&s, BASE + 4 * 3600 * 1000, "worker:a", "report", "lead");
    let o = run(
        s.stats()
            .env("TZ", "UTC")
            .args(["--since", "2026-11-16", "--json"]),
        None,
    );
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    assert_eq!(v["reports"], serde_json::json!(1), "{v}");
}

fn note(s: &Sandbox, at: i64, data: &Value) -> i64 {
    let db = s.db();
    db.execute(
        "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'bnt', 'note', ?3)",
        rusqlite::params![at, JOB, data.to_string()],
    )
    .unwrap();
    db.last_insert_rowid()
}

fn start(s: &Sandbox, at: i64, task: &str, extra: Value) -> i64 {
    let mut d = json!({"op": "verify-start", "task": task, "cmd": "x", "cwd": "/", "head": "h", "timeout_s": 1});
    if let (Value::Object(m), Value::Object(e)) = (&mut d, extra) {
        m.extend(e);
    }
    note(s, at, &d)
}

fn done(s: &Sandbox, at: i64, task: &str, run: i64, busy: bool, ms: i64) {
    note(
        s,
        at,
        &json!({"op": "verify-done", "task": task, "run": run, "rc": 0, "head": "h", "busy": busy, "ms": ms}),
    );
}

#[test]
fn verify_counts_by_scope() {
    let s = Sandbox::seeded();
    // task: one plain run (30 s)
    let r = start(&s, BASE, "a", json!({"scope": "task", "full": false}));
    done(&s, BASE + 30_000, "a", r, false, 30_000);
    // task: busy twice, then run 60 s later (10 s)
    let r = start(&s, BASE + 100_000, "b", json!({"scope": "task"}));
    done(&s, BASE + 100_000, "b", r, true, 0);
    let r2 = start(&s, BASE + 130_000, "b", json!({"scope": "task"}));
    done(&s, BASE + 130_000, "b", r2, true, 0);
    let r = start(&s, BASE + 160_000, "b", json!({"scope": "task"}));
    done(&s, BASE + 170_000, "b", r, false, 10_000);
    // integration: one with full (100 s)
    let r = start(
        &s,
        BASE + 200_000,
        "_integration",
        json!({"scope": "integration", "full": true}),
    );
    done(&s, BASE + 300_000, "_integration", r, false, 100_000);
    // one sync (5 s)
    let r = start(
        &s,
        BASE + 400_000,
        "_integration",
        json!({"scope": "sync", "full": false}),
    );
    done(&s, BASE + 405_000, "_integration", r, false, 5_000);
    // one old integration without a scope (7 s)
    let r = start(&s, BASE + 500_000, "_integration", json!({}));
    done(&s, BASE + 507_000, "_integration", r, false, 7_000);
    let o = run(s.stats().args(["--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    let vf = &v["verify"];
    assert_eq!(
        vf["task"],
        json!({"runs": 2, "ms": 40_000, "full": 0, "busy": 2, "wait_ms": 60_000}),
        "{v}"
    );
    assert_eq!(
        vf["integration"],
        json!({"runs": 2, "ms": 107_000, "full": 1, "busy": 0, "wait_ms": 0}),
        "{v}"
    );
    assert_eq!(
        vf["sync"],
        json!({"runs": 1, "ms": 5_000, "full": 0, "busy": 0, "wait_ms": 0}),
        "{v}"
    );
}

/// bnt-stats opens the ledger read-only: on a root without a ledger it does not create one (exit 3)
#[test]
fn no_ledger_is_not_created() {
    let s = Sandbox::new();
    let o = run(s.stats().args(["--json"]), None);
    assert_eq!(o.code, 3, "{}", o.stderr);
    assert!(!s.root().join(banto_cli::names::DB_FILE).exists());
}

/// `--cache`: a worker session whose third turn comes 10 minutes after the second and reads nothing from the cache is
/// one miss in the 5-60 minute bucket, weighted as a 5-minute write
#[test]
fn cache_miss_after_a_gap() {
    let s = Sandbox::seeded();
    s.bind(JOB, "worker", Some("a"), "bind-w", Some("sid-w"));
    let dir = s.dir.join(".claude/projects/-w");
    std::fs::create_dir_all(&dir).unwrap();
    let user = |ts: &str| json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": "x"}});
    let turn = |ts: &str, id: &str, cw: i64, cr: i64, content: Value| {
        json!({"type": "assistant", "timestamp": ts, "message": {"id": id, "content": content, "usage": {
            "input_tokens": 10, "cache_creation_input_tokens": cw, "cache_read_input_tokens": cr,
            "cache_creation": {"ephemeral_5m_input_tokens": cw, "ephemeral_1h_input_tokens": 0}}}})
    };
    let lines = [
        user("2026-11-15T20:30:00.000Z"),
        turn("2026-11-15T20:30:01.000Z", "m1", 30_000, 0, json!([])),
        user("2026-11-15T20:31:00.000Z"),
        turn(
            "2026-11-15T20:31:05.000Z",
            "m2",
            100,
            30_000,
            json!([{"type": "text", "text": "x"}]),
        ),
        // the same message again with its tool call (one turn)
        turn(
            "2026-11-15T20:31:05.500Z",
            "m2",
            100,
            30_000,
            json!([{"type": "tool_use", "name": "Bash", "input": {"command": "bnt wait 1"}}]),
        ),
        user("2026-11-15T20:41:05.000Z"),
        turn("2026-11-15T20:41:10.000Z", "m3", 30_100, 0, json!([])),
    ];
    let text: Vec<String> = lines.iter().map(Value::to_string).collect();
    std::fs::write(dir.join("sid-w.jsonl"), text.join("\n") + "\n").unwrap();
    let o = run(s.stats().args(["--cache", "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    let w = &v["cache"]["worker"];
    assert_eq!(w["turns"], json!(3), "{v}");
    assert_eq!(w["misses"], json!(1), "{v}");
    assert_eq!(w["gap_under_5m"], json!(0), "{v}");
    assert_eq!(w["gap_5m_to_60m"], json!(1), "{v}");
    assert_eq!(w["gap_over_60m"], json!(0), "{v}");
    assert_eq!(w["w"], json!(37_625.0), "{v}");
    assert_eq!(w["not_found"], json!(0), "{v}");
}

/// Writes the conversation log of session `sid` (under the sandbox's `.claude/projects`) with two turns 10 minutes
/// apart, where the second reads nothing from the cache: one miss.
fn one_miss_log(s: &Sandbox, sid: &str) {
    let dir = s.dir.join(".claude/projects/-w");
    std::fs::create_dir_all(&dir).unwrap();
    let user = |ts: &str| json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": "x"}});
    let turn = |ts: &str, id: &str| {
        json!({"type": "assistant", "timestamp": ts, "message": {"id": id, "content": [], "usage": {
            "input_tokens": 10, "cache_creation_input_tokens": 30_000, "cache_read_input_tokens": 0,
            "cache_creation": {"ephemeral_5m_input_tokens": 30_000, "ephemeral_1h_input_tokens": 0}}}})
    };
    let lines = [
        user("2026-11-15T20:30:00.000Z"),
        turn("2026-11-15T20:30:01.000Z", "m1"),
        user("2026-11-15T20:40:00.000Z"),
        turn("2026-11-15T20:40:01.000Z", "m2"),
    ];
    let text: Vec<String> = lines.iter().map(Value::to_string).collect();
    std::fs::write(dir.join(format!("{sid}.jsonl")), text.join("\n") + "\n").unwrap();
}

fn cache_worker(s: &Sandbox) -> Value {
    let o = run(s.stats().args(["--cache", "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    v["cache"]["worker"].clone()
}

/// `--cache`: a worker terminal that had session A and then session B (started again) counts the misses of both
#[test]
fn cache_counts_earlier_sessions_of_a_terminal() {
    let s = Sandbox::seeded();
    s.bind(JOB, "worker", Some("a"), "bind-w", Some("sid-a"));
    s.bind(JOB, "worker", Some("a"), "bind-w", Some("sid-b"));
    one_miss_log(&s, "sid-a");
    one_miss_log(&s, "sid-b");
    let w = cache_worker(&s);
    assert_eq!(w["sessions"], json!(2), "{w}");
    assert_eq!(w["misses"], json!(2), "{w}");
    assert_eq!(w["not_found"], json!(0), "{w}");
}

/// A 1.9 ledger (no session history) whose worker terminal is bound to a session is upgraded when `bnt` opens it, and
/// that session is counted by `--cache`
#[test]
fn upgrade_from_1_9_keeps_the_current_session() {
    let s = Sandbox::seeded();
    s.bind(JOB, "worker", Some("a"), "bind-w", Some("sid-a"));
    s.db()
        .execute_batch(
            "DROP TABLE IF EXISTS term_sessions; UPDATE meta SET value='1.9' WHERE key='schema_version';",
        )
        .unwrap();
    one_miss_log(&s, "sid-a");
    run(s.cmd().args(["status", "--no-hc"]), None).ok();
    let o = run(s.cmd().args(["version", "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    assert_eq!(v["schema"], json!("1.12"), "{v}");
    let w = cache_worker(&s);
    assert_eq!(w["sessions"], json!(1), "{w}");
    assert_eq!(w["misses"], json!(1), "{w}");
}

/// A 1.9 `bnt` that binds a 1.10 ledger's worker terminal to a new session sets terms.session_id but adds no
/// term_sessions row; the next open by this `bnt` adds it, so `--cache` counts both sessions
#[test]
fn session_written_by_1_9_into_1_10_is_counted() {
    let s = Sandbox::seeded();
    s.bind(JOB, "worker", Some("a"), "bind-w", Some("sid-a"));
    s.db()
        .execute_batch("UPDATE terms SET session_id='sid-b' WHERE bind='bind-w';")
        .unwrap();
    one_miss_log(&s, "sid-a");
    one_miss_log(&s, "sid-b");
    run(s.cmd().args(["status", "--no-hc"]), None).ok();
    let w = cache_worker(&s);
    assert_eq!(w["sessions"], json!(2), "{w}");
    assert_eq!(w["misses"], json!(2), "{w}");
}

/// A 1.9 `bnt` that moves a 1.10 ledger's banto to session A and then to B (clear) leaves no term_sessions row for A
/// and keeps only B in terms; A is in the user-prompt event its hook wrote. The next open by this `bnt` copies A in from
/// that event, so `--cache` counts the misses of both
#[test]
fn banto_session_overwritten_by_1_9_is_counted() {
    let s = Sandbox::seeded();
    s.db()
        .execute_batch(&format!(
            "UPDATE terms SET session_id='sid-a' WHERE role='banto';
             INSERT INTO events(at, job, actor, ev, data)
               VALUES ({BASE}, NULL, 'hook:user-prompt', 'user-prompt', '{{\"session\":\"sid-a\",\"prompt\":\"x\"}}');
             UPDATE terms SET session_id='sid-b' WHERE role='banto';"
        ))
        .unwrap();
    one_miss_log(&s, "sid-a");
    one_miss_log(&s, "sid-b");
    run(s.cmd().args(["status", "--no-hc"]), None).ok();
    let o = run(s.stats().args(["--cache", "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    assert_eq!(v["cache"]["banto"]["misses"], json!(2), "{v}");
}

/// Writes the conversation logs of the seeded lead session (two turns; the first has two lines whose output grows) and
/// of a worker session `sid-w` of the same job (one turn; a later line with a smaller output).
/// Lead: 05:31 (10 + 100 + 0 + 50 = 160) and 05:40 (20 + 0 + 100 + 7 = 127). Worker: 05:32 (1 + 1000 + 2000 + 300).
fn token_logs(s: &Sandbox) {
    s.bind(JOB, "worker", Some("a"), "bind-w", Some("sid-w"));
    let dir = s.dir.join(".claude/projects/-w");
    std::fs::create_dir_all(&dir).unwrap();
    let user = |ts: &str| json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": "x"}});
    let turn = |ts: &str, id: &str, u: [i64; 4]| {
        json!({"type": "assistant", "timestamp": ts, "message": {"id": id, "content": [], "usage": {
            "input_tokens": u[0], "cache_creation_input_tokens": u[1], "cache_read_input_tokens": u[2],
            "output_tokens": u[3]}}})
    };
    let write = |sid: &str, lines: &[Value]| {
        let text: Vec<String> = lines.iter().map(Value::to_string).collect();
        std::fs::write(dir.join(format!("{sid}.jsonl")), text.join("\n") + "\n").unwrap();
    };
    write(
        SID,
        &[
            user("2026-11-15T20:30:00.000Z"),
            turn("2026-11-15T20:31:00.000Z", "l1", [10, 100, 0, 5]),
            turn("2026-11-15T20:31:01.000Z", "l1", [10, 100, 0, 50]),
            user("2026-11-15T20:39:00.000Z"),
            turn("2026-11-15T20:40:00.000Z", "l2", [20, 0, 100, 7]),
        ],
    );
    write(
        "sid-w",
        &[
            user("2026-11-15T20:31:30.000Z"),
            turn("2026-11-15T20:32:00.000Z", "w1", [1, 1000, 2000, 300]),
            turn("2026-11-15T20:32:01.000Z", "w1", [1, 1000, 2000, 200]),
        ],
    );
}

fn tokens_json(s: &Sandbox, extra: &[&str]) -> Value {
    let o = run(s.stats().args(["--tokens", "--json"]).args(extra), None);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    v["tokens"].clone()
}

/// `--tokens`: per role and per job sums, with the output of a turn the largest among the lines of its message id
#[test]
fn tokens_per_role_and_job() {
    let s = Sandbox::seeded();
    token_logs(&s);
    let t = tokens_json(&s, &[]);
    assert_eq!(
        t["lead"],
        json!({"sessions": 1, "not_found": 0, "jobs": 1, "turns": 2, "input": 30, "cache_write": 100,
               "cache_read": 100, "output": 57, "total": 287, "per_job": 287.0}),
        "{t}"
    );
    assert_eq!(t["worker"]["turns"], json!(1), "{t}");
    assert_eq!(t["worker"]["output"], json!(300), "{t}");
    assert_eq!(t["worker"]["total"], json!(3301), "{t}");
    assert_eq!(t["jobs"][0]["job"], json!(JOB), "{t}");
    assert_eq!(t["jobs"][0]["lead"]["total"], json!(287), "{t}");
    assert_eq!(t["jobs"][0]["worker"]["total"], json!(3301), "{t}");
    assert_eq!(t["jobs"][0]["reviewer"]["total"], json!(0), "{t}");
}

/// `--split` at a local time between two lead turns puts the first before and the second after
#[test]
fn tokens_split_at_a_time() {
    let s = Sandbox::seeded();
    token_logs(&s);
    let t = tokens_json(&s, &["--split", "2026-11-16T05:35"]);
    assert_eq!(t["before"]["lead"]["total"], json!(160), "{t}");
    assert_eq!(t["after"]["lead"]["total"], json!(127), "{t}");
    assert_eq!(t["before"]["worker"]["total"], json!(3301), "{t}");
    assert_eq!(t["after"]["worker"]["turns"], json!(0), "{t}");
    assert_eq!(t["change"]["lead"], json!(-20.625), "{t}");
    assert_eq!(t["change"]["worker"], Value::Null, "{t}");
}

/// `--split <version>` takes the time of the first install ok line of that version in the release history
#[test]
fn tokens_split_at_a_version() {
    let s = Sandbox::seeded();
    token_logs(&s);
    let rel = s.dir.join(banto_cli::names::RELEASES_REL);
    std::fs::create_dir_all(&rel).unwrap();
    std::fs::write(
        rel.join(banto_cli::names::RELEASES_HISTORY),
        "# time\tkind\tversion\tprevious\tresult\tSHA\tnote\tjob\n\
         2026-11-16T05:20:00+0900\tinstall\tabc1234\t-\tng-build\tabc1234\tx\tj\n\
         2026-11-15T20:35:00+0000\tinstall\tabc1234\t-\tok\tabc1234\tx\tj\n\
         2026-11-16T05:45:00+0900\tinstall\tabc1234\t-\tok\tabc1234\tx\tj\n",
    )
    .unwrap();
    let t = tokens_json(&s, &["--split", "abc1234"]);
    assert_eq!(t["split_at"], json!(BASE + 5 * 60_000), "{t}");
    assert_eq!(t["before"]["lead"]["turns"], json!(1), "{t}");
    assert_eq!(t["after"]["lead"]["turns"], json!(1), "{t}");
    let o = run(s.stats().args(["--tokens", "--split", "zzz"]), None);
    assert_eq!(o.code, 2, "{}", o.stderr);
}
