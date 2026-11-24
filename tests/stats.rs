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
