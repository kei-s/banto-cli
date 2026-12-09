//! `bnt-stats [--since YYYY-MM-DD] [--until YYYY-MM-DD] [--cache|--tokens [--split <when>]] [--json|--brief]`.
//! A separate bin of the same crate (`src/bin/bnt-stats.rs`): it opens the ledger read-only ([`open_read_only`]), so it
//! cannot write by construction. [`inbox_brief_line`] stays for `bnt inbox`.
//!
//! Counts from events that watch the quality of judgment (the rework rate, finals posted again, what was raised to a
//! person).
//! - read only: nothing is written to the ledger (not to events either). No role check and no gate, so any role can run it
//! - the period is from `--since` (included) to `--until` (not included), as dates at 0:00 local time (TZ), the same as
//!   the ledger's display. Without them, all time (since from the start, until up to now)
//! - what it counts (only events in the period):
//!   - reports: ev=post, kind=report, sent by a worker (`worker:<task>`). Per task
//!   - rework: ev=post, kind=rework, to a worker. One followed right after by a note op=[`workers::OP_REWORK_ANSWER`]
//!     (an answer to a question, or instructions before the report) is not rework but a rework_answer (counted as
//!     `post rework` counts it)
//!   - rework_rate = rework / reports (null when there are no reports). In total and per task
//!   - finals: ev=post, kind=final. Per job, the second and later are final_resent. Rework after the first final of the
//!     job is counted too
//!   - holds: ev=transition with to=held (`finish hold`)
//!   - questions to the banto: ev=post, kind=question, to=banto
//!   - approvals: ev=post, kind=answer whose message (message.approve) has --approve. Delegated approvals have a field
//!     that is null for now
//!   - banto handoffs: ev=[`BANTO_HANDOFF_EVENT`], op=memo (the number of handoff notes stored)
//!   - VERIFY: the note op=verify-done in the period, per phase (task, integration, sync). The phase is the `scope` of
//!     the paired verify-start (an old row without it is integration when the task is [`INTEGRATION`], else task). The
//!     pair is the `run` of verify-done (the seq of verify-start, also when that verify-start is outside the period), or
//!     without a run the last verify-start before it for the same job and task. busy is how often it did not run for
//!     lack of a slot; dirty (did not run because of uncommitted changes) is not counted. The rest: how often it ran,
//!     the sum of ms, and how often verify-start had full true. The wait is the sum, per job and task, from the first
//!     busy verify-start (else verify-done) to the next verify-start that ran
//! - `--cache` counts prompt cache misses per role (banto, lead, worker, reviewer) instead, from the agent's conversation
//!   records (read through [`crate::agent`]; nothing is written):
//!   - sessions: the session_id of each convs row (with its work folder) and every session each terminal has had
//!     (the term_sessions rows, earlier ones too, not only the current terms.session_id). One whose record is not
//!     found (or whose agent's usage bnt cannot read) is counted as not_found
//!   - turns: the assistant turns of the main conversation whose answer is in the period
//!   - a miss: the previous turn of the same session had a context (input + cache write + cache read) of at least
//!     [`CACHE_MIN_PREV_CTX`] tokens, and this turn read less than [`CACHE_HIT_SHARE`] of it from the cache
//!   - w: the sum over misses of the cache write tokens times [`WEIGHT_WRITE_5M`], or [`WEIGHT_WRITE_1H`] when the turn
//!     wrote a 1-hour cache
//!   - the gap of a miss: from the previous turn's answer to this turn's request, in three buckets (under
//!     [`GAP_SHORT_MS`], up to [`GAP_LONG_MS`], over it)
//!   - top_tools: the last tool call of the turn before a miss (Bash with the first two words of its command), the
//!     [`CACHE_TOP_TOOLS`] most common
//! - `--tokens` counts token use per role and per job instead, from the same sessions as `--cache` (the job is the job
//!   column of convs and term_sessions; the banto has none):
//!   - sessions and not_found: as `--cache` (every recorded session, not only those with turns in the period)
//!   - turns, input, cache_write, cache_read, output: the assistant turns of the main conversation whose answer is in
//!     the period, and their usage; total is the sum of the four. jobs: the distinct jobs with such turns
//!   - per job: the same sums per job and role (lead, worker, reviewer)
//!   - `--split <when>` (a local `YYYY-MM-DD`, a local `YYYY-MM-DDTHH:MM`, or a version whose first install ok line in
//!     the release history gives the time) counts the turns answered before it and the rest apart: per role the sums,
//!     the total per job (total / jobs) and its change in percent (null when a side has no job)

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};

use crate::agent::{self, CacheTtl, UsageTurn};
use crate::config::Config;
use crate::context::{Role, RoleKind};
use crate::ctx::{Args, no_args};
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::error::{install_panic_fix, print_fail_as};
use crate::handoff::OP_MEMO;
use crate::jsonout;
use crate::ledger::{self, Ledger};
use crate::names::{
    BANTO_HANDOFF_EVENT, BIN, RELEASES_HISTORY, RELEASES_REL, STATS_BIN, STATS_BRIEF_LABEL,
};
use crate::workers::{INTEGRATION, OP_REWORK_ANSWER};

/// Counts per task.
#[derive(Debug, Default, Clone)]
pub struct TaskCount {
    pub reports: i64,
    pub rework: i64,
    pub rework_answers: i64,
}

/// Counts per job.
#[derive(Debug, Default, Clone)]
pub struct JobCount {
    pub finals: i64,
    pub rework_after_final: i64,
    pub held: i64,
    pub questions: i64,
    pub approve: i64,
}

impl JobCount {
    pub fn final_resent(&self) -> i64 {
        (self.finals - 1).max(0)
    }
}

/// Counts per VERIFY phase.
#[derive(Debug, Default, Clone)]
pub struct VerifyCount {
    pub runs: i64,
    pub ms: i64,
    pub full: i64,
    pub busy: i64,
    pub wait_ms: i64,
}

/// The VERIFY phases (in the order printed).
const VERIFY_SCOPES: [&str; 3] = ["task", "integration", "sync"];

/// The counts in the period.
#[derive(Debug, Default, Clone)]
pub struct Stats {
    /// phase ([`VERIFY_SCOPES`]) → VERIFY counts
    pub verify: BTreeMap<String, VerifyCount>,
    /// (job, task) → counts
    pub tasks: BTreeMap<(String, String), TaskCount>,
    /// job → counts
    pub jobs: BTreeMap<String, JobCount>,
    /// questions to the banto that belong to no job (normally none)
    pub questions_other: i64,
    /// banto handoffs (handoff notes stored)
    pub handoffs: i64,
}

fn rate(rework: i64, reports: i64) -> Value {
    if reports == 0 {
        Value::Null
    } else {
        json!(rework as f64 / reports as f64)
    }
}

impl Stats {
    pub fn reports(&self) -> i64 {
        self.tasks.values().map(|t| t.reports).sum()
    }
    pub fn rework(&self) -> i64 {
        self.tasks.values().map(|t| t.rework).sum()
    }
    pub fn rework_answers(&self) -> i64 {
        self.tasks.values().map(|t| t.rework_answers).sum()
    }
    pub fn finals(&self) -> i64 {
        self.jobs.values().map(|r| r.finals).sum()
    }
    pub fn final_resent(&self) -> i64 {
        self.jobs.values().map(JobCount::final_resent).sum()
    }
    pub fn rework_after_final(&self) -> i64 {
        self.jobs.values().map(|r| r.rework_after_final).sum()
    }
    pub fn held(&self) -> i64 {
        self.jobs.values().map(|r| r.held).sum()
    }
    pub fn questions(&self) -> i64 {
        self.jobs.values().map(|r| r.questions).sum::<i64>() + self.questions_other
    }
    pub fn approve(&self) -> i64 {
        self.jobs.values().map(|r| r.approve).sum()
    }
}

/// `YYYY-MM-DD` to 0:00 of that day in local time (TZ), as epoch ms.
fn parse_day(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let t = &s[r];
        t.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| t.parse().ok())
            .flatten()
    };
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    Some(crate::timefmt::local_midnight_ms(days_from_civil(y, m, d)))
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A date to days since 1970-01-01 (Howard Hinnant's days_from_civil; the inverse of civil_from_days in `timefmt`).
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Counts the events in the period [since, until) (read only).
pub fn collect(conn: &Connection, since: i64, until: i64) -> Res<Stats> {
    let mut st = Stats::default();
    // (job, task) → whether the last rework message came after the final (to count it again by the answer mark right after)
    let mut last_rework_after_final: BTreeMap<(String, String), bool> = BTreeMap::new();
    let mut q = conn.prepare(
        "SELECT job, actor, ev, data FROM events
          WHERE at >= ?1 AND at < ?2 AND ev IN ('post', 'note', 'transition', ?3) ORDER BY seq",
    )?;
    let rows = q.query_map(params![since, until, BANTO_HANDOFF_EVENT], |r| {
        Ok((
            r.get::<_, Option<String>>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    for row in rows {
        let (job, actor, ev, data) = row?;
        let data: Value = serde_json::from_str(&data).unwrap_or(Value::Null);
        let s = |k: &str| data.get(k).and_then(Value::as_str).unwrap_or("");
        if ev == BANTO_HANDOFF_EVENT {
            if s("op") == OP_MEMO {
                st.handoffs += 1;
            }
            continue;
        }
        let Some(job) = job else {
            if ev == "post" && s("kind") == "question" && s("to") == "banto" {
                st.questions_other += 1;
            }
            continue;
        };
        match ev.as_str() {
            "post" => match s("kind") {
                "report" => {
                    if let Some(task) = actor.strip_prefix("worker:") {
                        st.tasks
                            .entry((job.clone(), task.into()))
                            .or_default()
                            .reports += 1;
                    }
                }
                "rework" => {
                    if let Some(task) = s("to").strip_prefix("worker:") {
                        let key = (job.clone(), task.to_string());
                        st.tasks.entry(key.clone()).or_default().rework += 1;
                        let r = st.jobs.entry(job.clone()).or_default();
                        let after = r.finals > 0;
                        if after {
                            r.rework_after_final += 1;
                        }
                        last_rework_after_final.insert(key, after);
                    }
                }
                "final" => st.jobs.entry(job).or_default().finals += 1,
                "question" if s("to") == "banto" => {
                    st.jobs.entry(job).or_default().questions += 1;
                }
                _ => {}
            },
            "note" if s("op") == OP_REWORK_ANSWER => {
                let key = (job.clone(), s("task").to_string());
                // count the rework just counted as an answer instead (nothing when that message is outside the period)
                if let Some(after) = last_rework_after_final.remove(&key) {
                    let t = st.tasks.entry(key).or_default();
                    t.rework -= 1;
                    t.rework_answers += 1;
                    if after {
                        st.jobs.entry(job).or_default().rework_after_final -= 1;
                    }
                }
            }
            "transition" if s("to") == "held" => st.jobs.entry(job).or_default().held += 1,
            _ => {}
        }
    }
    let mut q = conn.prepare(
        "SELECT e.job, count(*) FROM events e JOIN messages m ON m.id = json_extract(e.data, '$.message')
          WHERE e.at >= ?1 AND e.at < ?2 AND e.ev = 'post' AND e.job IS NOT NULL
            AND json_extract(e.data, '$.kind') = 'answer'
            AND m.approve IS NOT NULL AND m.approve != ''
          GROUP BY e.job",
    )?;
    let rows = q.query_map(params![since, until], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })?;
    for row in rows {
        let (job, n) = row?;
        st.jobs.entry(job).or_default().approve += n;
    }
    collect_verify(conn, since, until, &mut st)?;
    Ok(st)
}

/// The parts of a verify-start that matter.
struct VStart {
    at: i64,
    scope: String,
    full: bool,
}

fn scope_of(d: &Value, task: &str) -> String {
    match d.get("scope").and_then(Value::as_str) {
        Some(s) => s.to_string(),
        None if task == INTEGRATION => "integration".into(),
        None => "task".into(),
    }
}

/// The VERIFY counts (counted as the module doc says).
fn collect_verify(conn: &Connection, since: i64, until: i64, st: &mut Stats) -> Res<()> {
    for s in VERIFY_SCOPES {
        st.verify.insert(s.into(), VerifyCount::default());
    }
    let mut q = conn.prepare(
        "SELECT seq, at, job, data FROM events
          WHERE ev = 'note' AND job IS NOT NULL AND at < ?1
            AND json_extract(data, '$.op') IN ('verify-start', 'verify-done') ORDER BY seq",
    )?;
    let rows = q.query_map(params![until], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    // seq → (job, task, parts)
    let mut starts: BTreeMap<i64, (String, String, VStart)> = BTreeMap::new();
    // (job, task) → seq of the last verify-start
    let mut last: BTreeMap<(String, String), i64> = BTreeMap::new();
    // (job, task) → time of the first busy
    let mut pending: BTreeMap<(String, String), i64> = BTreeMap::new();
    for row in rows {
        let (seq, at, job, data) = row?;
        let d: Value = serde_json::from_str(&data).unwrap_or(Value::Null);
        let task = d
            .get("task")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let key = (job.clone(), task.clone());
        if d.get("op").and_then(Value::as_str) == Some("verify-start") {
            let v = VStart {
                at,
                scope: scope_of(&d, &task),
                full: d.get("full").and_then(Value::as_bool).unwrap_or(false),
            };
            starts.insert(seq, (job, task, v));
            last.insert(key, seq);
            continue;
        }
        if at < since {
            continue;
        }
        let run = d
            .get("run")
            .and_then(Value::as_i64)
            .or_else(|| last.get(&key).copied());
        let start = run
            .and_then(|r| starts.get(&r))
            .filter(|(rq, t, _)| *rq == key.0 && *t == key.1)
            .map(|x| &x.2);
        let scope = start.map_or_else(|| scope_of(&Value::Null, &task), |v| v.scope.clone());
        let flag = |k: &str| d.get(k).and_then(Value::as_bool).unwrap_or(false);
        let c = st.verify.entry(scope).or_default();
        if flag("busy") {
            c.busy += 1;
            pending.entry(key).or_insert(start.map_or(at, |v| v.at));
        } else if !flag("dirty") {
            c.runs += 1;
            c.ms += d.get("ms").and_then(Value::as_i64).unwrap_or(0);
            if start.is_some_and(|v| v.full) {
                c.full += 1;
            }
            if let Some(b) = pending.remove(&key) {
                let s_at = start.map_or(at, |v| v.at);
                c.wait_ms += (s_at - b).max(0);
            }
        }
    }
    Ok(())
}

fn verify_json(st: &Stats) -> Value {
    let m: serde_json::Map<String, Value> = st
        .verify
        .iter()
        .map(|(k, c)| {
            (
                k.clone(),
                json!({"runs": c.runs, "ms": c.ms, "full": c.full, "busy": c.busy, "wait_ms": c.wait_ms}),
            )
        })
        .collect();
    Value::Object(m)
}

/// ms to minutes (one decimal).
fn minutes(ms: i64) -> String {
    format!("{:.1}", ms as f64 / 60_000.0)
}

fn period_label(since: Option<&str>, until: Option<&str>) -> String {
    match (since, until) {
        (None, None) => "all time".into(),
        (Some(s), None) => format!("from {s}"),
        (None, Some(u)) => format!("before {u}"),
        (Some(s), Some(u)) => format!("from {s} until before {u}"),
    }
}

fn pct(rework: i64, reports: i64) -> String {
    if reports == 0 {
        "-".into()
    } else {
        format!("{}%", (rework * 100 + reports / 2) / reports)
    }
}

pub fn json_of(
    conn: &Connection,
    st: &Stats,
    since: Option<&str>,
    until: Option<&str>,
) -> Res<Value> {
    let mut m = jsonout::head(conn)?;
    let tasks: Vec<Value> = st
        .tasks
        .iter()
        .map(|((job, task), t)| {
            json!({
                "job": job,
                "task": task,
                "reports": t.reports,
                "rework": t.rework,
                "rework_answers": t.rework_answers,
                "rework_rate": rate(t.rework, t.reports),
            })
        })
        .collect();
    let jobs: Vec<Value> = st
        .jobs
        .iter()
        .map(|(job, r)| {
            json!({
                "job": job,
                "finals": r.finals,
                "final_resent": r.final_resent(),
                "rework_after_final": r.rework_after_final,
                "held": r.held,
                "questions": r.questions,
                "approve": r.approve,
            })
        })
        .collect();
    let body = json!({
        "since": since,
        "until": until,
        "reports": st.reports(),
        "rework": st.rework(),
        "rework_answers": st.rework_answers(),
        "rework_rate": rate(st.rework(), st.reports()),
        "finals": st.finals(),
        "final_resent": st.final_resent(),
        "rework_after_final": st.rework_after_final(),
        "held": st.held(),
        "questions": st.questions(),
        "approve": st.approve(),
        "approve_delegated": Value::Null,
        "handoffs": st.handoffs,
        "verify": verify_json(st),
        "tasks": tasks,
        "jobs": jobs,
    });
    if let Value::Object(b) = body {
        m.extend(b);
    }
    Ok(Value::Object(m))
}

/// The `--brief` line (the form at the end of the banto's inbox).
pub fn brief_line(st: &Stats, since: Option<&str>, until: Option<&str>) -> String {
    format!(
        "{STATS_BRIEF_LABEL} ({}): rework {}/{} ({}), final reposts {}, rework after final {}, held {}, questions to the banto {}, approvals {}, banto handoffs {}",
        period_label(since, until),
        st.rework(),
        st.reports(),
        pct(st.rework(), st.reports()),
        st.final_resent(),
        st.rework_after_final(),
        st.held(),
        st.questions(),
        st.approve(),
        st.handoffs,
    )
}

/// The same line as `bnt-stats --brief` (all time) at the end of the banto's inbox. None when it is the same as the line
/// the last inbox printed (meta [`crate::names::META_STATS_SHOWN`]). Remembers the line printed (when that cannot be
/// written, the next inbox prints it again).
pub fn inbox_brief_line(l: &mut crate::ledger::Ledger) -> Res<Option<String>> {
    let key = crate::names::META_STATS_SHOWN;
    let (line, prev) = l.read(|tx| {
        let st = collect(tx, i64::MIN, i64::MAX)?;
        let prev = crate::ledger::meta_get(tx, key).ok().flatten();
        Ok((brief_line(&st, None, None), prev))
    })?;
    if prev.as_deref() == Some(line.as_str()) {
        return Ok(None);
    }
    let _ = l.write_quiet(|tx| crate::ledger::meta_put(tx, key, &line));
    Ok(Some(line))
}

/// The default table for people.
pub fn table(st: &Stats, since: Option<&str>, until: Option<&str>) -> String {
    let mut o = String::new();
    o.push_str(&format!("Period: {}\n", period_label(since, until)));
    o.push_str(&format!(
        "Rework: {}/{} ({}; answers to questions and instructions before the report, {}, are not counted)\n",
        st.rework(),
        st.reports(),
        pct(st.rework(), st.reports()),
        st.rework_answers()
    ));
    o.push_str(&format!(
        "Final: {} (reposts {}, rework after final {})\n",
        st.finals(),
        st.final_resent(),
        st.rework_after_final()
    ));
    o.push_str(&format!("Held: {}\n", st.held()));
    o.push_str(&format!("Questions to the banto: {}\n", st.questions()));
    o.push_str(&format!(
        "Approvals (answers with --approve): {} (delegation -)\n",
        st.approve()
    ));
    o.push_str(&format!(
        "Banto handoffs (handoff memos): {}\n",
        st.handoffs
    ));
    o.push_str("VERIFY: (phase: runs, run minutes, full test runs, not run for lack of a slot, wait minutes)\n");
    let others = st
        .verify
        .keys()
        .filter(|k| !VERIFY_SCOPES.contains(&k.as_str()));
    for scope in VERIFY_SCOPES
        .iter()
        .copied()
        .chain(others.map(String::as_str))
    {
        let Some(c) = st.verify.get(scope) else {
            continue;
        };
        o.push_str(&format!(
            "  {scope}: {} {} {} {} {}\n",
            c.runs,
            minutes(c.ms),
            c.full,
            c.busy,
            minutes(c.wait_ms)
        ));
    }
    if !st.tasks.is_empty() {
        o.push_str("\nBy task (job task: reports rework rate):\n");
        for ((job, task), t) in &st.tasks {
            o.push_str(&format!(
                "  {job} {task}: {} {} {}\n",
                t.reports,
                t.rework,
                pct(t.rework, t.reports)
            ));
        }
    }
    if !st.jobs.is_empty() {
        o.push_str("\nBy job (final reposts rework-after-final held questions approvals):\n");
        for (job, r) in &st.jobs {
            o.push_str(&format!(
                "  {job}: {} {} {} {} {} {}\n",
                r.finals,
                r.final_resent(),
                r.rework_after_final,
                r.held,
                r.questions,
                r.approve
            ));
        }
    }
    o
}

/// A turn is a cache miss only when the previous turn of its session had at least this many context tokens.
const CACHE_MIN_PREV_CTX: i64 = 20_000;
/// A turn is a cache miss when it read less than this share of the previous turn's context from the cache.
const CACHE_HIT_SHARE: f64 = 0.5;
/// The gap bounds of the miss buckets, in ms (under 5 minutes, 5 to 60 minutes, over 60 minutes).
const GAP_SHORT_MS: i64 = 5 * 60_000;
const GAP_LONG_MS: i64 = 60 * 60_000;
/// The price weight of a cache write (input = 1): one that lives 5 minutes and one that lives 1 hour.
const WEIGHT_WRITE_5M: f64 = 1.25;
const WEIGHT_WRITE_1H: f64 = 2.0;
/// How many tool calls before a miss are shown per role.
const CACHE_TOP_TOOLS: usize = 3;
/// The roles counted by `--cache`, in the order printed.
const CACHE_ROLES: [RoleKind; 4] = [
    RoleKind::Banto,
    RoleKind::Lead,
    RoleKind::Worker,
    RoleKind::Reviewer,
];

/// The cache counts of one role.
#[derive(Debug, Default, Clone)]
pub struct CacheCount {
    pub sessions: i64,
    pub not_found: i64,
    pub turns: i64,
    pub misses: i64,
    pub w: f64,
    pub gap_under_5m: i64,
    pub gap_5m_to_60m: i64,
    pub gap_over_60m: i64,
    /// the last tool call of the turn before a miss → misses
    pub tools: BTreeMap<String, i64>,
}

impl CacheCount {
    fn top_tools(&self) -> Vec<(&str, i64)> {
        let mut v: Vec<(&str, i64)> = self.tools.iter().map(|(k, n)| (k.as_str(), *n)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        v.truncate(CACHE_TOP_TOOLS);
        v
    }

    /// Counts the turns of one session whose answer is in [since, until).
    fn add_session(&mut self, turns: &[UsageTurn], since: i64, until: i64) {
        let mut prev: Option<&UsageTurn> = None;
        for t in turns {
            let p = prev.replace(t);
            if t.at < since || t.at >= until {
                continue;
            }
            self.turns += 1;
            let Some(p) = p else {
                continue;
            };
            let prev_ctx = p.input + p.cache_write + p.cache_read;
            if prev_ctx < CACHE_MIN_PREV_CTX
                || t.cache_read as f64 >= CACHE_HIT_SHARE * prev_ctx as f64
            {
                continue;
            }
            self.misses += 1;
            let weight = match t.write_ttl {
                CacheTtl::FiveMinutes => WEIGHT_WRITE_5M,
                CacheTtl::OneHour => WEIGHT_WRITE_1H,
            };
            self.w += t.cache_write as f64 * weight;
            let gap = t.request_at - p.at;
            if gap < GAP_SHORT_MS {
                self.gap_under_5m += 1;
            } else if gap <= GAP_LONG_MS {
                self.gap_5m_to_60m += 1;
            } else {
                self.gap_over_60m += 1;
            }
            if let Some(tool) = &p.last_tool {
                *self.tools.entry(tool.clone()).or_default() += 1;
            }
        }
    }
}

/// A session bnt recorded: its role, its work folder when known, and its job (None for the banto).
struct Session {
    role: RoleKind,
    cwd: Option<PathBuf>,
    job: Option<String>,
}

/// The sessions bnt recorded, by session_id. convs has the work folder; term_sessions has every session each terminal
/// has had. The ui role has no conversation of its own and is not counted.
fn recorded_sessions(conn: &Connection) -> Res<BTreeMap<String, Session>> {
    let mut m = BTreeMap::new();
    let mut q = conn.prepare("SELECT role, session_id, job FROM term_sessions")?;
    let rows = q.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })?;
    for row in rows {
        let (role, sid, job) = row?;
        if let Some(r) = Role::from_addr(&role) {
            let s = Session {
                role: r.kind(),
                cwd: None,
                job,
            };
            m.insert(sid, s);
        }
    }
    let mut q = conn.prepare("SELECT role, session_id, cwd, job FROM convs")?;
    let rows = q.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
        ))
    })?;
    for row in rows {
        let (role, sid, cwd, job) = row?;
        if let Some(r) = RoleKind::parse(&role) {
            let s = Session {
                role: r,
                cwd: Some(PathBuf::from(cwd)),
                job,
            };
            m.insert(sid, s);
        }
    }
    Ok(m)
}

/// Calls `f` with each recorded session (except the ui role) and its turns: None when its record is not found or bnt
/// cannot read its agent's usage. Reads the conversation records; writes nothing.
fn each_session(
    conn: &Connection,
    env: &Env,
    mut f: impl FnMut(&Session, Option<&[UsageTurn]>),
) -> Res<()> {
    let job_kind = Config::load(env).agent_kind(env)?;
    for (sid, s) in recorded_sessions(conn)? {
        let kind = match s.role {
            RoleKind::Banto => agent::BANTO,
            RoleKind::Lead | RoleKind::Worker | RoleKind::Reviewer => job_kind,
            RoleKind::Ui => continue,
        };
        let root = agent::projects_dir(kind, env)?;
        let turns = agent::transcript_of_session(kind, &root, s.cwd.as_deref(), &sid)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| agent::usage_turns(kind, &text));
        f(&s, turns.as_deref());
    }
    Ok(())
}

/// The cache counts per role (counted as the module doc says).
pub fn collect_cache(
    conn: &Connection,
    env: &Env,
    since: i64,
    until: i64,
) -> Res<BTreeMap<RoleKind, CacheCount>> {
    let mut out: BTreeMap<RoleKind, CacheCount> = BTreeMap::new();
    each_session(conn, env, |s, turns| {
        let c = out.entry(s.role).or_default();
        c.sessions += 1;
        match turns {
            Some(t) => c.add_session(t, since, until),
            None => c.not_found += 1,
        }
    })?;
    Ok(out)
}

fn cache_of(cache: &BTreeMap<RoleKind, CacheCount>, role: RoleKind) -> CacheCount {
    cache.get(&role).cloned().unwrap_or_default()
}

pub fn cache_json(
    conn: &Connection,
    cache: &BTreeMap<RoleKind, CacheCount>,
    since: Option<&str>,
    until: Option<&str>,
) -> Res<Value> {
    let mut m = jsonout::head(conn)?;
    let roles: serde_json::Map<String, Value> = CACHE_ROLES
        .iter()
        .map(|r| {
            let c = cache_of(cache, *r);
            let top: Vec<Value> = c
                .top_tools()
                .iter()
                .map(|(t, n)| json!({"tool": t, "misses": n}))
                .collect();
            (
                r.as_str().to_string(),
                json!({
                    "sessions": c.sessions,
                    "not_found": c.not_found,
                    "turns": c.turns,
                    "misses": c.misses,
                    "w": c.w,
                    "gap_under_5m": c.gap_under_5m,
                    "gap_5m_to_60m": c.gap_5m_to_60m,
                    "gap_over_60m": c.gap_over_60m,
                    "top_tools": top,
                }),
            )
        })
        .collect();
    m.insert("since".into(), json!(since));
    m.insert("until".into(), json!(until));
    m.insert("cache".into(), Value::Object(roles));
    Ok(Value::Object(m))
}

/// The `--cache` table for people.
pub fn cache_table(
    cache: &BTreeMap<RoleKind, CacheCount>,
    since: Option<&str>,
    until: Option<&str>,
) -> String {
    let mut o = String::new();
    o.push_str(&format!("Period: {}\n", period_label(since, until)));
    o.push_str("Prompt cache misses (role: sessions, not found, turns, misses, w, gap <5m, 5-60m, >60m; tools before misses):\n");
    for r in CACHE_ROLES {
        let c = cache_of(cache, r);
        let top: Vec<String> = c
            .top_tools()
            .iter()
            .map(|(t, n)| format!("{t} {n}"))
            .collect();
        o.push_str(&format!(
            "  {}: {} {} {} {} {:.0} {} {} {}; {}\n",
            r.as_str(),
            c.sessions,
            c.not_found,
            c.turns,
            c.misses,
            c.w,
            c.gap_under_5m,
            c.gap_5m_to_60m,
            c.gap_over_60m,
            if top.is_empty() {
                "-".to_string()
            } else {
                top.join(", ")
            }
        ));
    }
    o
}

/// The token sums of some turns.
#[derive(Debug, Default, Clone, Copy)]
pub struct TokenSum {
    pub input: i64,
    pub cache_write: i64,
    pub cache_read: i64,
    pub output: i64,
}

impl TokenSum {
    fn add(&mut self, t: &UsageTurn) {
        self.input += t.input;
        self.cache_write += t.cache_write;
        self.cache_read += t.cache_read;
        self.output += t.output;
    }

    pub fn total(&self) -> i64 {
        self.input + self.cache_write + self.cache_read + self.output
    }

    fn json(&self) -> serde_json::Map<String, Value> {
        [
            ("input", self.input),
            ("cache_write", self.cache_write),
            ("cache_read", self.cache_read),
            ("output", self.output),
            ("total", self.total()),
        ]
        .into_iter()
        .map(|(k, n)| (k.to_string(), json!(n)))
        .collect()
    }
}

/// The token counts of one role.
#[derive(Debug, Default, Clone)]
pub struct RoleTokens {
    pub sessions: i64,
    pub not_found: i64,
    /// the jobs with turns
    pub jobs: BTreeSet<String>,
    pub turns: i64,
    pub sum: TokenSum,
}

impl RoleTokens {
    /// The total per job (None without a job).
    fn per_job(&self) -> Option<f64> {
        (!self.jobs.is_empty()).then(|| self.sum.total() as f64 / self.jobs.len() as f64)
    }
}

/// The token counts of one period (or one side of a split).
#[derive(Debug, Default, Clone)]
pub struct Tokens {
    pub roles: BTreeMap<RoleKind, RoleTokens>,
    /// job → role → sums (the banto has no job)
    pub jobs: BTreeMap<String, BTreeMap<RoleKind, TokenSum>>,
}

impl Tokens {
    /// Counts the turns of one session whose answer is in [since, until).
    fn add_session(&mut self, s: &Session, turns: Option<&[UsageTurn]>, since: i64, until: i64) {
        let r = self.roles.entry(s.role).or_default();
        r.sessions += 1;
        let Some(turns) = turns else {
            r.not_found += 1;
            return;
        };
        for t in turns.iter().filter(|t| t.at >= since && t.at < until) {
            r.turns += 1;
            r.sum.add(t);
            if let Some(job) = &s.job {
                r.jobs.insert(job.clone());
                self.jobs
                    .entry(job.clone())
                    .or_default()
                    .entry(s.role)
                    .or_default()
                    .add(t);
            }
        }
    }

    fn role(&self, r: RoleKind) -> RoleTokens {
        self.roles.get(&r).cloned().unwrap_or_default()
    }

    fn roles_json(&self) -> serde_json::Map<String, Value> {
        CACHE_ROLES
            .iter()
            .map(|r| {
                let t = self.role(*r);
                let mut m = serde_json::Map::new();
                m.insert("sessions".into(), json!(t.sessions));
                m.insert("not_found".into(), json!(t.not_found));
                m.insert("jobs".into(), json!(t.jobs.len()));
                m.insert("turns".into(), json!(t.turns));
                m.extend(t.sum.json());
                m.insert("per_job".into(), json!(t.per_job()));
                (r.as_str().to_string(), Value::Object(m))
            })
            .collect()
    }

    fn jobs_json(&self) -> Vec<Value> {
        self.jobs
            .iter()
            .map(|(job, by)| {
                let mut m = serde_json::Map::new();
                m.insert("job".into(), json!(job));
                for r in JOB_ROLES {
                    let sum = by.get(&r).copied().unwrap_or_default();
                    m.insert(r.as_str().into(), Value::Object(sum.json()));
                }
                Value::Object(m)
            })
            .collect()
    }
}

/// The roles that have a job, in the order printed.
const JOB_ROLES: [RoleKind; 3] = [RoleKind::Lead, RoleKind::Worker, RoleKind::Reviewer];

/// Where `--split` divides the period: a turn whose answer is before `at` is before.
pub struct Split {
    /// as given on the command line
    pub when: String,
    pub at: i64,
}

/// The token counts of `--tokens`: the whole period, and its two sides when split.
pub struct TokenReport {
    pub all: Tokens,
    pub split: Option<(Split, Tokens, Tokens)>,
}

/// The token counts per role and job (counted as the module doc says).
pub fn collect_tokens(
    conn: &Connection,
    env: &Env,
    since: i64,
    until: i64,
    split: Option<Split>,
) -> Res<TokenReport> {
    let mut all = Tokens::default();
    let mut before = Tokens::default();
    let mut after = Tokens::default();
    each_session(conn, env, |s, turns| {
        all.add_session(s, turns, since, until);
        if let Some(sp) = &split {
            before.add_session(s, turns, since, sp.at.min(until));
            after.add_session(s, turns, sp.at.max(since), until);
        }
    })?;
    Ok(TokenReport {
        all,
        split: split.map(|sp| (sp, before, after)),
    })
}

/// The change of the per-job total from before to after, in percent (None when a side has no job).
fn change_pct(before: &RoleTokens, after: &RoleTokens) -> Option<f64> {
    let b = before.per_job().filter(|b| *b > 0.0)?;
    Some((after.per_job()? - b) / b * 100.0)
}

/// `YYYY-MM-DDTHH:MM:SS+HHMM` (the time of a release history line) to epoch ms.
fn parse_history_time(s: &str) -> Option<i64> {
    let (local, off) = s.split_at_checked(19)?;
    let num = |t: &str| -> Option<i64> {
        (!t.is_empty() && t.bytes().all(|c| c.is_ascii_digit()))
            .then(|| t.parse().ok())
            .flatten()
    };
    let b = local.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let sign = match off.get(..1)? {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    if off.len() != 5 {
        return None;
    }
    let off_min = num(&off[1..3])? * 60 + num(&off[3..5])?;
    let days = days_from_civil(num(&local[0..4])?, num(&local[5..7])?, num(&local[8..10])?);
    let secs = ((days * 24 + num(&local[11..13])?) * 60 + num(&local[14..16])?) * 60
        + num(&local[17..19])?;
    Some((secs - sign * off_min * 60) * 1000)
}

/// The time of the first `install` line with result `ok` for `version` in the release history text.
fn install_time(history: &str, version: &str) -> Option<i64> {
    history
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.split('\t').collect::<Vec<&str>>())
        .find(|f| f.len() >= 5 && f[1] == "install" && f[2] == version && f[4] == "ok")
        .and_then(|f| parse_history_time(f[0]))
}

/// `--split <when>`: a local date, a local date and time, or a version installed ok (from the release history).
fn parse_split(when: &str, env: &Env, usage: &str) -> Res<Split> {
    let at = crate::timefmt::parse_local(when).or_else(|| {
        let home = env.home().ok()?;
        let text = std::fs::read_to_string(home.join(RELEASES_REL).join(RELEASES_HISTORY)).ok()?;
        install_time(&text, when)
    });
    match at {
        Some(at) => Ok(Split {
            when: when.to_string(),
            at,
        }),
        None => Err(Fail::usage(
            format!(
                "--split must be YYYY-MM-DD, YYYY-MM-DDTHH:MM (local time) or a version with an install ok line in \
                 $HOME/{RELEASES_REL}/{RELEASES_HISTORY}: {when}"
            ),
            usage.to_string(),
        )),
    }
}

pub fn tokens_json(
    conn: &Connection,
    rep: &TokenReport,
    since: Option<&str>,
    until: Option<&str>,
) -> Res<Value> {
    let mut m = jsonout::head(conn)?;
    let mut t = match &rep.split {
        None => rep.all.roles_json(),
        Some((sp, before, after)) => {
            let change: serde_json::Map<String, Value> = CACHE_ROLES
                .iter()
                .map(|r| {
                    let c = change_pct(&before.role(*r), &after.role(*r));
                    (r.as_str().to_string(), json!(c))
                })
                .collect();
            let mut t = serde_json::Map::new();
            t.insert("split".into(), json!(sp.when));
            t.insert("split_at".into(), json!(sp.at));
            t.insert("before".into(), Value::Object(before.roles_json()));
            t.insert("after".into(), Value::Object(after.roles_json()));
            t.insert("change".into(), Value::Object(change));
            t
        }
    };
    t.insert("jobs".into(), Value::Array(rep.all.jobs_json()));
    m.insert("since".into(), json!(since));
    m.insert("until".into(), json!(until));
    m.insert("tokens".into(), Value::Object(t));
    Ok(Value::Object(m))
}

/// A token count grouped for reading: `950`, `1.2k`, `34k`, `1.2M`, `34M`.
fn short(n: f64) -> String {
    let a = n.abs();
    if a < 1_000.0 {
        format!("{n:.0}")
    } else if a < 10_000.0 {
        format!("{:.1}k", n / 1_000.0)
    } else if a < 1_000_000.0 {
        format!("{:.0}k", n / 1_000.0)
    } else if a < 10_000_000.0 {
        format!("{:.1}M", n / 1_000_000.0)
    } else {
        format!("{:.0}M", n / 1_000_000.0)
    }
}

fn short_i(n: i64) -> String {
    short(n as f64)
}

/// One role line: `jobs turns; input cache-write cache-read output, total`.
fn role_line(r: RoleKind, t: &RoleTokens) -> String {
    format!(
        "  {}: {} {}; {} {} {} {}, {}",
        r.as_str(),
        t.jobs.len(),
        t.turns,
        short_i(t.sum.input),
        short_i(t.sum.cache_write),
        short_i(t.sum.cache_read),
        short_i(t.sum.output),
        short_i(t.sum.total()),
    )
}

/// The `--tokens` table for people.
pub fn tokens_table(rep: &TokenReport, since: Option<&str>, until: Option<&str>) -> String {
    let mut o = String::new();
    o.push_str(&format!("Period: {}\n", period_label(since, until)));
    let sessions: Vec<String> = CACHE_ROLES
        .iter()
        .map(|r| {
            let t = rep.all.role(*r);
            format!("{} {} {}", r.as_str(), t.sessions, t.not_found)
        })
        .collect();
    o.push_str(&format!(
        "Sessions (role sessions not-found): {}\n",
        sessions.join(", ")
    ));
    const HEAD: &str = "role: jobs turns; input cache-write cache-read output, total";
    match &rep.split {
        None => {
            o.push_str(&format!("Tokens ({HEAD}):\n"));
            for r in CACHE_ROLES {
                o.push_str(&format!("{}\n", role_line(r, &rep.all.role(r))));
            }
            if !rep.all.jobs.is_empty() {
                o.push_str("\nBy job (job: lead worker reviewer totals):\n");
                for (job, by) in &rep.all.jobs {
                    let v: Vec<String> = JOB_ROLES
                        .iter()
                        .map(|r| short_i(by.get(r).copied().unwrap_or_default().total()))
                        .collect();
                    o.push_str(&format!("  {job}: {}\n", v.join(" ")));
                }
            }
        }
        Some((sp, before, after)) => {
            o.push_str(&format!(
                "Split at {} ({}); a turn answered before it is before\n",
                sp.when,
                crate::timefmt::local_minute(sp.at)
            ));
            for (name, side) in [("Before", before), ("After", after)] {
                o.push_str(&format!("{name} ({HEAD}; per job):\n"));
                for r in CACHE_ROLES {
                    let t = side.role(r);
                    let pj = t.per_job().map_or_else(|| "-".to_string(), short);
                    o.push_str(&format!("{}; {pj}\n", role_line(r, &t)));
                }
            }
            let ch: Vec<String> = CACHE_ROLES
                .iter()
                .map(|r| {
                    let c = change_pct(&before.role(*r), &after.role(*r));
                    let c = c.map_or_else(|| "-".to_string(), |c| format!("{c:+.0}%"));
                    format!("{} {c}", r.as_str())
                })
                .collect();
            o.push_str(&format!("Change of tokens per job: {}\n", ch.join(", ")));
        }
    }
    o
}

/// The usage line of `bnt-stats`
pub fn usage() -> String {
    format!(
        "{STATS_BIN} [--since YYYY-MM-DD] [--until YYYY-MM-DD] [--cache|--tokens [--split <when>]] [--json|--brief]"
    )
}

/// The entry of the `bnt-stats` bin. Returns the exit code (0, 2 for a usage error, 3 for no ledger or a schema
/// it cannot read). It does not flush undelivered message like `bnt` does (that writes the ledger)
pub fn main(args: &[String], env: &Env) -> u8 {
    install_panic_fix();
    match cmd_stats(args, env) {
        Ok(()) => 0,
        Err(f) => {
            jsonout::print_fail(&f);
            print_fail_as(STATS_BIN, &f);
            f.code.exit()
        }
    }
}

/// Opens the ledger read-only: SQLite refuses every write on this connection, and it never creates,
/// migrates or backs up. A missing ledger, a newer major, or an older minor that `bnt` has not migrated yet is
/// exit 3 (the queries assume the current schema)
fn open_read_only(env: &Env) -> Res<Ledger> {
    let root = env.state_root()?;
    let path = Ledger::db_path(&root);
    let fix = format!("run {BIN} status once (it creates or migrates the ledger)");
    if !path.is_file() {
        return Err(Fail::context(
            format!("no ledger at {}", path.display()),
            fix,
        ));
    }
    let conn = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let v: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key='schema_version'",
            [],
            |r| r.get(0),
        )
        .ok();
    let Some(v) = v else {
        return Err(Fail::context(
            format!("cannot read the schema_version of {}", path.display()),
            fix,
        ));
    };
    ledger::check_version(&v)?;
    if ledger::parse_version(&v) < ledger::parse_version(&ledger::schema_version()) {
        return Err(Fail::context(
            format!(
                "the ledger schema {v} is older than this {STATS_BIN} ({})",
                ledger::schema_version()
            ),
            fix,
        ));
    }
    Ok(Ledger {
        conn,
        root,
        space_guard: false,
    })
}

fn cmd_stats(rest: &[String], env: &Env) -> Res<()> {
    let usage = usage();
    let a = Args::parse(
        rest,
        &["since", "until", "split"],
        &["json", "brief", "cache", "tokens"],
        &usage,
    )?;
    no_args(&a.pos, &usage)?;
    if a.has("brief") && (a.has("json") || a.has("cache") || a.has("tokens")) {
        return Err(Fail::usage(
            "--brief cannot be used with --json, --cache or --tokens",
            usage,
        ));
    }
    if a.has("cache") && a.has("tokens") {
        return Err(Fail::usage(
            "--cache and --tokens cannot be used together",
            usage,
        ));
    }
    if a.val("split").is_some() && !a.has("tokens") {
        return Err(Fail::usage("--split needs --tokens", usage));
    }
    let split = a
        .val("split")
        .map(|w| parse_split(w, env, &usage))
        .transpose()?;
    let day = |k: &str| -> Res<Option<(String, i64)>> {
        match a.val(k) {
            None => Ok(None),
            Some(v) => parse_day(v)
                .map(|ms| Some((v.to_string(), ms)))
                .ok_or_else(|| {
                    Fail::usage(
                        format!("--{k} must be a YYYY-MM-DD date: {v}"),
                        usage.clone(),
                    )
                }),
        }
    };
    let since = day("since")?;
    let until = day("until")?;
    let (lo, hi) = (
        since.as_ref().map_or(i64::MIN, |x| x.1),
        until.as_ref().map_or(i64::MAX, |x| x.1),
    );
    if lo >= hi {
        return Err(Fail::usage(
            "make --until later than --since (the --until day is not included)",
            usage,
        ));
    }
    let (s, u) = (
        since.as_ref().map(|x| x.0.as_str()),
        until.as_ref().map(|x| x.0.as_str()),
    );
    let mut l = open_read_only(env)?;
    let out = l.read(|tx| {
        if a.has("tokens") {
            let rep = collect_tokens(tx, env, lo, hi, split)?;
            return Ok(if a.has("json") {
                format!("{}\n", tokens_json(tx, &rep, s, u)?)
            } else {
                tokens_table(&rep, s, u)
            });
        }
        if a.has("cache") {
            let cache = collect_cache(tx, env, lo, hi)?;
            return Ok(if a.has("json") {
                format!("{}\n", cache_json(tx, &cache, s, u)?)
            } else {
                cache_table(&cache, s, u)
            });
        }
        let st = collect(tx, lo, hi)?;
        Ok(if a.has("json") {
            format!("{}\n", json_of(tx, &st, s, u)?)
        } else if a.has("brief") {
            format!("{}\n", brief_line(&st, s, u))
        } else {
            table(&st, s, u)
        })
    })?;
    print!("{out}");
    Ok(())
}
