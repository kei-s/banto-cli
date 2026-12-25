//! The read-only JSON for the screen (the UI): `status --json [--all] [--no-hc]`, `show <job> --json`,
//! `show <message ID> --json`, `queue list [--all] --json`. Fixed key sets, and reading only (the ledger file and events do not change).

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::BTreeSet;

use banto_cli::error::Code;
use banto_cli::names;
use common::*;
use serde_json::Value;

/// The name of the finished job
const DONE: &str = "20261115-old-done";
/// A worker terminal (left behind by the finished job; a candidate that status asks hc about)
const STRAY: &str = "olddone-a";

fn keys(v: &Value) -> BTreeSet<String> {
    v.as_object()
        .unwrap_or_else(|| panic!("not an object: {v}"))
        .keys()
        .cloned()
        .collect()
}

fn set(xs: &[&str]) -> BTreeSet<String> {
    xs.iter().map(|s| s.to_string()).collect()
}

fn json_of(o: &Out) -> Value {
    serde_json::from_str(o.stdout.trim())
        .unwrap_or_else(|e| panic!("not JSON ({e}):\n{}\n{}", o.stdout, o.stderr))
}

/// A ledger with two jobs (the running JOB and the finished DONE), tasks, terminals, a declaration, messages and a queue
fn fixture() -> Sandbox {
    let s = Sandbox::seeded();
    s.hc();
    run(
        s.dev().args([
            "dev",
            "seed-job",
            DONE,
            "--state",
            "done",
            "--project",
            "banto-cli",
            "--short",
            "olddone",
        ]),
        None,
    )
    .ok();
    s.bind(DONE, "worker", Some("a"), "bind-done-worker", None);
    let db = s.db();
    let now = banto_cli::timefmt::now_ms();
    db.execute(
        "UPDATE jobs SET result='success', closed_at=?2, repo='/r', branch='bnt/old-done', pr_url='https://example.invalid/pr/1' WHERE name=?1",
        rusqlite::params![DONE, now],
    )
    .unwrap();
    db.execute(
        "INSERT INTO tasks(job, task, wave, verify, review, worker, wt, branch, verify_rc, merged_at)
         VALUES (?1, 'a', 1, 'true', 0, ?2, '/wt/a', 'bnt/old-done--a', 0, ?3)",
        rusqlite::params![DONE, STRAY, now],
    )
    .unwrap();
    db.execute(
        "INSERT INTO tasks(job, task, wave, verify, review) VALUES (?1, 'b', 2, 'mise run ci', 1)",
        [JOB],
    )
    .unwrap();
    db.execute(
        "INSERT INTO tasks(job, task, wave, verify, review, worker) VALUES (?1, 'c', 1, 'true', 0, 'demox-c')",
        [JOB],
    )
    .unwrap();
    db.execute(
        "INSERT INTO declares(job, repo, paths, shared, base_branch, exclusive) VALUES (?1, '/r', '[\"src\"]', '[]', 'main', 1)",
        [JOB],
    )
    .unwrap();
    let decisions = serde_json::json!([{
        "n": 1, "title": "Title1", "decide": "what", "options": ["Plan A", "Plan B"],
        "recommend": "Plan A", "reason": "fast", "if_not": "go with Plan A"
    }])
    .to_string();
    db.execute(
        "INSERT INTO messages(job, kind, sender, recipient, body, decisions, created_at)
         VALUES (?1, 'question', 'lead', 'banto', ?2, ?3, ?4)",
        rusqlite::params![
            JOB,
            "I want to ask\n\n## Decision 1: Title1\nmore body",
            decisions,
            now
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO messages(job, kind, sender, recipient, body, created_at) VALUES (?1, 'info', 'lead', 'banto', 'notice', ?2)",
        rusqlite::params![JOB, now + 1],
    )
    .unwrap();
    // done, withdrawn, and to the lead: not in open_messages
    db.execute(
        "INSERT INTO messages(job, kind, sender, recipient, body, created_at, read_at, done_at) VALUES (?1, 'info', 'lead', 'banto', 'handled', ?2, ?2, ?2)",
        rusqlite::params![JOB, now + 2],
    )
    .unwrap();
    db.execute(
        // withdrawn as bnt writes it (withdrawal fills read_at and done_at too)
        "INSERT INTO messages(job, kind, sender, recipient, body, created_at, read_at, done_at, superseded) VALUES (?1, 'question', 'lead', 'banto', 'withdrawn', ?2, ?2, ?2, 1)",
        rusqlite::params![JOB, now + 3],
    )
    .unwrap();
    db.execute(
        "INSERT INTO messages(job, kind, sender, recipient, body, approve, created_at) VALUES (?1, 'answer', 'banto', 'lead', 'answer', 'merge,install', ?2)",
        rusqlite::params![JOB, now + 4],
    )
    .unwrap();
    db.execute(
        "INSERT INTO queue(at, args, body, reason) VALUES (?1, '[\"--project\",\"p\",\"x\",\"title\"]', 'job text', 'later')",
        [now],
    )
    .unwrap();
    db.execute(
        "INSERT INTO queue(at, args, body) VALUES (?1, '[\"--project\",\"p\",\"y\",\"title2\"]', 'job text 2')",
        [now],
    )
    .unwrap();
    db.execute(
        "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, NULL, 'banto', 'queue', '{\"op\":\"cancel\",\"id\":2,\"reason\":\"not needed\"}')",
        [now],
    )
    .unwrap();
    s
}

/// Watches the ledger for writes: `PRAGMA data_version` of a connection kept open (it changes when another connection
/// commits; WAL checkpoints and file mtimes do not move it), the events row count, and the read and done columns of messages
struct Writes {
    db: rusqlite::Connection,
    version: i64,
    rows: (i64, Vec<String>),
}

fn data_version(db: &rusqlite::Connection) -> i64 {
    db.query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap()
}

fn ledger_rows(db: &rusqlite::Connection) -> (i64, Vec<String>) {
    let events = db
        .query_row("SELECT count(*) FROM events", [], |r| r.get(0))
        .unwrap();
    let mut st = db
        .prepare("SELECT id, read_at, done_at, superseded FROM messages ORDER BY id")
        .unwrap();
    let message = st
        .query_map([], |r| {
            Ok(format!(
                "{}:{:?}:{:?}:{}",
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, i64>(3)?
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    (events, message)
}

impl Writes {
    fn watch(s: &Sandbox) -> Writes {
        let db = s.db();
        let version = data_version(&db);
        let rows = ledger_rows(&db);
        Writes { db, version, rows }
    }

    /// What changed since the watch began, if anything was written
    fn changed(&self) -> Option<String> {
        let (v, rows) = (data_version(&self.db), ledger_rows(&self.db));
        (v != self.version || rows != self.rows).then(|| {
            format!(
                "data_version {} → {v}, events {} → {}, message {:?} → {:?}",
                self.version, self.rows.0, rows.0, self.rows.1, rows.1
            )
        })
    }
}

/// A call that is neither the banto nor a lead (the screen), with a fake hc
fn ui(s: &Sandbox) -> std::process::Command {
    let mut c = s.cmd();
    s.with_hc(&mut c);
    c
}

/// Whether the hc calls only read (`ls --all --json` for the terminal states; `ls --json` and `get <terminal> --json` for the stray check)
fn hc_reads_only(calls: &[String]) -> bool {
    calls.iter().all(|c| {
        c == "ls --all --json"
            || c == "ls --json"
            || (c.starts_with("get ") && c.ends_with(" --json"))
    })
}

/// Reads only: the ledger file and the events count do not change. With --no-hc hc is not called; without it hc only
/// reads (show and status call `ls --all --json` to show terminals that hc says ended as gone)
fn read_only(s: &Sandbox, args: &[&str]) -> Value {
    let w = Writes::watch(s);
    let _ = std::fs::remove_file(s.dir.join("hc-calls.log"));
    let o = run(ui(s).args(args), None);
    o.ok();
    if let Some(c) = w.changed() {
        panic!("{args:?}: wrote the ledger ({c})");
    }
    let calls = s.hc_calls();
    if args.contains(&"--no-hc") {
        assert!(calls.is_empty(), "{args:?}: called hc: {calls:?}");
    } else {
        assert!(hc_reads_only(&calls), "{args:?}: wrote to hc: {calls:?}");
    }
    json_of(&o)
}

const STATUS_TOP: &[&str] = &[
    "schema",
    "json",
    "generated_at",
    "banto",
    "banto_unread",
    "banto_watch",
    // the terminal banto's watcher (running, down, not-applicable)
    "banto_watcher",
    "jobs",
    "stray_workers",
    // VERIFY slot queue
    "verify_queue",
    // owners of conversations
    "convs",
    // count of open backlog items
    "backlog",
    "exclusive",
    "hc_skipped",
    "all",
    "done_limit",
    "done_omitted",
    "open_messages",
    "done_since",
    // pause (null when not paused)
    "paused",
    // open ledger asks ([] when none)
    "open_asks",
    // permission prompts that wait ([] when none)
    "open_perms",
    // alarms ([] when none)
    // gate waits ([] when none)
    "gate_waits",
    "alarms", // ms per section (values not checked)
    "timing_ms",
];

const JOB_KEYS: &[&str] = &[
    // the first keys
    "name",
    "short",
    "kind",
    "state",
    "state_label",
    "note",
    "epoch",
    "wait_ok",
    "unread_to_lead",
    "oldest_unread_to_lead",
    "unread_to_banto",
    "unanswered",
    "oldest_unanswered",
    "oldest_unanswered_id",
    "bound",
    "undelivered",
    "oldest_undelivered",
    "ops_pending",
    "closing_since",
    // keys added later
    "theme",
    "project",
    "repo",
    "branch",
    "base",
    "model",
    "result",
    "pr_url",
    "pr_head",
    "created_at",
    "closed_at",
    "tasks",
    "terms",
    // the job allows MCP (start --mcp; an added key, the json version stays)
    "mcp",
    // the job allows the web (start --web; an added key)
    "web",
    // the job makes artifacts (start --artifact; an added key)
    "artifact",
    // where the lead runs (start --surface; an added key)
    "surface",
    // the English result word (an added key)
    "outcome",
];

const TASK_KEYS: &[&str] = &[
    "task",
    "wave",
    "verify",
    "setup",
    "review",
    "allow",
    "worker",
    "wt",
    "branch",
    "report_sha",
    "verify_rc",
    "verify_head",
    "rework",
    "merged_at",
    "removed_at",
    "state",
    "state_label",
    "report",
];

const TERM_KEYS: &[&str] = &["name", "role", "status", "status_at", "bound", "resident"];

/// The common keys of a message object (the three places print the same; jsonout::message_common)
const MESSAGE_COMMON_KEYS: &[&str] = &[
    "id",
    "job",
    "kind",
    "sender",
    "recipient",
    "ref",
    "created_at",
    "read_at",
    "done_at",
    "superseded",
    "needs_answer",
    // a post info --wake message
    "wake",
    // the machine code of a fixed message, or null
    "code",
    // a declaration info, a post info --decided info
    "declare",
    "decided",
    "first_line",
    "decisions",
];

/// The keys that open_messages[] of status --json adds
const OPEN_MESSAGE_EXTRA: &[&str] = &[
    "job_state",
    // the ID of the open ledger ask of the message, or null
    "ask",
    // the ID, state and answered_at of the last ask (any state) that refers to the message, or null
    "last_ask",
    "ask_state",
    "ask_answered_at",
];

/// The keys that message of show <message ID> --json adds
const MESSAGE_EXTRA: &[&str] = &["body", "approve", "wait_ok", "sections"];

fn open_message_keys() -> std::collections::BTreeSet<String> {
    let mut k = set(MESSAGE_COMMON_KEYS);
    k.extend(set(OPEN_MESSAGE_EXTRA));
    k
}

fn job_of<'a>(v: &'a Value, name: &str) -> Option<&'a Value> {
    v["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
}

#[test]
fn status_json_all_no_hc_keys_and_read_only() {
    let s = fixture();
    let v = read_only(&s, &["status", "--json", "--all", "--no-hc"]);
    assert_eq!(keys(&v), set(STATUS_TOP));
    assert_eq!(v["schema"], banto_cli::ledger::schema_version());
    assert_eq!(v["json"], 4);
    assert_eq!(v["all"], true);
    assert_eq!(v["hc_skipped"], true);
    assert!(v["stray_workers"].is_null(), "--no-hc shows no strays");
    assert_eq!(v["done_omitted"], 0);
    assert_eq!(v["done_limit"], banto_cli::jsonout::DONE_LIMIT);

    // done too
    let d = job_of(&v, DONE).expect("--all shows done");
    let r = job_of(&v, JOB).unwrap();
    for x in [d, r] {
        assert_eq!(keys(x), set(JOB_KEYS), "{}", x["name"]);
    }
    assert_eq!(d["state"], "done");
    assert_eq!(d["result"], "success");
    assert_eq!(d["project"], "banto-cli");
    assert_eq!(d["theme"], "old-done");
    assert_eq!(d["pr_url"], "https://example.invalid/pr/1");
    assert!(d["closed_at"].is_i64());

    // tasks and state words
    let tasks = r["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2);
    for t in tasks.iter().chain(d["tasks"].as_array().unwrap()) {
        assert_eq!(keys(t), set(TASK_KEYS), "{t}");
    }
    let word = |ts: &Value, name: &str| {
        ts.as_array()
            .unwrap()
            .iter()
            .find(|t| t["task"] == name)
            .unwrap()["state"]
            .clone()
    };
    assert_eq!(word(&r["tasks"], "b"), "todo");
    assert_eq!(word(&r["tasks"], "c"), "working");
    assert_eq!(word(&d["tasks"], "a"), "merged");
    assert_eq!(r["tasks"][0]["task"], "c", "order by wave and name");

    // terms
    let terms = r["terms"].as_array().unwrap();
    assert!(!terms.is_empty());
    for t in terms.iter().chain(d["terms"].as_array().unwrap()) {
        assert_eq!(keys(t), set(TERM_KEYS), "{t}");
    }
    assert!(
        terms
            .iter()
            .any(|t| t["role"] == "lead" && t["bound"] == true)
    );

    // open messages to the banto (question, info; not done, withdrawn or to the lead)
    let om = v["open_messages"].as_array().unwrap();
    assert_eq!(om.len(), 2, "{om:?}");
    for m in om {
        assert_eq!(keys(m), open_message_keys(), "{m}");
    }
    assert_eq!(om[0]["kind"], "question");
    assert_eq!(om[0]["needs_answer"], true);
    assert_eq!(om[0]["first_line"], "I want to ask");
    // the decisions have every item, the same as show <message ID> --json (old messages too have approve (null: not
    // written), recommend_index, undo and unverified)
    assert_eq!(
        om[0]["decisions"],
        serde_json::json!([{
            "n": 1, "title": "Title1", "decide": "what", "options": ["Plan A", "Plan B"],
            "recommend": "Plan A", "reason": "fast", "if_not": "go with Plan A",
            "approve": null, "recommend_index": null, "undo": null, "unverified": null
        }])
    );
    for p in om[0]["decisions"].as_array().unwrap() {
        assert_eq!(keys(p), set(DECISION_KEYS), "{p}");
    }
    assert!(om[0].get("body").is_none(), "no body without --with-body");
    assert_eq!(om[1]["kind"], "info");
    assert_eq!(om[1]["needs_answer"], false);
    assert_eq!(om[1]["decisions"], serde_json::json!([]));
}

#[test]
fn status_json_without_all_keeps_old_shape() {
    let s = fixture();
    let v = read_only(&s, &["status", "--json", "--no-hc"]);
    assert_eq!(keys(&v), set(STATUS_TOP));
    assert_eq!(v["all"], false);
    assert!(job_of(&v, DONE).is_none(), "no done without --all");
    assert_eq!(v["done_omitted"], 1);
    let r = job_of(&v, JOB).unwrap();
    assert_eq!(keys(r), set(JOB_KEYS));
    assert_eq!(r["unanswered"], 1);
    // declares.exclusive is no longer read; the key stays empty until the next JSON version
    assert_eq!(v["exclusive"], serde_json::json!([]));
}

#[test]
fn status_json_all_limits_done() {
    let s = fixture();
    let db = s.db();
    let limit = banto_cli::jsonout::DONE_LIMIT;
    for i in 0..limit {
        db.execute(
            "INSERT INTO jobs(name, short, theme, project, kind, model, state, created_at, closed_at)
             VALUES (?1, ?2, 'x', 'none', 'scratch', 'opus', 'done', 1, ?3)",
            rusqlite::params![format!("20261101-many-{i}"), format!("many{i}"), 1000 + i],
        )
        .unwrap();
    }
    drop(db);
    let v = read_only(&s, &["status", "--json", "--all", "--no-hc"]);
    let done: Vec<&Value> = v["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["state"] == "done")
        .collect();
    assert_eq!(i64::try_from(done.len()).unwrap(), limit);
    assert_eq!(v["done_omitted"], 1);
    // keeps the newest by closing time (DONE closed now and stays; many-0 drops out)
    assert!(job_of(&v, DONE).is_some());
    assert!(job_of(&v, "20261101-many-0").is_none());
}

#[test]
fn show_job_json() {
    let s = fixture();
    let db = s.db();
    for i in 0..60 {
        db.execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'lead', 'note', '{\"note\":\"x\"}')",
            rusqlite::params![i, JOB],
        )
        .unwrap();
    }
    drop(db);
    let v = read_only(&s, &["show", JOB, "--json"]);
    assert_eq!(
        keys(&v),
        set(&[
            "schema",
            "json",
            "generated_at",
            "job",
            "tasks",
            "terms",
            "declare",
            "ops",
            "messages",
            // the job's ledger asks
            "asks",
            "events",
            "events_limit",
            "dirs",
            "project_records",
        ])
    );
    assert_eq!(v["json"], 4);
    assert_eq!(
        keys(&v["job"]),
        set(&[
            "name",
            "short",
            "theme",
            "project",
            "kind",
            "repo",
            "branch",
            "base",
            "model",
            "state",
            "state_label",
            "note",
            "epoch",
            "wait_ok",
            "mcp",
            "web",
            "artifact",
            "surface",
            "result",
            "outcome",
            "pr_url",
            "pr_head",
            "created_at",
            "closed_at",
        ])
    );
    assert_eq!(v["job"]["name"], JOB);
    for t in v["tasks"].as_array().unwrap() {
        assert_eq!(keys(t), set(&[TASK_KEYS, &["goal"]].concat()));
    }
    for t in v["terms"].as_array().unwrap() {
        assert_eq!(keys(t), set(TERM_KEYS));
    }
    assert_eq!(
        v["declare"],
        serde_json::json!({"repo": "/r", "paths": ["src"], "shared": [], "base_branch": "main", "exclusive": false})
    );
    let messages = v["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 5);
    for m in messages {
        assert_eq!(keys(m), set(MESSAGE_COMMON_KEYS), "{m}");
    }
    // events: the latest 50, the same as the text show
    assert_eq!(v["events_limit"], 50);
    let evs = v["events"].as_array().unwrap();
    assert_eq!(evs.len(), 50);
    for e in evs {
        assert_eq!(keys(e), set(&["seq", "at", "job", "actor", "ev", "data"]));
    }
    assert!(
        evs[0]["seq"].as_i64() < evs[49]["seq"].as_i64(),
        "seq order"
    );
    assert_eq!(evs[49]["data"], serde_json::json!({"note": "x"}));
    let dirs = &v["dirs"];
    assert_eq!(keys(dirs), set(&["job", "briefs", "reports", "wt"]));
    let job_dir = s.root().join(names::JOBS_DIR).join(JOB);
    assert_eq!(dirs["job"], job_dir.display().to_string());
    assert!(v["project_records"].is_null(), "nothing for project none");

    // --all shows every event
    let v = read_only(&s, &["show", JOB, "--json", "--all"]);
    assert!(v["events_limit"].is_null());
    assert!(v["events"].as_array().unwrap().len() > 60);

    // the project records (whether they exist, and absolute paths)
    let p = s.root().join(names::PROJECTS_DIR).join("banto-cli");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join(names::PROJECT_PITFALLS), "- x\n").unwrap();
    let v = read_only(&s, &["show", DONE, "--json"]);
    let pr = &v["project_records"];
    assert_eq!(keys(pr), set(&["project", "pitfalls", "memory"]));
    assert_eq!(pr["project"], "banto-cli");
    assert_eq!(
        pr["pitfalls"],
        serde_json::json!({"path": p.join(names::PROJECT_PITFALLS).display().to_string(), "exists": true})
    );
    assert_eq!(pr["memory"]["exists"], false);
    assert_eq!(v["job"]["state"], "done");
}

#[test]
fn show_message_json() {
    let s = fixture();
    let id: i64 = s
        .db()
        .query_row(
            "SELECT id FROM messages WHERE kind='question' AND superseded=0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let v = read_only(&s, &["show", &id.to_string(), "--json"]);
    assert_eq!(
        keys(&v),
        set(&["schema", "json", "generated_at", "message"])
    );
    let m = &v["message"];
    let mut mk = set(MESSAGE_COMMON_KEYS);
    mk.extend(set(MESSAGE_EXTRA));
    assert_eq!(keys(m), mk);
    assert_eq!(
        m["body"],
        "I want to ask\n\n## Decision 1: Title1\nmore body"
    );
    assert_eq!(
        m["decisions"][0]["options"],
        serde_json::json!(["Plan A", "Plan B"])
    );
    assert!(m["approve"].is_null());
    assert!(m["read_at"].is_null(), "writes no read mark");
    let ans: i64 = s
        .db()
        .query_row("SELECT id FROM messages WHERE kind='answer'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let v = read_only(&s, &["show", &ans.to_string(), "--json"]);
    assert_eq!(
        v["message"]["approve"],
        serde_json::json!(["merge", "install"])
    );
    // a message without decisions has [] in all three places (not null)
    assert_eq!(v["message"]["decisions"], serde_json::json!([]));
    // --page is for the text output only
    run(
        ui(&s).args(["show", &id.to_string(), "--json", "--page", "2"]),
        None,
    )
    .fails(2);
}

/// The marks of a message (code, wake, declare, decided) read for the whole job are the same as read per message: code
/// is the code of a message-code event or the kind of a routine-kind event, and the one with the smallest seq when a
/// message has several.
#[test]
fn show_job_json_message_marks() {
    let s = fixture();
    let db = s.db();
    let post = |kind: &str| -> i64 {
        db.execute(
            "INSERT INTO messages(job, kind, sender, recipient, body, created_at) VALUES (?1, ?2, 'lead', 'banto', 'mark', 0)",
            rusqlite::params![JOB, kind],
        )
        .unwrap();
        db.last_insert_rowid()
    };
    let (coded, routine, plain, twice, marked) = (
        post("question"),
        post("question"),
        post("info"),
        post("question"),
        post("info"),
    );
    for (ev, data) in [
        (
            names::MESSAGE_CODE_EVENT,
            format!(r#"{{"message":{coded},"code":"c1"}}"#),
        ),
        (
            names::ROUTINE_KIND_EVENT,
            format!(r#"{{"message":{routine},"kind":"k1"}}"#),
        ),
        (
            names::MESSAGE_CODE_EVENT,
            format!(r#"{{"message":{twice},"code":"first"}}"#),
        ),
        (
            names::ROUTINE_KIND_EVENT,
            format!(r#"{{"message":{twice},"kind":"second"}}"#),
        ),
        (
            names::MESSAGE_CODE_EVENT,
            format!(r#"{{"message":{twice},"code":"third"}}"#),
        ),
        (names::WAKE_INFO_EVENT, format!(r#"{{"message":{marked}}}"#)),
        (
            names::DECLARE_INFO_EVENT,
            format!(r#"{{"message":{marked}}}"#),
        ),
        (
            names::DECIDED_INFO_EVENT,
            format!(r#"{{"message":{marked}}}"#),
        ),
    ] {
        db.execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (0, ?1, 'lead', ?2, ?3)",
            rusqlite::params![JOB, ev, data],
        )
        .unwrap();
    }
    drop(db);
    let v = read_only(&s, &["show", JOB, "--json"]);
    let of = |id: i64| {
        let m = v["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .unwrap_or_else(|| panic!("no message {id}"));
        (
            m["code"].clone(),
            m["wake"].clone(),
            m["declare"].clone(),
            m["decided"].clone(),
        )
    };
    let no = serde_json::json!(false);
    let yes = serde_json::json!(true);
    let null = Value::Null;
    assert_eq!(
        of(coded),
        (serde_json::json!("c1"), no.clone(), no.clone(), no.clone())
    );
    assert_eq!(
        of(routine),
        (serde_json::json!("k1"), no.clone(), no.clone(), no.clone())
    );
    assert_eq!(
        of(plain),
        (null.clone(), no.clone(), no.clone(), no.clone())
    );
    assert_eq!(
        of(twice),
        (
            serde_json::json!("first"),
            no.clone(),
            no.clone(),
            no.clone()
        )
    );
    assert_eq!(of(marked), (null, yes.clone(), yes.clone(), yes));
}

/// show --json of a missing message stays exit 2 and prints one failure JSON line on stdout (reason no-message); stderr keeps its two lines
#[test]
fn show_missing_message_json_says_no_message() {
    let s = fixture();
    let o = run(ui(&s).args(["show", "99999", "--json"]), None);
    o.fails(2);
    let v = json_of(&o);
    assert_eq!(v["ok"], false, "{v}");
    assert_eq!(v["exit"], 2, "{v}");
    assert_eq!(v["reason"], "no-message", "{v}");
    assert_eq!(
        keys(&v),
        set(&["schema", "json", "generated_at", "ok", "exit", "reason"])
    );
}

#[test]
fn queue_list_json() {
    let s = fixture();
    let v = read_only(&s, &["queue", "list", "--json"]);
    assert_eq!(
        keys(&v),
        set(&["schema", "json", "generated_at", "all", "queue"])
    );
    let q = v["queue"].as_array().unwrap();
    assert_eq!(q.len(), 1, "cancelled ones only with --all");
    let k = set(&[
        "id",
        "label",
        "at",
        "args",
        "body",
        "reason",
        "started",
        "cancelled",
        "held",
        "hold_reason",
        "hold_effective",
        "done_since_queued",
    ]);
    assert_eq!(keys(&q[0]), k);
    assert_eq!(
        q[0]["args"],
        serde_json::json!(["--project", "p", "x", "title"])
    );
    let v = read_only(&s, &["queue", "list", "--all", "--json"]);
    let q = v["queue"].as_array().unwrap();
    assert_eq!(q.len(), 2);
    assert_eq!(keys(&q[1]), k);
    assert_eq!(q[1]["cancelled"], "not needed");
}

/// `backlog list --json`: `id` is a number and the shown ID is `label` (the same shape as ask and queue)
#[test]
fn backlog_list_json_id_is_number() {
    let s = fixture();
    run(s.banto().args(["backlog", "add", "title"]), None).ok();
    let o = run(s.banto().args(["backlog", "list", "--json"]), None);
    o.ok();
    let v = json_of(&o);
    let b = &v["backlog"][0];
    assert_eq!(b["id"], 1, "{v}");
    assert_eq!(b["label"], "B1", "{v}");
}

/// A terminal that hc says ended or does not have shows as gone in the JSON of show and status even while the ledger
/// says working (the ledger is not written; the word is the same as terms.status). With --no-hc, the ledger as it is
#[test]
fn json_says_gone_for_finished_terms_without_writing() {
    let s = fixture();
    for (n, role) in [
        ("demox-g1", "worker:g1"),
        ("demox-g2", "reviewer:g2"),
        ("demox-g3", "worker:g3"),
    ] {
        s.db()
            .execute(
                "INSERT INTO terms(name, job, role, status) VALUES (?1, ?2, ?3, 'working')",
                rusqlite::params![n, JOB, role],
            )
            .unwrap();
    }
    s.set_status("demox-g1", "finished");
    s.set_status("demox-g3", "working");
    // demox-g2 is not in hc (get says not_found)
    let st = |terms: &Value, n: &str| {
        terms
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == n)
            .unwrap()["status"]
            .clone()
    };
    let v = read_only(&s, &["show", JOB, "--json"]);
    // hc is called once, ls --all (no get per terminal)
    assert_eq!(s.hc_calls(), vec!["ls --all --json".to_string()]);
    assert_eq!(st(&v["terms"], "demox-g1"), "gone");
    assert_eq!(st(&v["terms"], "demox-g2"), "gone");
    assert_eq!(st(&v["terms"], "demox-g3"), "working");
    let v = read_only(&s, &["status", "--json"]);
    assert_eq!(v["hc_skipped"], false);
    let calls = s.hc_calls();
    assert_eq!(
        calls.iter().filter(|c| *c == "ls --all --json").count(),
        1,
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|c| c.starts_with("get demox-g")),
        "{calls:?}"
    );
    let terms = &job_of(&v, JOB).unwrap()["terms"];
    assert_eq!(st(terms, "demox-g1"), "gone");
    assert_eq!(st(terms, "demox-g2"), "gone");
    assert_eq!(st(terms, "demox-g3"), "working");
    for args in [
        &["show", JOB, "--json", "--no-hc"][..],
        &["status", "--json", "--no-hc"][..],
    ] {
        let v = read_only(&s, args);
        let terms = if args[0] == "show" {
            v["terms"].clone()
        } else {
            job_of(&v, JOB).unwrap()["terms"].clone()
        };
        assert_eq!(st(&terms, "demox-g1"), "working", "{args:?}");
    }
}

/// The control: the read-only check does see writes (the banto's inbox writes the read mark read_at)
#[test]
fn read_only_check_detects_writes() {
    let s = fixture();
    let w = Writes::watch(&s);
    run(s.banto().args(["inbox"]), None).ok();
    let unread: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM messages WHERE recipient='banto' AND read_at IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(unread, 0, "inbox wrote the read mark");
    assert!(w.changed().is_some(), "the write is seen");
}

/// The screen's role (`BANTO_ROLE=ui`) also only reads with all four, and status shows every job (ui is bound to no job)
#[test]
fn ui_role_reads_everything() {
    let s = fixture();
    let w = Writes::watch(&s);
    let ui_cmd = |args: &[&str]| {
        let mut c = ui(&s);
        c.env(names::env_var("ROLE"), banto_cli::context::UI);
        let o = run(c.args(args), None);
        o.ok();
        json_of(&o)
    };
    let v = ui_cmd(&["status", "--json", "--all", "--no-hc"]);
    assert!(job_of(&v, JOB).is_some() && job_of(&v, DONE).is_some());
    assert_eq!(ui_cmd(&["show", JOB, "--json"])["job"]["name"], JOB);
    assert_eq!(ui_cmd(&["show", "1", "--json"])["message"]["id"], 1);
    assert_eq!(ui_cmd(&["queue", "list", "--json"])["json"], 4);
    assert_eq!(w.changed(), None, "wrote the ledger");
    assert!(hc_reads_only(&s.hc_calls()), "{:?}", s.hc_calls());
}

/// The keys of one decision in JSON (message.decisions[] of `show <message ID> --json`)
const DECISION_KEYS: &[&str] = &[
    "n",
    "title",
    "decide",
    "options",
    "recommend",
    "reason",
    "if_not",
    "approve",
    "recommend_index",
    "undo",
    "unverified",
];

fn decision_body(options: &str, recommend: &str, extra: &str, history: &str) -> String {
    format!(
        "preface\n\n## Decision 1: Title1\n- Decide: what\n- Options: {options}\n- Recommend: {recommend}\n- Why: fast\n- If not chosen: it stops\n{extra}\n## Work\n- changed a thing\n\n## Checks\n- ran the tests\n\n## History\n{history}\n"
    )
}

/// show <message ID> --json gives the list sections of a final body as arrays (an indented line joins its item)
#[test]
fn show_message_gives_final_sections() {
    let s = Sandbox::seeded();
    let body = "preface\n\n## Decision 1: Merge\n- Decide: whether to merge\n- Options: merge / wait\n- Recommend: merge\n- Why: done\n- If not chosen: wait\n\n## Work\n- The list page loads faster\n  because it pages\n- A slow query is gone\n\n## Checks\n- Ran the tests; did not check the phone screen\n\n## Next candidates\n- Cache the list\n  - Why: still slow at night\n  - Job: add a cache\n\n## History\n- First try failed\n- Second try passed\n";
    let id = run(s.lead().args(["post", "final"]), Some(body)).message_id();
    let shown = read_only(&s, &["show", &id.to_string(), "--json"]);
    assert_eq!(
        shown["message"]["sections"],
        serde_json::json!({
            "work": ["The list page loads faster because it pages", "A slow query is gone"],
            "checks": ["Ran the tests; did not check the phone screen"],
            "next_candidates": [{"title": "Cache the list", "why": "still slow at night", "job": "add a cache"}],
            "history": ["First try failed", "Second try passed"],
        })
    );
}

/// tasks[] of show <job> --json has goal: the GOAL of the task's brief, null without a readable brief
#[test]
fn show_job_tasks_have_brief_goal() {
    let s = fixture();
    s.write_brief(
        "b",
        "GOAL: Make the list page\n  load faster\nSCOPE: src/\nACCEPTANCE:\n- fast\nVERIFY: true\nREVIEW: no\n",
    );
    let v = read_only(&s, &["show", JOB, "--json"]);
    let goal = |name: &str| {
        v["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["task"] == name)
            .unwrap()["goal"]
            .clone()
    };
    assert_eq!(goal("b"), "Make the list page load faster");
    assert_eq!(goal("c"), Value::Null);
}

/// The optional "- Undo:" and "- Unverified:" of a final's decision reach show <message ID> --json
#[test]
fn show_message_gives_decision_undo_and_unverified() {
    let s = Sandbox::seeded();
    let body = decision_body(
        "merge / wait",
        "merge",
        "- Undo: revert the PR\n- Unverified: the phone screen\n",
        "",
    );
    let id = run(s.lead().args(["post", "final"]), Some(&body)).message_id();
    let shown = read_only(&s, &["show", &id.to_string(), "--json"]);
    let d = &shown["message"]["decisions"][0];
    assert_eq!(d["undo"], "revert the PR", "{d}");
    assert_eq!(d["unverified"], "the phone screen", "{d}");
}

/// approve and recommend_index of the decisions come out in the same shape in the ledger, show <message ID> --json and
/// open_messages of status --json --all (the parsing details are in the unit tests of src/decisions.rs)
#[test]
fn decision_approve_reaches_ledger_show_and_open_message() {
    let s = Sandbox::seeded();
    // (kind, body, approve (None: null), recommend_index (None: not checked))
    type Case<'a> = (&'a str, String, Option<Vec<&'a str>>, Option<Value>);
    let mut cases: Vec<Case> = vec![
        // --approve in an option
        (
            "final",
            decision_body("A) merge it (--approve merge) / B) wait", "A", "", ""),
            Some(vec!["merge"]),
            Some(1.into()),
        ),
        // comma-separated; in the order of APPROVALS, not the order found
        (
            "final",
            decision_body(
                "A) put it in `--approve install,merge` / B) merge only --approve merge",
                "B) merge only",
                "",
                "",
            ),
            Some(vec!["merge", "install"]),
            Some(2.into()),
        ),
        // a question without it is null (not written); a recommendation that cannot be bound is null
        (
            "question",
            decision_body("fast / cheap", "either is fine", "", ""),
            None,
            Some(Value::Null),
        ),
        // a final with --approve only in the history, recommendation or reason is null; the recommendation binds by its head label "A"
        (
            "final",
            decision_body(
                "A) fast / B) cheap",
                "A (--approve merge later)",
                "",
                "got --approve merge in the previous final",
            ),
            None,
            Some(1.into()),
        ),
        // the explicit line comes first (--approve merge in an option is not picked up); the recommendation is the option's text
        (
            "question",
            decision_body(
                "put it in --approve merge / leave it out",
                "put it in --approve merge",
                "- Approval: install\n",
                "",
            ),
            Some(vec!["install"]),
            Some(1.into()),
        ),
        // ideographic comma and space separators
        (
            "question",
            decision_body("A / B", "A", "- Approval: install、 merge\n", ""),
            Some(vec!["merge", "install"]),
            None,
        ),
    ];
    // "none" (also with a note after it) is no approval; --approve merge in an option is not picked up either
    for line in [
        "- Approval: none\n",
        "- Approval: none (the banto runs bnt-rollback; bnt has no approval type for it)\n",
        "- Approval: none.\n",
        "- Approval: `none`\n",
        "- Approval: none (install is asked in the next final)\n",
        "- Approval: none — answer in text\n",
    ] {
        for kind in ["question", "final"] {
            cases.push((
                kind,
                decision_body(
                    "A --approve merge / B",
                    "A",
                    line,
                    &format!("history {kind}"),
                ),
                Some(vec![]),
                None,
            ));
        }
    }
    // one final per job (posting it makes the job wait for the final), so each final gets its own job
    let mut ids = Vec::new();
    for (i, (kind, body, ..)) in cases.iter().enumerate() {
        let mut c = if *kind == "final" {
            let (job, bind, sid) = (
                format!("20261115-final-{i}"),
                format!("bind-final-{i}"),
                format!("sid-final-{i}"),
            );
            s.seed_job(&job, "active");
            s.bind(&job, "lead", None, &bind, Some(&sid));
            s.lead_with(&job, &bind, &sid)
        } else {
            s.lead()
        };
        let o = run(c.args(["post", kind]), Some(body));
        o.ok();
        ids.push(o.message_id());
    }
    let st = read_only(&s, &["status", "--json", "--all", "--no-hc"]);
    for ((kind, body, approve, index), id) in cases.iter().zip(&ids) {
        let what = format!("{kind}: {body}");
        let raw: String = s
            .db()
            .query_row("SELECT decisions FROM messages WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        let db: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            db[0]["approve"],
            serde_json::json!(approve),
            "ledger: {what}"
        );
        let shown = read_only(&s, &["show", &id.to_string(), "--json"]);
        let pts = &shown["message"]["decisions"];
        let om = st["open_messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == *id)
            .unwrap_or_else(|| panic!("{id} not in open_messages: {st}"));
        for p in pts
            .as_array()
            .unwrap()
            .iter()
            .chain(om["decisions"].as_array().unwrap())
        {
            assert_eq!(keys(p), set(DECISION_KEYS), "{p}");
        }
        assert_eq!(
            &om["decisions"], pts,
            "the decisions of open_messages are the same as show <message ID> --json: {what}"
        );
        assert_eq!(pts[0]["approve"], serde_json::json!(approve), "{what}");
        if let Some(i) = index {
            assert_eq!(&pts[0]["recommend_index"], i, "{what}");
        }
    }
}

#[test]
fn decision_approve_unknown_is_exit_2() {
    let s = Sandbox::seeded();
    let count = || -> i64 {
        s.db()
            .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
            .unwrap()
    };
    let n0 = count();
    for body in [
        decision_body("A) ship it --approve deploy / B) wait", "A", "", ""),
        decision_body("A / B", "A", "- Approval: merge, deploy\n", ""),
        decision_body("A / B", "A", "- Approval:\n", ""),
        decision_body("A / B", "A", "- Approval: nonemerge\n", ""),
        decision_body("A / B", "A", "- Approval: none, merge\n", ""),
        decision_body("A / B", "A", "- Approval: merge none\n", ""),
    ] {
        let o = run(s.lead().args(["post", "question"]), Some(&body));
        o.fails(2);
        assert!(
            o.stderr.contains("Approval"),
            "the fix is shown: {}",
            o.stderr
        );
    }
    assert_eq!(count(), n0, "nothing posted");
}

/// `status --json --with-body`: open_messages[] gets body (the full text). Reads only, with or without --all
#[test]
fn status_json_with_body() {
    let s = fixture();
    for args in [
        &["status", "--json", "--with-body", "--no-hc"][..],
        &["status", "--json", "--all", "--with-body", "--no-hc"][..],
    ] {
        let v = read_only(&s, args);
        assert_eq!(keys(&v), set(STATUS_TOP), "{args:?}");
        let om = v["open_messages"].as_array().unwrap();
        assert_eq!(om.len(), 2);
        let mut k = open_message_keys();
        k.insert("body".into());
        for m in om {
            assert_eq!(keys(m), k, "{m}");
        }
        assert_eq!(
            om[0]["body"],
            "I want to ask\n\n## Decision 1: Title1\nmore body"
        );
        assert_eq!(om[1]["body"], "notice");
        assert_eq!(
            om[0]["decisions"][0]["options"],
            serde_json::json!(["Plan A", "Plan B"])
        );
    }
    // the control: without it there is no body key (with or without --all)
    for args in [
        &["status", "--json", "--no-hc"][..],
        &["status", "--json", "--all", "--no-hc"][..],
    ] {
        let v = read_only(&s, args);
        for m in v["open_messages"].as_array().unwrap() {
            assert_eq!(keys(m), open_message_keys(), "{args:?} {m}");
        }
    }
    // without --json: exit 2 (with a fix)
    let o = run(ui(&s).args(["status", "--with-body"]), None);
    o.fails(2);
    assert!(o.stderr.contains("--with-body"), "{}", o.stderr);
    assert!(o.stderr.contains(names::FIX_MARK), "{}", o.stderr);
}

/// open_messages[].job_state is the state of the job (jobs.state). When a done job is not in jobs[] (no --all, or past
/// the limit), its messages still show, and the screen tells the finished job's ones by job_state (not filtered by job state)
#[test]
fn open_message_job_state() {
    let s = fixture();
    let limit = banto_cli::jsonout::DONE_LIMIT;
    // OLD has the oldest closing time and falls past the limit; held is held
    let old = "20261001-oldest";
    let held = "20261002-held";
    {
        let db = s.db();
        db.execute(
            "INSERT INTO jobs(name, short, theme, project, kind, model, state, created_at, closed_at)
             VALUES (?1, 'oldest', 'x', 'none', 'scratch', 'opus', 'done', 1, 1)",
            [old],
        )
        .unwrap();
        db.execute(
            "INSERT INTO jobs(name, short, theme, project, kind, model, state, created_at)
             VALUES (?1, 'held', 'x', 'none', 'scratch', 'opus', 'held', 1)",
            [held],
        )
        .unwrap();
        for (job, body) in [(old, "old final"), (held, "held question")] {
            db.execute(
                "INSERT INTO messages(job, kind, sender, recipient, body, created_at)
                 VALUES (?1, 'final', 'lead', 'banto', ?2, 5)",
                rusqlite::params![job, body],
            )
            .unwrap();
        }
    }
    add_done(&s, "20261101-many", limit, 1000);
    let state_of = |v: &Value, job: &str| -> Value {
        v["open_messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["job"] == job)
            .unwrap_or_else(|| panic!("{job} not in open_messages: {}", v["open_messages"]))["job_state"]
            .clone()
    };
    for args in [
        &["status", "--json", "--no-hc"][..],
        &["status", "--json", "--all", "--no-hc"][..],
        &["status", "--json", "--all", "--no-hc", "--with-body"][..],
    ] {
        let v = read_only(&s, args);
        assert!(
            job_of(&v, old).is_none(),
            "{args:?}: {old} is not in jobs[]"
        );
        assert_eq!(state_of(&v, old), "done", "{args:?}");
        assert_eq!(state_of(&v, held), "held", "{args:?}");
        assert_eq!(state_of(&v, JOB), "active", "{args:?}");
        for m in v["open_messages"].as_array().unwrap() {
            assert!(m["job_state"].is_string(), "{args:?}: {m}");
        }
    }
}

/// Adds done jobs with closed_at = base + i (i = 0..n)
fn add_done(s: &Sandbox, prefix: &str, n: i64, base: i64) {
    let db = s.db();
    for i in 0..n {
        db.execute(
            "INSERT INTO jobs(name, short, theme, project, kind, model, state, created_at, closed_at)
             VALUES (?1, ?2, 'x', 'none', 'scratch', 'opus', 'done', 1, ?3)",
            rusqlite::params![format!("{prefix}-{i}"), format!("{prefix}{i}"), base + i],
        )
        .unwrap();
    }
}

fn done_names(v: &Value) -> BTreeSet<String> {
    v["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["state"] == "done")
        .map(|r| r["name"].as_str().unwrap().to_string())
        .collect()
}

/// --done-since: from the boundary on (closed_at >= ms) everything even past the limit; before it, newest first up to
/// the limit in all (ms-1 follows the limit). Without --json --all, or a value that is not a number: exit 2
#[test]
fn status_json_done_since() {
    let s = fixture();
    for args in [
        &["status", "--json", "--done-since", "1"][..],
        &["status", "--done-since", "1"][..],
        &["status", "--all", "--done-since", "1"][..],
        &["status", "--json", "--all", "--done-since", "abc"][..],
        &["status", "--json", "--all", "--done-since", ""][..],
        &["status", "--json", "--all", "--done-since"][..],
    ] {
        let o = run(ui(&s).args(args), None);
        o.fails(2);
        assert!(o.stderr.contains(names::FIX_MARK), "{args:?}: {}", o.stderr);
    }
    let limit = banto_cli::jsonout::DONE_LIMIT;
    let since: i64 = 1_000_000;
    let done_since = |ms: i64| {
        read_only(
            &s,
            &[
                "status",
                "--json",
                "--all",
                "--no-hc",
                "--done-since",
                &ms.to_string(),
            ],
        )
    };
    // before the boundary: closed_at = since-60 .. since-1 (60). One exactly at the boundary. DONE (fixture, closed now) is after it too
    add_done(&s, "20261101-old", 60, since - 60);
    add_done(&s, "20261102-eq", 1, since);
    let v = done_since(since);
    assert_eq!(keys(&v), set(STATUS_TOP));
    assert_eq!(v["done_since"], since);
    assert_eq!(v["done_limit"], limit);
    let names = done_names(&v);
    assert!(names.contains("20261102-eq-0"), "closed_at == ms is shown");
    assert!(names.contains(DONE));
    // when fewer than the limit are after the boundary, fill up to the limit: 2 after + limit-2 before, newest first
    assert_eq!(i64::try_from(names.len()).unwrap(), limit, "{names:?}");
    assert!(
        names.contains("20261101-old-59"),
        "ms-1 is new enough to be in"
    );
    let cut = 60 - (limit - 2);
    assert!(
        !names.contains(&format!("20261101-old-{}", cut - 1)),
        "the oldest drop out"
    );
    assert!(names.contains(&format!("20261101-old-{cut}")));
    assert_eq!(v["done_omitted"], 60 + 2 - limit);

    // the control: without --done-since the limit cuts (eq and DONE are new and in; the count is the limit) and done_since is null
    let v = read_only(&s, &["status", "--json", "--all", "--no-hc"]);
    assert!(v["done_since"].is_null());
    assert_eq!(i64::try_from(done_names(&v).len()).unwrap(), limit);

    // moving the boundary by one (since+1) puts eq (closed_at == since) on the side that follows the limit
    add_done(&s, "20261103-new", limit, since + 10);
    let v = done_since(since + 1);
    let names = done_names(&v);
    assert!(
        !names.contains("20261102-eq-0"),
        "closed_at < ms follows the limit"
    );
    assert_eq!(
        i64::try_from(names.len()).unwrap(),
        limit + 1,
        "everything from the boundary on (new {limit} and DONE)"
    );
    // when the ones from the boundary on use up the limit, none from before show (new-0 with closed_at == ms does)
    let v = done_since(since + 10);
    let names = done_names(&v);
    for i in 0..limit {
        assert!(names.contains(&format!("20261103-new-{i}")), "new-{i}");
    }
    assert!(names.contains(DONE));
    assert_eq!(i64::try_from(names.len()).unwrap(), limit + 1, "{names:?}");
    assert_eq!(v["done_omitted"], 60 + 1);
}

/// Records a worker's report in the ledger (the report message and tasks.report_sha)
fn add_worker_report(s: &Sandbox, task: &str, status: &str, at: i64) {
    let db = s.db();
    db.execute(
        "INSERT INTO messages(job, kind, sender, recipient, body, created_at)
         VALUES (?1, 'report', ?2, 'lead', ?3, ?4)",
        rusqlite::params![
            JOB,
            format!("worker:{task}"),
            format!("Report: /x/{task}.md (sha 0123456789ab)\n\nSTATUS: {status}\n"),
            at
        ],
    )
    .unwrap();
    db.execute(
        "UPDATE tasks SET report_sha=?3 WHERE job=?1 AND task=?2",
        rusqlite::params![JOB, task, format!("sha-{task}")],
    )
    .unwrap();
}

/// For each of the 7 task states: state (the English word), state_label, and whether there is a report (report)
#[test]
fn task_states_and_report() {
    let s = Sandbox::seeded();
    let now = banto_cli::timefmt::now_ms();
    {
        let db = s.db();
        for (task, worker, merged, removed) in [
            ("t1-todo", None, None, None),
            ("t2-working", Some("x-t2"), None, None),
            ("t3-asking", Some("x-t3"), None, None),
            ("t4-reported", Some("x-t4"), None, None),
            ("t5-verified", Some("x-t5"), None, None),
            ("t6-merged", Some("x-t6"), Some(now), None),
            ("t7-removed", Some("x-t7"), None, Some(now)),
        ] {
            db.execute(
                "INSERT INTO tasks(job, task, wave, verify, review, worker, merged_at, removed_at)
                 VALUES (?1, ?2, 1, 'true', 0, ?3, ?4, ?5)",
                rusqlite::params![JOB, task, worker, merged, removed],
            )
            .unwrap();
        }
    }
    add_worker_report(&s, "t3-asking", "BLOCKED", now - 5000);
    add_worker_report(&s, "t4-reported", "DONE", now - 4000);
    add_worker_report(&s, "t5-verified", "DONE", now - 3000);
    {
        // verify passed after the report
        let db = s.db();
        db.execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'lead', 'note', json_object('op','verify-start','task','t5-verified','cmd','true','cwd','/'))",
            rusqlite::params![now - 2000, JOB],
        )
        .unwrap();
        let run: i64 = db.last_insert_rowid();
        db.execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'lead', 'note', json_object('op','verify-done','task','t5-verified','run',?3,'rc',0,'head',NULL,'dirty',0))",
            rusqlite::params![now - 1000, JOB, run],
        )
        .unwrap();
    }
    let report_path = |t: &str| banto_cli::workers::worker_report_path(&s.root(), JOB, t);
    for args in [
        &["status", "--json", "--all", "--no-hc"][..],
        &["show", JOB, "--json"][..],
    ] {
        let v = read_only(&s, args);
        assert_eq!(v["json"], 4, "{args:?}");
        let tasks = if args[0] == "status" {
            job_of(&v, JOB).unwrap()["tasks"].clone()
        } else {
            v["tasks"].clone()
        };
        let got: Vec<(String, String, String)> = tasks
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                let want_keys = if args[0] == "status" {
                    set(TASK_KEYS)
                } else {
                    set(&[TASK_KEYS, &["goal"]].concat())
                };
                assert_eq!(keys(t), want_keys, "{t}");
                (
                    t["task"].as_str().unwrap().to_string(),
                    t["state"].as_str().unwrap().to_string(),
                    t["state_label"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        let want: Vec<(String, String, String)> = [
            ("t1-todo", "todo", "not started"),
            ("t2-working", "working", "working"),
            ("t3-asking", "asking", "asking"),
            ("t4-reported", "reported", "reported"),
            ("t5-verified", "verified", "verified"),
            ("t6-merged", "merged", "merged"),
            ("t7-removed", "removed", "cleaned up"),
        ]
        .iter()
        .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
        .collect();
        assert_eq!(got, want, "{args:?}");

        let by = |name: &str| {
            tasks
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["task"] == name)
                .unwrap()
                .clone()
        };
        // a task before its report: null
        for t in ["t1-todo", "t2-working", "t6-merged", "t7-removed"] {
            assert!(by(t)["report"].is_null(), "{t}: {}", by(t));
        }
        // a task after its report: {path, sha, at}
        for (t, at) in [
            ("t3-asking", now - 5000),
            ("t4-reported", now - 4000),
            ("t5-verified", now - 3000),
        ] {
            let r = by(t)["report"].clone();
            assert_eq!(keys(&r), set(&["path", "sha", "at"]), "{t}: {r}");
            assert_eq!(r["path"], report_path(t).display().to_string(), "{t}");
            assert_eq!(r["sha"], format!("sha-{t}"), "{t}");
            assert_eq!(r["at"], at, "{t}");
        }
    }
}

/// The body keys of `help ask-rules --json` (fixed together with the head schema, json, generated_at)
const ASK_RULES_KEYS: &[&str] = &[
    "schema",
    "json",
    "generated_at",
    "ask",
    "not_ask",
    "config",
    "config_line",
    "config_state",
];

fn ask_rules_json(s: &Sandbox, role: Option<&str>) -> Value {
    let mut c = s.cmd();
    if let Some(r) = role {
        c.env(names::env_var("ROLE"), r);
    }
    let o = run(c.args(["help", names::HELP_ASK_RULES, "--json"]), None);
    o.ok();
    assert_eq!(
        o.stdout.trim().lines().count(),
        1,
        "JSON is one line:\n{}",
        o.stdout
    );
    json_of(&o)
}

fn ids(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap_or_else(|| panic!("not an array: {v}"))
        .iter()
        .map(|x| {
            assert_eq!(keys(x), set(&["id", "label", "desc"]), "{x}");
            x["id"].as_str().unwrap().to_string()
        })
        .collect()
}

/// (1) default config (no file): all nine asked, not_ask empty, config at the default place. No ledger is made
#[test]
fn ask_rules_json_defaults() {
    let s = Sandbox::new();
    let v = ask_rules_json(&s, None);
    assert_eq!(keys(&v), set(ASK_RULES_KEYS));
    assert_eq!(v["json"], 4);
    assert_eq!(v["schema"], banto_cli::ledger::schema_version());
    assert!(v["generated_at"].is_i64());
    let all: Vec<String> = banto_cli::config::ASK_ITEMS
        .iter()
        .map(|a| a.id.to_string())
        .collect();
    assert_eq!(ids(&v["ask"]), all);
    assert!(ids(&v["not_ask"]).is_empty());
    let a0 = &banto_cli::config::ASK_ITEMS[0];
    assert_eq!(v["ask"][0]["label"], a0.what);
    assert_eq!(v["ask"][0]["desc"], a0.when_removed);
    assert_eq!(v["config"], s.config_path().display().to_string().as_str());
    assert_eq!(v["config_state"], "missing");
    assert!(!s.root().exists(), "made the ledger root");
}

/// (2)(3) an ID removed in config.toml is in not_ask and not in ask. config is the path of the file read
#[test]
fn ask_rules_json_removed_ids_and_config_path() {
    let s = Sandbox::new();
    let p = s.write_config("schema = 1\n[ask]\nremove = [\"pr-create\", \"other-decisions\"]\n");
    let v = ask_rules_json(&s, None);
    let ask = ids(&v["ask"]);
    assert_eq!(ids(&v["not_ask"]), ["pr-create", "other-decisions"]);
    assert!(
        !ask.iter()
            .any(|i| i == "pr-create" || i == "other-decisions")
    );
    assert_eq!(ask.len(), banto_cli::config::ASK_ITEMS.len() - 2);
    assert_eq!(v["config"], p.display().to_string().as_str());
    assert_eq!(v["config_state"], "file");
    // the same line as "Config …" in the text
    let t = run(s.cmd().args(["help", names::HELP_ASK_RULES]), None);
    t.ok();
    assert!(
        t.stdout
            .contains(&format!("Config: {}.", v["config_line"].as_str().unwrap())),
        "{}",
        t.stdout
    );
    // BANTO_CONFIG=none: config is null
    let o = run(
        s.cmd().env(names::env_var("CONFIG"), "none").args([
            "help",
            names::HELP_ASK_RULES,
            "--json",
        ]),
        None,
    );
    o.ok();
    assert!(json_of(&o)["config"].is_null());
}

/// (4) works for the screen's role (BANTO_ROLE=ui), the banto and a worker, and writes no ledger. For a worker, desc is the ASSUMED text
#[test]
fn ask_rules_json_any_role_read_only() {
    let s = fixture();
    s.write_config("schema = 1\n[ask]\nremove = [\"pr-create\"]\n");
    let w = Writes::watch(&s);
    let v = ask_rules_json(&s, Some(banto_cli::context::UI));
    assert_eq!(ids(&v["not_ask"]), ["pr-create"]);
    ask_rules_json(&s, Some("banto"));
    let d = ask_rules_json(&s, Some("worker"));
    assert_eq!(
        d["not_ask"][0]["desc"],
        banto_cli::config::WHEN_REMOVED_WORKER
    );
    assert_eq!(w.changed(), None, "wrote the ledger");
}

/// The shape of a ledger ask (open_asks[], asks[], the ask of show a<N> --json)
const ASK_KEYS: &[&str] = &[
    "id",
    "label",
    "at",
    "job",
    "ref",
    "ref_kind",
    "state",
    "questions",
    "needs_approval",
    "answers",
    "answered_at",
    "answered_by",
    "withdrawn_why",
    "seen_at",
    "conv",
];

/// `status --json`: an open ask is in open_asks in the ask shape, and open_messages[].ask of its message is its ID.
/// When ui answers, it leaves open_asks and open_messages[].ask is null again
#[test]
fn status_open_asks_until_answered() {
    let s = fixture();
    let q: i64 = s
        .db()
        .query_row(
            "SELECT id FROM messages WHERE kind='question' AND superseded=0 AND recipient='banto'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    s.db()
        .execute(
            r#"INSERT INTO asks(at, job, ref, asker, questions, state) VALUES (1, ?1, ?2, 'banto',
               '[{"question":"q1","header":"","options":[{"label":"A","description":""},{"label":"B","description":""}],"recommend_index":1,"multi_select":false}]',
               'open')"#,
            rusqlite::params![JOB, q],
        )
        .unwrap();
    let message_of = |v: &Value| -> Value {
        v["open_messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == q)
            .unwrap_or_else(|| panic!("{q} not in open_messages: {v}"))
            .clone()
    };
    let ask_of = |v: &Value| -> Value { message_of(v)["ask"].clone() };
    let v = read_only(&s, &["status", "--json", "--no-hc"]);
    let asks = v["open_asks"].as_array().unwrap();
    assert_eq!(asks.len(), 1, "{v}");
    assert_eq!(keys(&asks[0]), set(ASK_KEYS));
    assert_eq!(asks[0]["id"], 1);
    assert_eq!(asks[0]["label"], "a1");
    assert_eq!(asks[0]["ref"], q);
    assert_eq!(asks[0]["ref_kind"], "question");
    assert_eq!(asks[0]["state"], "open");
    assert_eq!(asks[0]["conv"], Value::Null);
    assert_eq!(asks[0]["answers"], Value::Null);
    assert_eq!(ask_of(&v), 1);
    let m = message_of(&v);
    assert_eq!(m["last_ask"], 1, "{m}");
    assert_eq!(m["ask_state"], "open", "{m}");
    assert_eq!(m["ask_answered_at"], Value::Null, "{m}");
    for m in v["open_messages"].as_array().unwrap() {
        assert!(
            m.get("ask").is_some(),
            "open_messages[] has no ask keys: {m}"
        );
    }

    run(
        s.as_ui(&mut ui(&s))
            .args(["ask", "answer", "a1", "--choice", "1=2"]),
        None,
    )
    .ok();
    let v = read_only(&s, &["status", "--json", "--all", "--no-hc"]);
    assert_eq!(v["open_asks"], serde_json::json!([]), "{v}");
    assert_eq!(ask_of(&v), Value::Null);
    let m = message_of(&v);
    assert_eq!(m["last_ask"], 1, "{m}");
    assert_eq!(m["ask_state"], "answered", "{m}");
    assert!(m["ask_answered_at"].is_i64(), "{m}");
}

/// An ask row written before JSON 4 holds the generation of its `conv` as a string; `show a<N> --json` gives it as a number
#[test]
fn show_ask_reads_old_string_conv_epoch_as_number() {
    let s = fixture();
    s.db()
        .execute(
            r#"INSERT INTO asks(at, job, asker, questions, state, conv) VALUES (1, ?1, 'banto',
               '[{"question":"q1","header":"","options":[{"label":"A","description":""},{"label":"B","description":""}],"recommend_index":1,"multi_select":false}]',
               'open',
               '{"term":"t-banto","session_id":"sid-old","epoch":"3","uuid":"0a1b2c3d-0000-4000-8000-00000000000a"}')"#,
            [JOB],
        )
        .unwrap();
    let v = read_only(&s, &["show", "a1", "--json", "--no-hc"]);
    assert_eq!(
        v["ask"]["conv"],
        serde_json::json!({"term": "t-banto", "session_id": "sid-old", "epoch": 3,
            "uuid": "0a1b2c3d-0000-4000-8000-00000000000a"}),
        "{v}"
    );
}

/// Whether alarms[] of `status --json` has kind (returns that item)
fn alarm_of<'a>(v: &'a Value, kind: &str) -> Option<&'a Value> {
    v["alarms"]
        .as_array()
        .unwrap_or_else(|| panic!("alarms is not an array: {v}"))
        .iter()
        .find(|a| a["kind"] == kind)
}

/// An SDK conversation with neither a socket nor an owner pid (the lead of a running job) is made lost, and alarms[] has sdk-lost
#[test]
fn status_alarms_sdk_lost() {
    let s = fixture();
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, sock, state, state_at)
             VALUES ('sid-alarm', 'term-alarm', ?1, 'lead', 'sdk', 1, '/work', ?2, 'working', 1)",
            rusqlite::params![JOB, s.dir.join("no-such.sock").display().to_string()],
        )
        .unwrap();
    let o = run(s.cmd().args(["status", "--json", "--no-hc"]), None);
    o.ok();
    let v = json_of(&o);
    let a = alarm_of(&v, "sdk-lost").unwrap_or_else(|| panic!("no sdk-lost: {v}"));
    assert_eq!(a["job"], JOB, "{a}");
}

/// While another connection holds the ledger's write lock (BEGIN IMMEDIATE), status --json with lost candidates returns
/// without waiting for the lock and shows the unwritten lost as lost (convs[].state and sdk-lost in alarms[]). The lock is released after status returns
#[test]
fn status_skips_lost_write_while_ledger_locked() {
    let s = fixture();
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, sock, state, state_at)
             VALUES ('sid-locked', 'term-locked', ?1, 'lead', 'sdk', 1, '/work', ?2, 'working', 1)",
            rusqlite::params![JOB, s.dir.join("no-such.sock").display().to_string()],
        )
        .unwrap();
    let lock = s.db();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let o = run(s.cmd().args(["status", "--json", "--no-hc"]), None);
    o.ok();
    let v = json_of(&o);
    let c = v["convs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["session_id"] == "sid-locked")
        .unwrap_or_else(|| panic!("no conversation: {v}"))
        .clone();
    assert_eq!(c["state"], "lost", "{c}");
    assert!(alarm_of(&v, "sdk-lost").is_some(), "no sdk-lost: {v}");
    lock.execute_batch("ROLLBACK").unwrap();
    // after the lock is released, status writes the ledger
    run(s.cmd().args(["status", "--json", "--no-hc"]), None).ok();
    let st: String = s
        .db()
        .query_row(
            "SELECT state FROM convs WHERE session_id='sid-locked'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(st, "lost");
}

/// When the status mark of the ui role is 11 minutes old, the banto's status --json has ui-stale (not before the mark)
#[test]
fn status_alarms_ui_stale() {
    let s = fixture();
    let status = |role: Option<&str>| {
        let mut c = s.cmd();
        if let Some(r) = role {
            c.env(names::env_var("ROLE"), r);
        }
        let o = run(c.args(["status", "--json", "--no-hc"]), None);
        o.ok();
        json_of(&o)
    };
    assert!(alarm_of(&status(None), "ui-stale").is_none());
    status(Some(banto_cli::context::UI));
    let mark = s.root().join(names::UI_SEEN_FILE);
    assert!(mark.is_file(), "the ui role's status writes no mark");
    let old = banto_cli::timefmt::now_ms() - 11 * 60 * 1000;
    std::fs::write(&mark, format!("{old}\n")).unwrap();
    let v = status(None);
    let a = alarm_of(&v, "ui-stale").unwrap_or_else(|| panic!("no ui-stale: {v}"));
    assert_eq!(a["since"], old, "{a}");
}

/// `status --json --no-hc` of a sandbox (the alarms are for the whole ledger, whatever the role)
fn status_json(s: &Sandbox) -> Value {
    let o = run(s.cmd().args(["status", "--json", "--no-hc"]), None);
    o.ok();
    json_of(&o)
}

/// One minute in ms: the margin around a threshold (just before it, and past it)
const MIN_MS: i64 = 60 * 1000;

/// A question to the banto with no answer: no answer-wait 1 minute before the default 4 hours, answer-wait 1 minute after
#[test]
fn status_alarms_answer_wait() {
    let s = Sandbox::seeded();
    let wait = 4 * 60 * MIN_MS;
    let id: i64 = {
        let db = s.db();
        db.execute(
            "INSERT INTO messages(job, kind, sender, recipient, body, created_at) VALUES (?1, 'question', 'lead', 'banto', 'which?', ?2)",
            rusqlite::params![JOB, banto_cli::timefmt::now_ms() - wait + MIN_MS],
        )
        .unwrap();
        db.last_insert_rowid()
    };
    let v = status_json(&s);
    assert!(alarm_of(&v, "answer-wait").is_none(), "{v}");
    let old = banto_cli::timefmt::now_ms() - wait - MIN_MS;
    s.db()
        .execute(
            "UPDATE messages SET created_at=?2 WHERE id=?1",
            rusqlite::params![id, old],
        )
        .unwrap();
    let v = status_json(&s);
    let a = alarm_of(&v, "answer-wait").unwrap_or_else(|| panic!("no answer-wait: {v}"));
    assert_eq!(a["job"], JOB, "{a}");
    assert_eq!(a["since"], old, "{a}");
}

/// A declaration info to the banto that it read, with an ask on it that the user answered and the banto did not relay:
/// answer-wait 1 minute after the default 4 hours from the answer (spec/Wake.qnt UnrelayedIsAlarmed).
#[test]
fn status_alarms_answer_wait_for_unrelayed_ask_on_declare_info() {
    let s = Sandbox::seeded();
    let o = run(
        s.lead().args(["post", "info", "--declare"]),
        Some("demox paths+=src/x\n"),
    );
    o.ok();
    // an SDK banto on the ledger channel puts the ask (its conversation row is put after the post)
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, state, state_at)
             VALUES ('sid-ask', ?1, NULL, 'banto', 'sdk', 1, '/work', 'idle', 1)",
            [BANTO_TERM],
        )
        .unwrap();
    run(
        s.banto()
            .env(names::env_var(names::ASK_CHANNEL), "ledger")
            .args(["ask", "--ref", &o.message_id().to_string()]),
        None,
    )
    .ok();
    run(
        s.as_ui(&mut s.cmd())
            .args(["ask", "answer", "a1", "--choice", "1=1"]),
        None,
    )
    .ok();
    run(s.banto().arg("inbox"), None).ok();
    let old = banto_cli::timefmt::now_ms() - 4 * 60 * MIN_MS - MIN_MS;
    s.db()
        .execute("UPDATE asks SET answered_at=?1", [old])
        .unwrap();
    let v = status_json(&s);
    let a = alarm_of(&v, "answer-wait").unwrap_or_else(|| panic!("no answer-wait: {v}"));
    assert_eq!(
        (&a["job"], &a["since"]),
        (&Value::from(JOB), &Value::from(old)),
        "{a}"
    );
}

/// A message to the banto is unread: no banto-down while the banto terminal is live or went gone less than 5 minutes ago,
/// banto-down once it has been gone longer
#[test]
fn status_alarms_banto_down() {
    let s = Sandbox::seeded();
    let now = banto_cli::timefmt::now_ms();
    s.db()
        .execute(
            "INSERT INTO messages(job, kind, sender, recipient, body, created_at) VALUES (?1, 'info', 'lead', 'banto', 'note', ?2)",
            rusqlite::params![JOB, now - 10 * MIN_MS],
        )
        .unwrap();
    let gone_at = |at: i64| {
        s.db()
            .execute(
                "UPDATE terms SET status='gone', status_at=?2 WHERE name=?1",
                rusqlite::params![BANTO_TERM, at],
            )
            .unwrap();
    };
    let v = status_json(&s);
    assert!(alarm_of(&v, "banto-down").is_none(), "{v}");
    gone_at(banto_cli::timefmt::now_ms() - 5 * MIN_MS + MIN_MS);
    let v = status_json(&s);
    assert!(alarm_of(&v, "banto-down").is_none(), "{v}");
    let old = banto_cli::timefmt::now_ms() - 5 * MIN_MS - MIN_MS;
    gone_at(old);
    let v = status_json(&s);
    let a = alarm_of(&v, "banto-down").unwrap_or_else(|| panic!("no banto-down: {v}"));
    assert_eq!(a["since"], old, "{a}");
}

/// The lead's terminal blocked (a permission prompt) and a worker's BLOCKED report with no answer: no agent-blocked 1
/// minute before the default 30 minutes, one agent-blocked for each 1 minute after
#[test]
fn status_alarms_agent_blocked() {
    let s = Sandbox::seeded();
    let wait = 30 * MIN_MS;
    s.db()
        .execute(
            "INSERT INTO tasks(job, task, wave, verify, review) VALUES (?1, 'b', 1, 'true', 0)",
            [JOB],
        )
        .unwrap();
    let block_at = |at: i64| {
        let db = s.db();
        db.execute(
            "UPDATE terms SET status='blocked', status_at=?2 WHERE name=?1",
            rusqlite::params![LEAD_TERM, at],
        )
        .unwrap();
        db.execute("DELETE FROM messages WHERE kind='report'", [])
            .unwrap();
        db.execute(
            "INSERT INTO messages(job, kind, sender, recipient, body, created_at, read_at)
             VALUES (?1, 'report', 'worker:b', 'lead', 'STATUS: BLOCKED\n## QUESTION\nwhich?', ?2, ?2)",
            rusqlite::params![JOB, at],
        )
        .unwrap();
    };
    block_at(banto_cli::timefmt::now_ms() - wait + MIN_MS);
    let v = status_json(&s);
    assert!(alarm_of(&v, "agent-blocked").is_none(), "{v}");
    let old = banto_cli::timefmt::now_ms() - wait - MIN_MS;
    block_at(old);
    let v = status_json(&s);
    let tasks: BTreeSet<String> = v["alarms"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["kind"] == "agent-blocked")
        .inspect(|a| {
            assert_eq!(
                (&a["job"], &a["since"]),
                (&Value::from(JOB), &Value::from(old)),
                "{a}"
            )
        })
        .map(|a| a["task"].as_str().unwrap_or("-").to_string())
        .collect();
    assert_eq!(tasks, set(&["-", "b"]), "{v}");
    // the lead's prompt can be answered on the screen
    let id = s.open_prompt(
        &banto_cli::context::Role::Lead,
        LEAD_TERM,
        std::process::id(),
    );
    let v = status_json(&s);
    let text = alarm_of(&v, "agent-blocked").unwrap()["text"].to_string();
    assert!(text.contains(&format!("on the screen (p{id})")), "{text}");
    // the task was discarded (removed_at): its report no longer rings
    s.db()
        .execute(
            "UPDATE tasks SET removed_at=?2 WHERE job=?1 AND task='b'",
            rusqlite::params![JOB, banto_cli::timefmt::now_ms()],
        )
        .unwrap();
    let v = status_json(&s);
    let a = alarm_of(&v, "agent-blocked").unwrap_or_else(|| panic!("no agent-blocked: {v}"));
    assert_eq!(a["task"], Value::Null, "{v}");
    assert_eq!(
        v["alarms"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["kind"] == "agent-blocked")
            .count(),
        1,
        "{v}"
    );
}

/// The lead's and the banto's turns end on a usage limit (the StopFailure hook): one agent-limited for each; the next
/// normal Stop of each takes its alarm away
#[test]
fn status_alarms_agent_limited() {
    let s = Sandbox::seeded();
    let limited_jobs = |v: &Value| -> Vec<Value> {
        let mut jobs: Vec<Value> = v["alarms"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["kind"] == "agent-limited")
            .map(|a| a["job"].clone())
            .collect();
        jobs.sort_by_key(Value::to_string);
        jobs
    };
    let hook_error = |c: &mut std::process::Command, sid: &str, event: &str, error: &str| {
        let input = serde_json::json!({
            "session_id": sid, "hook_event_name": event, "error": error,
        });
        let name = if event == "Stop" {
            "stop"
        } else {
            names::HOOK_STOP_FAILURE
        };
        run(c.args(["hook", name]), Some(&input.to_string())).ok();
    };
    let hook = |c: &mut std::process::Command, sid: &str, event: &str| {
        hook_error(c, sid, event, "rate_limit");
    };
    assert_eq!(limited_jobs(&status_json(&s)), Vec::<Value>::new());
    // an error that holds no message shows too
    hook_error(&mut s.lead(), SID, "StopFailure", "server_error");
    assert_eq!(limited_jobs(&status_json(&s)), vec![Value::from(JOB)]);
    hook(&mut s.lead(), SID, "StopFailure");
    hook(&mut s.banto(), BANTO_SID, "StopFailure");
    assert_eq!(
        limited_jobs(&status_json(&s)),
        vec![Value::from(JOB), Value::Null]
    );
    hook(&mut s.lead(), SID, "Stop");
    assert_eq!(limited_jobs(&status_json(&s)), vec![Value::Null]);
    hook(&mut s.banto(), BANTO_SID, "Stop");
    assert_eq!(limited_jobs(&status_json(&s)), Vec::<Value>::new());
    // a limited worker whose task the lead then discards (removed_at) or merges: the alarm goes with the task
    for (task, column) in [("t1", "removed_at"), ("t2", "merged_at")] {
        s.db()
            .execute(
                "INSERT INTO tasks(job, task, wave, verify, review) VALUES (?1, ?2, 1, 'true', 0)",
                [JOB, task],
            )
            .unwrap();
        let (bind, sid) = (format!("bind-{task}"), format!("sid-{task}"));
        s.bind(JOB, "worker", Some(task), &bind, Some(&sid));
        hook(&mut s.worker(task, &bind, &sid), &sid, "StopFailure");
        assert_eq!(limited_jobs(&status_json(&s)), vec![Value::from(JOB)]);
        s.db()
            .execute(
                &format!("UPDATE tasks SET {column}=?2 WHERE job=?1 AND task=?3"),
                rusqlite::params![JOB, banto_cli::timefmt::now_ms(), task],
            )
            .unwrap();
        assert_eq!(limited_jobs(&status_json(&s)), Vec::<Value>::new());
    }
}

/// The banto's unread waking infos of the job (`bnt show --json`): the sender of each.
fn waking_infos_to_banto(s: &Sandbox) -> Vec<Value> {
    let v = json_of(&run(s.cmd().args(["show", JOB, "--json"]), None));
    v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| {
            m["recipient"] == "banto"
                && m["kind"] == "info"
                && m["wake"] == true
                && m["read_at"].is_null()
        })
        .map(|m| m["sender"].clone())
        .collect()
}

/// A lead waits on a permission prompt (the Notification hook): the banto gets one waking info from the lead; the same
/// notification again adds none; after the lead's next tool call, the next prompt adds one more
#[test]
fn permission_prompt_tells_banto_once_per_prompt() {
    let s = Sandbox::seeded();
    let notify = |prompt: &str| {
        let input = serde_json::json!({
            "session_id": SID, "hook_event_name": "Notification",
            "notification_type": "permission_prompt", "message": prompt,
        });
        run(
            s.lead().args(["hook", names::HOOK_NOTIFICATION]),
            Some(&input.to_string()),
        )
        .ok();
    };
    assert_eq!(waking_infos_to_banto(&s), Vec::<Value>::new());
    notify("Claude needs your permission to use Bash");
    assert_eq!(waking_infos_to_banto(&s), vec![Value::from("lead")]);
    notify("Claude needs your permission to use Bash");
    assert_eq!(waking_infos_to_banto(&s), vec![Value::from("lead")]);
    let tool = serde_json::json!({
        "session_id": SID, "hook_event_name": "PreToolUse",
        "tool_name": "Read", "tool_input": {"file_path": "/tmp/x"},
    });
    run(s.lead().args(["hook", "pre-tool"]), Some(&tool.to_string())).ok();
    // the next prompt (the same words while the first notice is unread would be the same message: body dedup)
    notify("Claude needs your permission to use Write");
    assert_eq!(
        waking_infos_to_banto(&s),
        vec![Value::from("lead"), Value::from("lead")]
    );
}

/// Another notification type, and the banto's own permission prompt, tell nobody (the lead's permission prompt after
/// them is told)
#[test]
fn other_notifications_tell_banto_nothing() {
    let s = Sandbox::seeded();
    let input = |sid: &str, kind: &str| {
        serde_json::json!({
            "session_id": sid, "hook_event_name": "Notification",
            "notification_type": kind, "message": "Claude is waiting for your input",
        })
        .to_string()
    };
    run(
        s.lead().args(["hook", names::HOOK_NOTIFICATION]),
        Some(&input(SID, "idle_prompt")),
    )
    .ok();
    run(
        s.banto().args(["hook", names::HOOK_NOTIFICATION]),
        Some(&input(BANTO_SID, "permission_prompt")),
    )
    .ok();
    assert_eq!(waking_infos_to_banto(&s), Vec::<Value>::new());
    // the lead's permission prompt after them is told
    run(
        s.lead().args(["hook", names::HOOK_NOTIFICATION]),
        Some(&input(SID, "permission_prompt")),
    )
    .ok();
    assert_eq!(waking_infos_to_banto(&s), vec![Value::from("lead")]);
}

/// The tables of docs/reference/machine-codes.md match the codes (exit codes and reason words of src/error.rs, ALARM_* and
/// ROUTINE_MCP_LOAD of src/names.rs). A code missing from the doc fails, and so does a word only in the doc
#[test]
fn machine_codes_doc_matches_constants() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let read = |p: &str| std::fs::read_to_string(dir.join(p)).unwrap();
    let error = read("src/error.rs");
    let names_rs = read("src/names.rs");
    let doc = read("docs/reference/machine-codes.md");

    // the exit codes that bnt names (Code::from_exit gives any other number back as Passed)
    let code: BTreeSet<String> = (0..=u8::MAX)
        .filter(|&n| !matches!(Code::from_exit(n), Code::Passed(_)))
        .map(|n| n.to_string())
        .collect();
    // the reason words: the arms of Reason::as_str
    let reason: BTreeSet<String> = error
        .lines()
        .filter_map(|l| {
            let (_, w) = l.trim().strip_prefix("Reason::")?.split_once(" => \"")?;
            Some(w.trim_end_matches("\",").to_string())
        })
        .collect();
    let alarm = consts_of(&names_rs, "ALARM_", "&str");
    assert!(code.contains("15") && reason.contains("no-message") && alarm.contains("sdk-lost"));

    let mut want_code = code.clone();
    want_code.insert("0".into());
    assert_eq!(doc_words(&doc, "## Exit codes"), want_code);
    assert_eq!(doc_words(&doc, "## Reason words"), reason);
    assert_eq!(doc_words(&doc, "## Alarm kinds"), alarm);
    // the machine codes of messages (the routine kind names::ROUTINE_MCP_LOAD is read as one)
    let message_code = consts_of(&names_rs, "ROUTINE_MCP_LOAD", "&str");
    assert_eq!(message_code.len(), 1, "{message_code:?}");
    assert_eq!(doc_words(&doc, "## Message codes"), message_code);
}

/// The `schema` of the JSON examples in docs/reference/machine-codes.md is the ledger version this bnt writes, and every code name
/// the doc points at (`` `module::name` `` and `` `src/<file>.rs` `name` ``) is defined in that file
#[test]
fn machine_codes_doc_examples_and_names_match_src() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let doc = std::fs::read_to_string(dir.join("docs/reference/machine-codes.md")).unwrap();
    let want = format!("\"schema\":\"{}\"", banto_cli::ledger::schema_version());
    let examples: Vec<&str> = doc
        .lines()
        .filter(|l| l.contains("\"schema\":\""))
        .collect();
    assert!(!examples.is_empty());
    for l in &examples {
        assert!(l.contains(&want), "{want} in: {l}");
    }
    // (file, name) of each reference
    let mut refs: Vec<(String, String)> = Vec::new();
    for line in doc.lines().filter(|l| !l.starts_with("```")) {
        let spans: Vec<&str> = line.split('`').skip(1).step_by(2).collect();
        for (i, sp) in spans.iter().enumerate() {
            if let Some((m, name)) = sp.split_once("::")
                && !m.is_empty()
                && m.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                && !name.is_empty()
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                refs.push((format!("src/{m}.rs"), name.to_string()));
            } else if sp.starts_with("src/")
                && sp.ends_with(".rs")
                && let Some(next) = spans.get(i + 1)
                && next.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                refs.push(((*sp).to_string(), (*next).to_string()));
            }
        }
    }
    assert!(refs.len() > 10, "{refs:?}");
    for (file, name) in refs {
        let src = std::fs::read_to_string(dir.join(&file)).unwrap_or_default();
        let defined = ["fn", "const", "enum", "struct", "static"].iter().any(|k| {
            src.contains(&format!("{k} {name}("))
                || src.contains(&format!("{k} {name}:"))
                || src.contains(&format!("{k} {name} "))
                || src.contains(&format!("{k} {name}<"))
        });
        assert!(
            defined,
            "docs/reference/machine-codes.md names `{name}` in {file}, which has no such definition"
        );
    }
}

/// The values of `pub const <prefix>…: <ty> = <value>;` (without the quotes for strings)
fn consts_of(src: &str, prefix: &str, ty: &str) -> BTreeSet<String> {
    src.lines()
        .filter_map(|l| {
            let rest = l.trim().strip_prefix("pub const ")?;
            let (name, rest) = rest.split_once(':')?;
            if !name.starts_with(prefix) {
                return None;
            }
            let (t, v) = rest.split_once('=')?;
            (t.trim() == ty).then(|| v.trim().trim_end_matches(';').trim_matches('"').to_string())
        })
        .collect()
}

/// The `word` in the first cell of each row of the table in the section `head`
fn doc_words(doc: &str, head: &str) -> BTreeSet<String> {
    let start = doc
        .find(&format!("\n{head}\n"))
        .unwrap_or_else(|| panic!("no {head}"));
    let sec = &doc[start + head.len() + 2..];
    let sec = &sec[..sec.find("\n## ").unwrap_or(sec.len())];
    sec.lines()
        .filter_map(|l| {
            let cell = l.strip_prefix("| `")?;
            Some(cell[..cell.find('`')?].to_string())
        })
        .collect()
}

// ---- gate waits --------------------------------------------------------------------------------

/// A worker refused at the load gate is in gate_waits of status --json, and leaves it when it is run again after the gate opens
#[test]
fn gate_refused_worker_is_listed_in_gate_waits_until_rerun() {
    let s = Sandbox::new();
    s.hc();
    let claude = s.dir.join("claude");
    std::fs::write(&claude, "#!/bin/sh\nexit 0\n").unwrap();
    make_executable(&claude);
    run(s.banto().args(["banto", "register"]), None).ok();
    run(
        s.dev().args(["dev", "seed-job", JOB, "--kind", "scratch"]),
        None,
    )
    .ok();
    s.bind(JOB, "lead", None, BIND, Some(SID));
    s.set_status("demox", "idle");
    let briefs = s.root().join(names::JOBS_DIR).join(JOB).join("briefs");
    std::fs::create_dir_all(&briefs).unwrap();
    std::fs::write(
        briefs.join("t1.md"),
        "GOAL: make something\nSCOPE: src/\nACCEPTANCE:\n- passes\nVERIFY: true\nSETUP: none\nFORBIDDEN: ~/.claude\nNOTES:\n- reference\nREVIEW: no\n",
    )
    .unwrap();
    let load = s.dir.join("loadavg");
    let worker = || {
        let mut c = s.lead();
        s.with_hc(&mut c)
            .env(names::env_var("CLAUDE_BIN"), &claude)
            .env(names::env_var("SHELL"), "/bin/bash")
            .env(names::env_var("TRUST_POLL_MS"), "50")
            .env(names::env_var("TRUST_WAIT_MS"), "2000")
            .env("PATH", "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin")
            .env(names::env_var(names::LOAD_MAX), "10")
            .env(names::env_var("DEV"), "1")
            .env(names::env_var(names::DEV_LOADAVG_FILE), &load)
            .args(["worker", "t1"]);
        run(&mut c, None)
    };
    let waits = || {
        let o = run(s.banto().args(["status", "--json", "--no-hc"]), None);
        o.ok();
        json_of(&o)["gate_waits"].clone()
    };
    std::fs::write(&load, "30\n").unwrap();
    worker().fails(12);
    let w = waits();
    let w = w.as_array().unwrap_or_else(|| panic!("{w}"));
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0]["job"], JOB);
    assert_eq!(w[0]["task"], "t1");
    assert_eq!(w[0]["cmd"], "worker");
    assert_eq!(w[0]["why"], "load");
    assert!(w[0]["since"].as_i64().is_some(), "{w:?}");
    std::fs::write(&load, "1\n").unwrap();
    worker().ok();
    assert_eq!(waits(), serde_json::json!([]));
}
