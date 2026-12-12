//! Read-only JSON for the UI (banto): `status --json [--all] [--no-hc]` (`--follow`: src/follow.rs), `show <job> --json`,
//! `show <message ID> --json`, `queue list [--all] --json`.
//!
//! - All of them only read the ledger (the caller calls them inside [`crate::ledger::Ledger::read`]). They write no read
//!   mark (read_at) and no events
//! - The top holds `schema` (the ledger version), `json` (the version of this shape, [`JSON_VERSION`]) and
//!   `generated_at`
//! - The shape's version goes up when a key is removed or changes meaning, not when keys are only added
//! - `alarms` at the top of `status --json` (`[{kind, job, task, since, text}]`, `[]` when none) is the result of
//!   [`crate::alarm::collect`], added by `cmd_status` (the kinds are under "Alarm kinds" in docs/reference/machine-codes.md)
//! - `gate_waits` at the top of `status --json` (steps refused by a gate and not run again yet, oldest first,
//!   `[{job, task, cmd, why, since}]`, `[]` when none) is the result of [`crate::loadgate::pending_refusals`], added by
//!   `cmd_status`

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::context::Role;
use crate::decisions;
use crate::error::{Fail, Res};
use crate::events;
use crate::guide;
use crate::lifecycle::Outcome;
use crate::message::{self, MessageRow};
use crate::queue::QueueRow;
use crate::records::{self, Allow, JobFull};
use crate::report::Summary;
use crate::timefmt;
use crate::workers;

/// The version of the JSON shape (up when a key is removed or changes meaning; not for added keys).
pub const JSON_VERSION: i64 = 4;
/// At most this many done jobs in `status --json --all` (newest closed first).
pub const DONE_LIMIT: i64 = 50;
/// The events that `show <job>` prints (all with `--all`; the same as the text show).
pub const SHOW_EVENTS: i64 = 50;
/// The limit of the first line of a message, in characters.
const FIRST_LINE_MAX: usize = 120;

fn schema(conn: &Connection) -> Res<String> {
    crate::ledger::meta_require(conn, crate::ledger::META_SCHEMA_VERSION)
}

/// The head every JSON gets (schema, json, generated_at).
pub(crate) fn head(conn: &Connection) -> Res<serde_json::Map<String, Value>> {
    Ok(head_with(schema(conn)?))
}

/// The head without opening the ledger (schema is the ledger version of this build): `help ask-rules --json`,
/// `help config --json`, and `post answer --json` when the ledger could not be opened.
pub(crate) fn head_without_ledger() -> serde_json::Map<String, Value> {
    head_with(crate::ledger::schema_version())
}

fn head_with(schema: impl Into<Value>) -> serde_json::Map<String, Value> {
    let mut m = serde_json::Map::new();
    m.insert("schema".into(), schema.into());
    m.insert("json".into(), json!(JSON_VERSION));
    m.insert("generated_at".into(), json!(timefmt::now_ms()));
    m
}

/// Prints one JSON: the head (from the ledger when `led` is open and readable, else [`head_without_ledger`]) and the
/// `extra` keys.
pub(crate) fn print_with_head<'k>(
    led: Option<&mut crate::ledger::Ledger>,
    extra: impl IntoIterator<Item = (&'k str, Value)>,
) {
    let head = led.and_then(|l| l.read(|tx| head(tx)).ok());
    let mut m = head.unwrap_or_else(head_without_ledger);
    m.extend(extra.into_iter().map(|(k, v)| (k.to_string(), v)));
    println!("{}", Value::Object(m));
}

/// `--json` was given to a command that takes it ([`crate::ctx::Args::parse`] sets it).
static ASKED: AtomicBool = AtomicBool::new(false);
/// The command printed its own JSON on stdout (`post answer --json`), so the failure JSON is not printed on top.
static PRINTED: AtomicBool = AtomicBool::new(false);

/// Remembers that `--json` was given, so that a failure prints [`fail_json`].
pub(crate) fn mark_asked() {
    ASKED.store(true, Ordering::Relaxed);
}

/// Remembers that the command printed its own JSON ([`print_fail`] then prints no failure JSON).
pub(crate) fn mark_printed() {
    PRINTED.store(true, Ordering::Relaxed);
}

/// The failure shape of `--json` (docs/reference/machine-codes.md): the head without the ledger ([`head_without_ledger`]), ok
/// (false), exit (the exit code) and reason ([`Fail::reason`], decided the same way as for `post answer --json`).
pub fn fail_json(f: &Fail) -> Value {
    let mut m = head_without_ledger();
    m.insert("ok".into(), json!(false));
    m.insert("exit".into(), json!(f.code.exit()));
    m.insert("reason".into(), json!(f.reason().as_str()));
    Value::Object(m)
}

/// Called at the exit: when a command that took `--json` failed and has not printed its own JSON yet, prints
/// [`fail_json`] as one line on stdout.
pub(crate) fn print_fail(f: &Fail) {
    if ASKED.load(Ordering::Relaxed) && !PRINTED.load(Ordering::Relaxed) {
        println!("{}", fail_json(f));
    }
}

fn pr_head(conn: &Connection, job: &str) -> Res<Option<String>> {
    Ok(conn.query_row(
        "SELECT pr_head FROM jobs WHERE name=?1",
        params![job],
        |x| x.get(0),
    )?)
}

/// The `result` of the JSON: the English word (the same as `outcome`); a value it cannot read is passed as it is.
fn result_word(v: &str) -> &str {
    Outcome::parse(v).map(Outcome::word).unwrap_or(v)
}

fn job_json(conn: &Connection, r: &JobFull, allow: &Allow) -> Res<Value> {
    Ok(json!({
        "name": r.name,
        "short": r.short,
        "theme": r.theme,
        "project": r.project,
        "kind": r.kind,
        "repo": r.repo,
        "branch": r.branch,
        "base": r.base,
        "model": r.model,
        "state": r.state,
        "state_label": r.state.label(),
        "note": r.note,
        "epoch": r.epoch,
        "wait_ok": r.wait_ok,
        "mcp": allow.mcp,
        "web": allow.web,
        "artifact": allow.artifact,
        "surface": records::surface_of(conn, &r.name)?,
        "result": r.result.as_deref().map(result_word),
        "outcome": crate::lifecycle::stored_outcome(r.result.as_deref()).map(Outcome::word),
        "pr_url": r.pr_url,
        "pr_head": pr_head(conn, &r.name)?,
        "created_at": r.created_at,
        "closed_at": r.closed_at,
    }))
}

/// Every column of tasks, the state ([`guide::TaskState`]: state, state_label) and the report, in wave and name order.
/// `with_goal` adds goal (the GOAL of the brief, [`guide::brief_goal`]; null when it cannot be read) for `show <job>`.
fn tasks_json(conn: &Connection, root: &Path, r: &JobFull, with_goal: bool) -> Res<Vec<Value>> {
    let mut out = Vec::new();
    for row in records::list_tasks(conn, &r.name)? {
        let (report_sha, verify_head): (Option<String>, Option<String>) = conn.query_row(
            "SELECT report_sha, verify_head FROM tasks WHERE job=?1 AND task=?2",
            params![r.name, row.task],
            |x| Ok((x.get(0)?, x.get(1)?)),
        )?;
        let task = row.task.clone();
        let mut v = json!({
            "task": row.task,
            "wave": row.wave,
            "verify": row.verify,
            "setup": row.setup,
            "review": row.review,
            "allow": row.allow,
            "worker": row.worker,
            "wt": row.wt,
            "branch": row.branch,
            "report_sha": report_sha,
            "verify_rc": row.verify_rc,
            "verify_head": verify_head,
            "rework": row.rework,
            "merged_at": row.merged_at,
            "removed_at": row.removed_at,
        });
        v["report"] = report_json(conn, root, &r.name, &task, report_sha.as_deref())?;
        let st = guide::task_state_word(conn, root, r, row)?;
        v["state"] = json!(st.word());
        v["state_label"] = json!(st.label());
        if with_goal {
            v["goal"] = json!(guide::brief_goal(root, &r.name, &task));
        }
        out.push(v);
    }
    Ok(out)
}

/// The worker's report: {path, sha, at} when the ledger has it, else null. path is the absolute path of
/// `reports/<task>.md`, sha is tasks.report_sha (the SHA-256 of the report file), at is when the worker's latest report
/// message was recorded (epoch ms).
fn report_json(
    conn: &Connection,
    root: &Path,
    job: &str,
    task: &str,
    sha: Option<&str>,
) -> Res<Value> {
    let Some(sha) = sha else {
        return Ok(Value::Null);
    };
    let at: Option<i64> = conn.query_row(
        "SELECT max(created_at) FROM messages WHERE job=?1 AND kind='report' AND sender=?2",
        params![job, Role::Worker(task.into()).addr()],
        |x| x.get(0),
    )?;
    Ok(json!({
        "path": workers::worker_report_path(root, job, task).display().to_string(),
        "sha": sha,
        "at": at,
    }))
}

/// Sets to `gone` the `terms[].status` (show) and `jobs[].terms[].status` (status) of terminals that hc says ended or
/// does not know. The ledger keeps an old state when the watcher misses an hc event; the value is a word of
/// terms.status.
pub fn mark_gone(v: &mut Value, gone: &std::collections::HashSet<String>) {
    if !gone.is_empty() {
        mark_states(v, |n| gone.contains(n).then_some(crate::hc::Peer::Gone));
    }
}

/// Sets the `terms[].status` (show) and `jobs[].terms[].status` (status) of each terminal that `state` gives a state
/// for (by its name). Only the output: the ledger is not written.
pub(crate) fn mark_states(v: &mut Value, state: impl Fn(&str) -> Option<crate::hc::Peer>) {
    let fix = |terms: Option<&mut Value>| {
        for t in terms.and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some(p) = t["name"].as_str().and_then(&state) {
                t["status"] = json!(p.word());
            }
        }
    };
    fix(v.get_mut("terms"));
    for r in v
        .get_mut("jobs")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        fix(r.get_mut("terms"));
    }
}

/// The job's terminals (terms, by name). bind and session_id are not shown, only whether it is bound.
fn terms_json(conn: &Connection, job: &str) -> Res<Vec<Value>> {
    let mut st = conn.prepare(
        "SELECT name, role, status, status_at, session_id IS NOT NULL
           FROM terms WHERE job=?1 ORDER BY name",
    )?;
    let rows = st
        .query_map(params![job], |x| {
            Ok(json!({
                "name": x.get::<_, String>(0)?,
                "role": x.get::<_, String>(1)?,
                "status": x.get::<_, Option<String>>(2)?,
                "status_at": x.get::<_, Option<i64>>(3)?,
                "bound": x.get::<_, bool>(4)?,
                // Nothing writes terms.resident any more; the key stays false. Drop it at the next JSON version bump.
                "resident": false,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The decisions (the JSON of `messages.decisions`); None when it cannot be read. The decision lists of question and
/// final are read again as [`decisions::Decision`], so that old messages too always have the keys approve (null when
/// not written) and recommend_index (null). The choice of an answer and the like stay as they are.
fn decisions_of(m: &MessageRow) -> Option<Value> {
    let p = m.decisions.as_deref()?;
    if let Ok(v) = serde_json::from_str::<Vec<decisions::Decision>>(p) {
        return serde_json::to_value(v).ok();
    }
    serde_json::from_str::<Value>(p).ok()
}

/// The shared keys of a message's JSON (the three places print them the same: open_messages[] of `status --json`,
/// messages[] of `show <job> --json`, message of `show <message ID> --json`). Each place adds its own keys. decisions
/// comes from [`decisions_of`], `[]` when absent or unreadable (the ui looks at len(decisions)==0).
fn message_common(marks: &message::MessageMarks, m: &MessageRow) -> Res<Value> {
    Ok(json!({
        "id": m.id,
        "job": m.job,
        "kind": m.kind,
        "sender": m.sender,
        "recipient": m.recipient,
        "ref": m.ref_,
        "created_at": m.created_at,
        "read_at": m.read_at,
        "done_at": m.done_at,
        "superseded": m.state == message::MessageState::Withdrawn,
        "needs_answer": m.kind.needs_answer(),
        "wake": marks.wake(m.id),
        "code": marks.code(m.id)?,
        "declare": marks.declare(m.id, m.kind, &m.body),
        "decided": marks.decided(m.id, m.kind, &m.body),
        "first_line": records::first_line(&m.body, FIRST_LINE_MAX),
        "decisions": decisions_of(m).unwrap_or_else(|| json!([])),
    }))
}

/// Open messages to the banto (question, final and info without done_at and not withdrawn), oldest first. The shared
/// keys of [`message_common`] (decisions is [] without decisions) plus job_state, ask, last_ask, ask_state and
/// ask_answered_at, and the whole body with `with_body`. It does not filter by the job's state; `job_state` carries
/// `jobs.state`, so that the UI can tell the messages of an ended job even when the job is not in `jobs[]`.
fn open_messages(conn: &Connection, with_body: bool) -> Res<Vec<Value>> {
    let job_states: std::collections::HashMap<String, String> = conn
        .prepare("SELECT name, state FROM jobs")?
        .query_map([], |x| Ok((x.get(0)?, x.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut st = conn.prepare(&format!(
        "SELECT {} FROM messages WHERE recipient='banto' AND kind IN ('question','final','info')
           AND done_at IS NULL AND superseded=0 ORDER BY created_at, id",
        message::MESSAGE_COLS
    ))?;
    let rows = st
        .query_map([], message::message_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let marks = message::MessageMarks::of_jobs(conn, rows.iter().map(|m| m.job.as_str()))?;
    let asks = crate::ask::open_by_ref(conn)?;
    let last_asks = crate::ask::last_by_ref(conn)?;
    rows.iter()
        .map(|m| {
            let mut v = message_common(&marks, m)?;
            v["job_state"] = json!(job_states.get(&m.job));
            v["ask"] = json!(asks.get(&m.id));
            let last = last_asks.get(&m.id);
            v["last_ask"] = json!(last.map(|l| l.0));
            v["ask_state"] = json!(last.map(|l| &l.1));
            v["ask_answered_at"] = json!(last.and_then(|l| l.2));
            if with_body {
                v["body"] = json!(m.body);
            }
            Ok(v)
        })
        .collect()
}

fn asks_json(conn: &Connection, asks: &[crate::ask::Ask]) -> Res<Vec<Value>> {
    asks.iter().map(|a| crate::ask::ask_json(conn, a)).collect()
}

/// How `status --json` is built (`--all`, `--with-body`, `--done-since`).
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusOpts {
    pub all: bool,
    pub with_body: bool,
    /// epoch ms of `--done-since` (done jobs closed at or after it are not cut by [`DONE_LIMIT`])
    pub done_since: Option<i64>,
}

/// The content of `status --json` (`s` is the result of [`crate::report::summary_scoped`]). Adds the rest of the jobs
/// columns, tasks and terms to each job, and at the top open_messages (each with ask, the ID of its open ask),
/// open_asks (open asks, oldest first), the done counts (done_limit, done_since, done_omitted) and the shape's version.
/// The caller adds stray_workers, exclusive and hc_skipped.
pub fn status(conn: &Connection, root: &Path, s: &Summary, o: StatusOpts) -> Res<Value> {
    let mut v = serde_json::to_value(s)?;
    let mut jobs = Vec::new();
    for r in &s.jobs {
        let mut x = serde_json::to_value(r)?;
        // The ops table is no longer read; the key stays 0. Drop it at the next JSON version bump.
        x["ops_pending"] = json!(0);
        let full = records::must_job_full(conn, &r.name)?;
        // the values of the summary, so that they are not read twice per job
        let allow = r.allow;
        let extra = job_json(conn, &full, &allow)?;
        for k in [
            "theme",
            "project",
            "repo",
            "branch",
            "base",
            "model",
            "surface",
            "result",
            "outcome",
            "pr_url",
            "pr_head",
            "created_at",
            "closed_at",
        ] {
            x[k] = extra[k].clone();
        }
        x["tasks"] = json!(tasks_json(conn, root, &full, false)?);
        x["terms"] = json!(terms_json(conn, &r.name)?);
        jobs.push(x);
    }
    v["jobs"] = json!(jobs);
    // the pause of new starts: {since, reason, by} while paused, else null; the key is always there
    v["paused"] = crate::pause::get(conn)?
        .map(|p| p.json())
        .unwrap_or(Value::Null);
    let done_all: i64 =
        conn.query_row("SELECT count(*) FROM jobs WHERE state='done'", [], |x| {
            x.get(0)
        })?;
    let done_shown = s
        .jobs
        .iter()
        .filter(|r| r.state == crate::records::JobState::Done)
        .count();
    let done_shown = crate::num::count_i64(done_shown);
    for (k, val) in head(conn)? {
        v[k] = val;
    }
    v["all"] = json!(o.all);
    v["done_limit"] = json!(DONE_LIMIT);
    v["done_since"] = json!(o.done_since);
    v["done_omitted"] = json!(done_all - done_shown);
    v["open_messages"] = json!(open_messages(conn, o.with_body)?);
    v["open_asks"] = json!(asks_json(conn, &crate::ask::list(conn, false)?)?);
    Ok(v)
}

pub fn show_job(conn: &Connection, root: &Path, name: &str, all_events: bool) -> Res<Value> {
    let full = records::must_job_full(conn, name)?;
    let mut v = head(conn)?;
    v.insert(
        "job".into(),
        job_json(conn, &full, &Allow::read(conn, name)?)?,
    );
    v.insert("tasks".into(), json!(tasks_json(conn, root, &full, true)?));
    v.insert("terms".into(), json!(terms_json(conn, name)?));
    let declare = records::get_declare(conn, name)?.map(|d| {
        json!({
            "repo": d.repo,
            "paths": d.paths,
            "shared": d.shared,
            "base_branch": d.base_branch,
            // Nothing reads declares.exclusive any more; the key stays false. Drop it at the next JSON version bump.
            "exclusive": false,
        })
    });
    v.insert("declare".into(), json!(declare));
    // The ops table is no longer written or read; the key stays empty. Drop it at the next JSON version bump.
    v.insert("ops".into(), json!([]));

    let mut st = conn.prepare(&format!(
        "SELECT {} FROM messages WHERE job=?1 ORDER BY id",
        message::MESSAGE_COLS
    ))?;
    let rows = st
        .query_map(params![name], message::message_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let marks = message::MessageMarks::of_jobs(conn, [name])?;
    let messages: Vec<Value> = rows
        .iter()
        .map(|m| message_common(&marks, m))
        .collect::<Res<_>>()?;
    v.insert("messages".into(), json!(messages));
    v.insert(
        "asks".into(),
        json!(asks_json(conn, &crate::ask::of_job(conn, name)?)?),
    );

    let limit = if all_events { -1 } else { SHOW_EVENTS };
    let mut st = conn.prepare(
        "SELECT seq, at, job, actor, ev, data FROM (
           SELECT seq, at, job, actor, ev, data FROM events WHERE job=?1 ORDER BY seq DESC LIMIT ?2
         ) ORDER BY seq",
    )?;
    let evs: Vec<Value> = st
        .query_map(params![name, limit], events::row_json)?
        .map(|x| x.map(|(_, v)| v))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    v.insert("events".into(), json!(evs));
    v.insert(
        "events_limit".into(),
        if all_events {
            Value::Null
        } else {
            json!(SHOW_EVENTS)
        },
    );

    v.insert(
        "dirs".into(),
        json!({
            "job": crate::launch::job_dir(root, name).display().to_string(),
            "briefs": workers::briefs_dir(root, name).display().to_string(),
            "reports": workers::reports_dir(root, name).display().to_string(),
            "wt": workers::wt_dir(root, name).display().to_string(),
        }),
    );
    let pr = records::ProjectRecords::of(root, &full.project).map(|p| {
        let one = |x: &Path| json!({"path": x.display().to_string(), "exists": x.is_file()});
        json!({
            "project": full.project,
            "pitfalls": one(&p.pitfalls),
            "memory": one(&p.memory),
        })
    });
    v.insert("project_records".into(), json!(pr));
    Ok(Value::Object(v))
}

/// The `sections` of `show <message ID> --json`: the list sections of the body ([`decisions::sections`]).
fn sections_json(body: &str) -> Value {
    let s = decisions::sections(body);
    let cands: Vec<Value> = s
        .next_candidates
        .iter()
        .map(|c| json!({"title": c.title, "why": c.reason, "job": c.body}))
        .collect();
    json!({
        "work": s.work,
        "checks": s.checks,
        "next_candidates": cands,
        "history": s.history,
    })
}

/// `show <message ID> --json`: [`message_common`] plus body (whole), approve (an array), wait_ok and sections.
/// decisions stays JSON, [] when absent.
pub fn show_message(conn: &Connection, m: &MessageRow) -> Res<Value> {
    let mut v = head(conn)?;
    let approve: Option<Vec<&str>> = m.approve.as_deref().map(|a| {
        a.split(',')
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .collect()
    });
    let mut mv = message_common(&message::MessageMarks::of_jobs(conn, [m.job.as_str()])?, m)?;
    mv["body"] = json!(m.body);
    mv["approve"] = json!(approve);
    mv["wait_ok"] = json!(m.wait_ok);
    mv["sections"] = sections_json(&m.body);
    v.insert("message".into(), mv);
    Ok(Value::Object(v))
}

/// `queue list [--all] --json`
pub fn queue(conn: &Connection, rows: &[QueueRow], all: bool) -> Res<Value> {
    let mut v = head(conn)?;
    v.insert("all".into(), json!(all));
    let mut reads = crate::queue::DoneReads::new(conn)?;
    let q: Vec<Value> = rows
        .iter()
        .map(|q| {
            // whether next and the watcher skip it (false once its after: and until: conditions are met)
            let effective =
                crate::queue::hold_effective(q, crate::queue::hold_check(conn, q)?.as_ref());
            // the jobs that may have done it since it was queued (strong matches; empty for started and cancelled ones)
            let done: Vec<String> = crate::queue::done_since_queued(conn, &mut reads, q)?
                .strong
                .into_iter()
                .map(|j| j.job)
                .collect();
            Ok(json!({
                "id": q.id,
                "label": q.id.to_string(),
                "at": q.at,
                "args": q.args,
                "body": q.body,
                "reason": q.reason,
                "started": q.started,
                "cancelled": q.cancelled,
                "held": q.held,
                "hold_reason": q.hold_reason,
                "hold_effective": effective,
                "done_since_queued": done,
            }))
        })
        .collect::<Res<_>>()?;
    v.insert("queue".into(), json!(q));
    Ok(Value::Object(v))
}
