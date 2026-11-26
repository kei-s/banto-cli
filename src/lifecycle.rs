//! The life of a job: start, the first call, wait, finish, reopen and the close of a held job. The transitions caused by
//! reading messages are in `src/message.rs`.
//!
//! The transition functions run inside the `BEGIN IMMEDIATE` the caller opened, and the guard check and the transition
//! are not separated. What needs hc (whether a terminal is live, the terminal count for the concurrency) is checked
//! before the transaction and passed as an argument.
//!
//! The order of finish:
//! (1) check that nothing is unread and move to closing (one transaction)
//! (2) stop the terminals of the workers and reviewers
//! (3) count the unread again, post the info and move to done | held (one transaction)
//! (4) remove the worktrees and target of the ended tasks (`flow::finish_sweep`)
//! (5) close its own terminal (with `wal_checkpoint(TRUNCATE)` before)
//!
//! The ops table that an earlier version wrote at step (4) is neither written, read nor cleaned up now.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use crate::context::{Ctx, Role};
use crate::error::{Code, Fail, Res};
use crate::message::{self, NewMessage, Posted};
use crate::names::{self, BIN};
use crate::records::{self, Declare, JobFull, JobKind, JobState};
use crate::timefmt;

/// The name that means there is no project.
pub const NO_PROJECT: &str = "none";

/// Closed jobs: finished or held (no lead is behind them)
pub const CLOSED_STATES: &[JobState] = &[JobState::Done, JobState::Held];
/// Jobs that are finished or on their way there (the gate wait does not look at them)
pub const CLOSING_STATES: &[JobState] = &[JobState::Closing, JobState::Done];

/// `'a','b'` for an SQL `IN (...)` list.
pub fn sql_list(states: &[JobState]) -> String {
    states
        .iter()
        .map(|s| format!("'{s}'"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The "done" state name as a literal, for `concat!` in a `const` SQL fragment (keep equal to [`JobState::Done`])
macro_rules! done_lit {
    () => {
        "done"
    };
}
pub(crate) use done_lit;

/// `col NOT IN ('done','held')`
pub fn sql_not_closed(col: &str) -> String {
    format!("{col} NOT IN ({})", sql_list(CLOSED_STATES))
}

/// `col NOT IN ('closing','done')`
pub fn sql_not_closing(col: &str) -> String {
    format!("{col} NOT IN ({})", sql_list(CLOSING_STATES))
}

/// The lead concurrency count both `bnt start` and the free-slot wake use: hc's live lead terminals and, for each
/// job in `awaiting_final`, whether its terminal is live (unknown counts as live: never an undercount)
pub struct LeadProbe {
    pub live_terms: u32,
    pub final_live: HashMap<String, bool>,
}

/// Ask hc (before the transaction) for the live lead terminals and the awaiting_final terminals. `Err` when hc
/// does not answer or the ledger cannot be read
pub fn probe_leads(l: &mut crate::ledger::Ledger, hc_path: &std::path::Path) -> Res<LeadProbe> {
    let live = crate::hc::live_with_label(hc_path, &format!("{}=lead", names::label("role")))?;
    let finals = l.read(|tx| records::jobs_in(tx, &[JobState::AwaitingFinal]))?;
    let mut final_live = HashMap::new();
    for r in finals {
        let up = crate::hc::is_live(hc_path, &r.short) == Some(true);
        final_live.insert(r.short, up);
    }
    Ok(LeadProbe {
        live_terms: crate::num::count_u32(live.len()),
        final_live,
    })
}

/// The running count `bnt start` checks against the limit (the wake uses it too, so "woke for a free slot" and
/// "start says exit 12" cannot drift apart)
pub fn running_count(l: &mut crate::ledger::Ledger, p: &LeadProbe) -> Res<u32> {
    let new_root = l.read(|tx| count_new_root(tx, &p.final_live))?;
    Ok(Gate {
        limit: 0,
        new_root,
        live_terms: p.live_terms,
    }
    .running())
}

// ---------------------------------------------------------------- T1 start

/// The arguments of start (after the caller checked the types).
#[derive(Debug, Clone)]
pub struct StartSpec {
    pub kind: JobKind,
    pub repo: Option<String>,
    pub short: String,
    pub theme: String,
    pub project: String,
    pub model: String,
    pub base: Option<String>,
    pub wait_ok: bool,
    pub declare: Option<Declare>,
    /// what the job may use: MCP (`--mcp`: the lead, workers and reviewers start without `--strict-mcp-config`, and
    /// pretool lets mcp__* through), the web (`--web`: the lead starts with WebSearch and WebFetch, workers and reviewers
    /// with WebFetch) and making things (`--artifact`: only the lead starts with the Artifact and Claude Docs tools)
    pub allow: crate::records::Allow,
    /// how to undo (`--rollback`; required for machine and external, checked by the caller); kept in events
    /// [`names::ROLLBACK_EVENT`]
    pub rollback: Option<String>,
    /// where the lead starts (`--surface`, after the caller resolved it up to `[launch] surface`); kept in jobs.surface
    pub surface: String,
    pub body: String,
}

/// The concurrency count (for display).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gate {
    pub limit: u32,
    /// the jobs running under the new root
    pub new_root: u32,
    /// the live lead terminals in hc (`banto.role=lead`)
    pub live_terms: u32,
}

impl Gate {
    /// The count to use: the larger of the ledger count and the terminal count, so that a drift between the reading rules
    /// never undercounts.
    pub fn running(&self) -> u32 {
        self.new_root.max(self.live_terms)
    }

    pub fn line(&self) -> String {
        format!(
            "Running: {}/{} (jobs in the state root: {}, live lead terminals: {})",
            self.running(),
            self.limit,
            self.new_root,
            self.live_terms
        )
    }
}

/// Counts the jobs running under the new root (`final_live` maps the lead names of jobs waiting for final to whether
/// their terminal is live).
pub fn count_new_root(conn: &Connection, final_live: &HashMap<String, bool>) -> Res<u32> {
    let jobs = records::jobs_in(
        conn,
        &[
            JobState::Starting,
            JobState::Active,
            JobState::Closing,
            JobState::AwaitingFinal,
        ],
    )?;
    Ok(crate::num::count_u32(
        jobs.iter()
            .filter(|r| {
                r.state != JobState::AwaitingFinal || final_live.get(&r.short) != Some(&true)
            })
            .count(),
    ))
}

#[derive(Debug, Clone)]
pub struct StartOut {
    pub message: i64,
    pub gate: Gate,
    /// the overlaps of declarations that were told and let through (paths of kind repo with kind repo)
    pub overlaps: Vec<records::Overlap>,
    /// for a start of machine or external, the jobs not ended in another repo (told and let through)
    pub parallel: Vec<Parallel>,
}

/// A job that runs at the same time in another repo (the start of machine or external tells about it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parallel {
    pub name: String,
    pub kind: JobKind,
    pub repo: Option<String>,
}

/// The other jobs not ended whose repo (the declared repo, else the job's repo) differs from `repo`.
pub fn other_repo_jobs(conn: &Connection, me: &str, repo: Option<&str>) -> Res<Vec<Parallel>> {
    let mut stmt = conn.prepare(
        "SELECT r.name, r.kind, COALESCE(d.repo, r.repo) FROM jobs r
           LEFT JOIN declares d ON d.job=r.name
         WHERE r.name<>?1 AND r.state<>'done' ORDER BY r.name",
    )?;
    let rows = stmt
        .query_map(params![me], |r| {
            Ok(Parallel {
                name: r.get(0)?,
                kind: r.get(1)?,
                repo: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter(|p| p.repo.as_deref() != repo)
        .collect())
}

/// The notice of parallel jobs (one line per job, and a last line saying that it does not stop).
pub fn parallel_notice(p: &[Parallel]) -> Vec<String> {
    if p.is_empty() {
        return Vec::new();
    }
    let mut v: Vec<String> = p
        .iter()
        .map(|x| {
            format!(
                "In parallel: job {} (kind {}, repo {})",
                x.name,
                x.kind,
                x.repo.as_deref().unwrap_or("-")
            )
        })
        .collect();
    v.push(
        "Started anyway (jobs in other repos only get a notice; the banto decides whether to run them one after another)"
            .to_string(),
    );
    v
}

/// Start (none → starting). The concurrency, overlapping declarations (exit 12), the same short (exit 2). Writes the job,
/// its first message, the declaration and the lead's terminal and bind.
#[allow(clippy::too_many_arguments)]
pub fn start_tx(
    conn: &Connection,
    ctx: &Ctx,
    spec: &StartSpec,
    name: &str,
    bind: &str,
    final_live: &HashMap<String, bool>,
    mut gate: Gate,
) -> Res<StartOut> {
    let role = ctx.require_role(&[crate::context::RoleKind::Banto], &format!("{BIN} start"))?;
    let actor = role.addr();
    let same: Option<String> = conn
        .query_row(
            "SELECT name FROM jobs WHERE short=?1 AND state<>'done'",
            params![spec.short],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(other) = same {
        return Err(Fail::usage(
            format!("short name {} is used by job {other}", spec.short),
            "use another short name (names of finished jobs can be reused)",
        ));
    }
    if records::get_job_full(conn, name)?.is_some() {
        return Err(Fail::usage(
            format!("job {name} is already in the ledger"),
            "change the theme (the same theme cannot be used twice on one day)",
        ));
    }
    gate.new_root = count_new_root(conn, final_live)?;
    if gate.running() >= gate.limit {
        return Err(Fail::new(
            Code::Gate,
            format!("the limit of running jobs is reached: {}", gate.line()),
            format!(
                "wait for a running job to finish (check with {BIN} status). {} changes the limit",
                names::env_var("MAX_LEADS")
            ),
        ));
    }
    // check even without a declaration (machine and external run one at a time)
    let probe = spec.declare.clone().map(|mut d| {
        if d.repo.is_none() {
            d.repo = spec.repo.clone();
        }
        d
    });
    let overlaps = records::check_declare(
        conn,
        name,
        spec.kind,
        &probe.clone().unwrap_or_else(|| Declare {
            repo: spec.repo.clone(),
            ..Declare::default()
        }),
    )?;
    let now = timefmt::now_ms();
    let branch = match spec.kind {
        JobKind::Repo | JobKind::Machine => Some(format!("{}{}", names::BRANCH_PREFIX, spec.theme)),
        JobKind::Scratch | JobKind::External => None,
    };
    let base = match spec.kind {
        JobKind::Repo | JobKind::Machine => {
            Some(spec.base.clone().unwrap_or_else(|| match &spec.repo {
                Some(repo) => crate::ext::git::default_base(std::path::Path::new(repo)),
                None => crate::limits::BASE_DEFAULT.into(),
            }))
        }
        JobKind::Scratch | JobKind::External => None,
    };
    conn.execute(
        "INSERT INTO jobs(name, short, theme, project, kind, repo, branch, base, model, state, note, wait_ok, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'starting', '', ?10, ?11)",
        params![
            name,
            spec.short,
            spec.theme,
            spec.project,
            spec.kind,
            spec.repo,
            branch,
            base,
            spec.model,
            spec.wait_ok as i64,
            now
        ],
    )?;
    message::event(
        conn,
        Some(name),
        &actor,
        "transition",
        &json!({"from": null, "to": JobState::Starting, "rule": "T1", "gate": gate.line()}),
    )?;
    if let Some(d) = &probe {
        records::put_declare(conn, name, d, &actor)?;
    }
    if spec.allow.mcp {
        records::put_allowed(conn, name, &actor, records::JobFlag::Mcp)?;
    }
    if spec.allow.web {
        records::put_allowed(conn, name, &actor, records::JobFlag::Web)?;
    }
    if spec.allow.artifact {
        records::put_allowed(conn, name, &actor, records::JobFlag::Artifact)?;
    }
    records::put_surface(conn, name, &spec.surface)?;
    if let Some(text) = &spec.rollback {
        records::put_rollback(conn, name, text, &actor)?;
    }
    // machine and external tell about jobs in other repos running at the same time and let it through (an overlap in the
    // same repo is exit 12 or a notice from check_declare above)
    let parallel = if matches!(spec.kind, JobKind::Machine | JobKind::External) {
        let mine = probe
            .as_ref()
            .and_then(|d| d.repo.clone())
            .or_else(|| spec.repo.clone());
        other_repo_jobs(conn, name, mine.as_deref())?
    } else {
        Vec::new()
    };
    let posted = message::insert_message(
        conn,
        &NewMessage {
            job: name,
            kind: crate::message::MessageKind::Request,
            sender: &actor,
            recipient: "lead",
            ref_: None,
            body: &spec.body,
            decisions: None,
            approve: None,
            wait_ok: spec.wait_ok,
            dedup: false,
        },
        now,
    )?;
    crate::context::register_term(conn, &spec.short, name, &Role::Lead, bind)?;
    Ok(StartOut {
        message: posted.id(),
        gate,
        overlaps,
        parallel,
    })
}

// ---------------------------------------------------------------- T2

/// starting → active on any bnt call of the lead (only with a bound session). True when it moved.
pub fn touch_t2(conn: &Connection, ctx: &Ctx) -> Res<bool> {
    if ctx.role != Some(Role::Lead) || ctx.require_writer().is_err() {
        return Ok(false);
    }
    t2(conn, ctx.job_name()?, "lead")
}

/// Writes the move to active (only while starting; true when it moved): the lead's first call.
pub fn t2(conn: &Connection, job: &str, actor: &str) -> Res<bool> {
    let r = records::must_job_full(conn, job)?;
    if r.state != JobState::Starting {
        return Ok(false);
    }
    let first: Option<String> = conn
        .query_row(
            "SELECT body FROM messages WHERE job=?1 AND kind='request' ORDER BY id LIMIT 1",
            params![job],
            |x| x.get(0),
        )
        .optional()?;
    let note = first
        .map(|b| records::first_line(&b, message::NOTE_CHARS))
        .unwrap_or_default();
    message::transition_note(conn, job, JobState::Active, actor, "T2", Some(&note))?;
    Ok(true)
}

// ---------------------------------------------------------------- finish

/// The route of finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Done,
    Hold,
    Wait,
}

impl Route {
    pub fn parse(s: &str) -> Option<Route> {
        Some(match s {
            "終了" | "done" => Route::Done,
            "保留" | "hold" => Route::Hold,
            "待機" | "wait" => Route::Wait,
            _ => return None,
        })
    }

    /// The state after closing.
    pub fn closed_state(self) -> JobState {
        match self {
            Route::Done => JobState::Done,
            Route::Hold => JobState::Held,
            Route::Wait => JobState::Waiting,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Route::Done => "done",
            Route::Hold => "hold",
            Route::Wait => "wait",
        }
    }
}

/// The result of the job (`--result`). `jobs.result` in the ledger holds the English word ([`Outcome::word`]); the
/// `outcome` and `result` of the JSON and the display use it too ([`Outcome::label`]). The old Japanese words are read as
/// input ([`Outcome::ja`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Failure,
    Abort,
}

impl Outcome {
    pub const ALL: [Outcome; 3] = [Outcome::Success, Outcome::Failure, Outcome::Abort];

    /// The English word for machines (`jobs.result` in the ledger, `outcome` of the JSON; `--result` takes it too).
    pub const fn word(self) -> &'static str {
        match self {
            Outcome::Success => "success",
            Outcome::Failure => "failure",
            Outcome::Abort => "abort",
        }
    }

    /// The word shown (the `result` of events, message texts); the same as [`Outcome::word`].
    pub const fn label(self) -> &'static str {
        self.word()
    }

    /// The old Japanese word (read as input, and as the value in a ledger before its migration and in old events).
    pub const fn ja(self) -> &'static str {
        match self {
            Outcome::Success => "成功",
            Outcome::Failure => "失敗",
            Outcome::Abort => "中止",
        }
    }

    /// From the English word or the old Japanese word.
    pub fn parse(s: &str) -> Option<Outcome> {
        Outcome::ALL
            .into_iter()
            .find(|o| s == o.word() || s == o.ja())
    }
}

/// From the value of `jobs.result` in the ledger (the English value; the Japanese value from before the migration is read
/// too). It is shown with [`Outcome::label`].
pub fn stored_outcome(v: Option<&str>) -> Option<Outcome> {
    v.and_then(Outcome::parse)
}

/// The value of `jobs.result` in the ledger as the word shown (a value it cannot read stays as it is).
pub fn result_label(v: &str) -> &str {
    Outcome::parse(v).map(Outcome::label).unwrap_or(v)
}

/// The unread messages to the lead (ID and kind).
pub fn unread_ids(conn: &Connection, job: &str) -> Res<Vec<(i64, message::MessageKind)>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT id, kind FROM messages m WHERE job=?1 AND recipient='lead' AND {} ORDER BY id",
        message::UNREAD_WHERE
    ))?;
    let rows = stmt
        .query_map(params![job], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn list_ids(ids: &[(i64, crate::message::MessageKind)]) -> String {
    ids.iter()
        .map(|(i, k)| format!("{k} {i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn unread_fail(ids: &[(i64, crate::message::MessageKind)], again: bool) -> Fail {
    let msg = if again {
        format!(
            "message came while closing: {} unread ({}). The job stays closing",
            ids.len(),
            list_ids(ids)
        )
    } else {
        format!(
            "the lead has {} unread messages ({})",
            ids.len(),
            list_ids(ids)
        )
    };
    Fail::new(
        Code::Guard,
        msg,
        format!(
            "{} unread: read them with {BIN} inbox, then run {BIN} finish again",
            ids.len()
        ),
    )
}

fn lead_job<'a>(ctx: &'a Ctx, what: &str) -> Res<&'a str> {
    ctx.require_role(&[crate::context::RoleKind::Lead], what)?;
    ctx.job_name()
}

/// active → waiting, with wait_ok and nothing unread. Posts the info and lowers wait_ok (it is used up in one wait).
pub fn finish_wait(conn: &Connection, ctx: &Ctx, body: &str) -> Res<Posted> {
    let job = lead_job(ctx, &format!("{BIN} finish wait"))?;
    let r = records::must_job_full(conn, job)?;
    match r.state {
        JobState::Active => {}
        JobState::Waiting => {
            return Err(Fail::new(
                Code::Already,
                "already waiting",
                "nothing to do (wait for a request from the banto)",
            ));
        }
        s @ (JobState::Starting
        | JobState::AwaitingFinal
        | JobState::Closing
        | JobState::Held
        | JobState::Done) => {
            return Err(Fail::new(
                Code::Transition,
                format!("the job is {}", s.label()),
                "only an active job can wait. In this state: bnt inbox, bnt post question",
            ));
        }
    }
    if !r.wait_ok {
        return Err(Fail::new(
            Code::Guard,
            "no wait instruction (no start, request or answer with --wait-ok since the last wait)",
            "no wait instruction. Ask the banto with a question before closing",
        ));
    }
    let ids = unread_ids(conn, job)?;
    if !ids.is_empty() {
        return Err(unread_fail(&ids, false));
    }
    let body = if body.trim().is_empty() {
        "(no body)"
    } else {
        body
    };
    let posted = post_info(conn, job, body)?;
    message::transition_note(
        conn,
        job,
        JobState::Waiting,
        "lead",
        "T5",
        Some(&records::first_line(body, message::NOTE_CHARS)),
    )?;
    // the permission is used up by this one wait (the next wait needs a new --wait-ok)
    conn.execute("UPDATE jobs SET wait_ok=0 WHERE name=?1", params![job])?;
    Ok(posted)
}

/// The info of finish (wait, done, hold) to the banto. Each of them wakes the banto ([`message::wakes_banto`]), so the
/// `--wake` mark is set in the same transaction as the post (a caller cannot forget it).
fn post_info(conn: &Connection, job: &str, body: &str) -> Res<Posted> {
    let posted = message::insert_message(
        conn,
        &NewMessage {
            job,
            kind: crate::message::MessageKind::Info,
            sender: "lead",
            recipient: "banto",
            ref_: None,
            body,
            decisions: None,
            approve: None,
            wait_ok: false,
            dedup: true,
        },
        timefmt::now_ms(),
    )?;
    message::put_mark(
        conn,
        job,
        &Role::Lead.addr(),
        posted.id(),
        message::Mark::Wake,
    )?;
    Ok(posted)
}

/// The result of step (1) of finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Begin {
    /// it entered closing (again: it was closing already, a rerun)
    Closing { again: bool },
    /// already closed (held, done)
    Closed { state: JobState },
}

/// Step (1): active | awaiting_final | waiting → closing, with nothing unread (reports too). When closing, a rerun.
pub fn finish_begin(conn: &Connection, ctx: &Ctx, route: Route, result: &str) -> Res<Begin> {
    let job = lead_job(ctx, &format!("{BIN} finish"))?;
    let r = records::must_job_full(conn, job)?;
    match r.state {
        JobState::Active | JobState::AwaitingFinal | JobState::Waiting => {}
        JobState::Closing => {
            // even when the route or the result differs from last time, go on from the ops (the exception to "other arguments
            // are exit 4" of the transition key)
            message::event(
                conn,
                Some(job),
                "lead",
                "note",
                &json!({"op": "finish-again", "route": route.label(), "result": result}),
            )?;
            return Ok(Begin::Closing { again: true });
        }
        JobState::Held | JobState::Done => {
            return Ok(Begin::Closed { state: r.state });
        }
        JobState::Starting => {
            return Err(Fail::new(
                Code::Transition,
                format!("the job is {}", r.state.label()),
                format!("in this state: {BIN} inbox (read the first request)"),
            ));
        }
    }
    let ids = unread_ids(conn, job)?;
    if !ids.is_empty() {
        return Err(unread_fail(&ids, false));
    }
    message::transition_note(conn, job, JobState::Closing, "lead", "T7", Some("closing"))?;
    message::event(
        conn,
        Some(job),
        "lead",
        "note",
        &json!({"op": "finish", "route": route.label(), "result": result}),
    )?;
    Ok(Begin::Closing { again: false })
}

/// Step (3): closing → done | held. Counts the unread again (more than before: stays closing with exit 5) and posts the
/// info (one transaction). For done with success, also closes the open backlog items tied to the queue item this job
/// started from. Returns the ID of the posted info and the IDs of the closed backlog items.
pub fn finish_close(
    conn: &Connection,
    ctx: &Ctx,
    route: Route,
    result: &str,
    body: &str,
) -> Res<(i64, Vec<i64>)> {
    let job = lead_job(ctx, &format!("{BIN} finish"))?;
    let r = records::must_job_full(conn, job)?;
    if r.state != JobState::Closing {
        return Err(Fail::new(
            Code::Transition,
            format!("the job is {} (not closing)", r.state.label()),
            format!("run {BIN} finish again"),
        ));
    }
    let ids = unread_ids(conn, job)?;
    if !ids.is_empty() {
        return Err(unread_fail(&ids, true));
    }
    let body = if body.trim().is_empty() {
        "(no body)"
    } else {
        body
    };
    let info = format!("{} ({result})\n\n{body}", route.label());
    let posted = post_info(conn, job, &info)?;
    let line = records::first_line(body, message::NOTE_CHARS);
    let outcome = Outcome::parse(result).ok_or_else(|| {
        Fail::usage(
            format!("--result {result} is not allowed"),
            format!("{BIN} help finish"),
        )
    })?;
    let closed = close_state(conn, job, route, outcome, "lead", "T8", &line)?;
    Ok((posted.id(), closed))
}

/// Moves to the closed state (done | held) and writes the result and the closing time. For done with success, closes the
/// tied open backlog items. Shared by finish and the close of a held job, so that their end states cannot differ.
fn close_state(
    conn: &Connection,
    job: &str,
    route: Route,
    result: Outcome,
    actor: &str,
    rule: &str,
    line: &str,
) -> Res<Vec<i64>> {
    message::transition_note(conn, job, route.closed_state(), actor, rule, Some(line))?;
    conn.execute(
        "UPDATE jobs SET result=?1, closed_at=?2 WHERE name=?3",
        params![result.word(), timefmt::now_ms(), job],
    )?;
    if route == Route::Done && result == Outcome::Success {
        crate::backlog::close_for_finished(conn, job)
    } else {
        Ok(Vec::new())
    }
}

/// The result close may give (only abort: a held job is one its lead left without results).
pub const CLOSE_RESULT: Outcome = Outcome::Abort;

/// held → done: the banto closes a held job with abort without starting its lead. The end state is the same as finish
/// done --result abort ([`close_state`]), and the reason goes in the events note (op=close). No info goes to the banto
/// (the banto runs it). Returns the closed job's name.
pub fn close_held_tx(conn: &Connection, ctx: &Ctx, target: &str, reason: &str) -> Res<String> {
    let role = ctx.require_role(&[crate::context::RoleKind::Banto], &format!("{BIN} close"))?;
    let actor = role.addr();
    let r = message::resolve_job(conn, target)?;
    let job = records::must_job_full(conn, &r.name)?;
    match job.state {
        JobState::Held => {}
        JobState::Done => {
            return Err(Fail::new(
                Code::Already,
                format!("job {} is already done", job.name),
                "nothing to do",
            ));
        }
        JobState::Starting | JobState::Active | JobState::AwaitingFinal | JobState::Waiting => {
            return Err(Fail::new(
                Code::Transition,
                format!("job {} is {} (not held)", job.name, job.state.label()),
                format!(
                    "close is for held jobs only. To stop a running job, have the lead stop it with {BIN} post stop {}",
                    job.name
                ),
            ));
        }
        JobState::Closing => {
            return Err(Fail::new(
                Code::Transition,
                format!("job {} is {} (not held)", job.name, job.state.label()),
                format!("close is for held jobs only. Check with {BIN} status"),
            ));
        }
    }
    message::event(
        conn,
        Some(&job.name),
        &actor,
        "note",
        &json!({"op": "close", "route": Route::Done.label(), "result": CLOSE_RESULT.label(), "reason": reason}),
    )?;
    let line = records::first_line(reason, message::NOTE_CHARS);
    close_state(
        conn,
        &job.name,
        Route::Done,
        CLOSE_RESULT,
        &actor,
        "T13",
        &line,
    )?;
    Ok(job.name)
}

/// The transition that reopen made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reopened {
    /// held → active
    T9,
    /// down (starting | active | awaiting_final | waiting) → active
    T10,
    /// down while closing → closing (the rest of finish is passed as a job)
    T11,
}

#[derive(Debug, Clone)]
pub struct ReopenOut {
    pub rule: Reopened,
    pub job: JobFull,
    /// the unread messages passed at start (with the posted message)
    pub unread: Vec<(i64, message::MessageKind)>,
    pub posted: Option<i64>,
    /// overlaps of declarations with jobs that started while it was held (told, not stopped)
    pub overlaps: Vec<records::Overlap>,
}

/// Reopen. `live` is whether the lead's terminal is live (None when hc does not answer: exit 13).
pub fn reopen_tx(
    conn: &Connection,
    ctx: &Ctx,
    target: &str,
    live: Option<bool>,
    body: Option<&str>,
    bind: &str,
) -> Res<ReopenOut> {
    let role = ctx.require_role(&[crate::context::RoleKind::Banto], &format!("{BIN} reopen"))?;
    let actor = role.addr();
    let r = message::resolve_job(conn, target)?;
    let job = records::must_job_full(conn, &r.name)?;
    if job.state == JobState::Done {
        return Err(Fail::new(
            Code::Closed,
            format!("job {} is done", job.name),
            format!("start a new lead ({BIN} start)"),
        ));
    }
    let term = records::lead_term(conn, &job.name)?.unwrap_or_else(|| job.short.clone());
    match live {
        Some(true) => {
            return Err(Fail::new(
                Code::Transition,
                format!("lead terminal {term} is live ({})", job.state.label()),
                format!(
                    "no need to reopen. If it is waiting or awaiting final, send with {BIN} post request {}",
                    job.name
                ),
            ));
        }
        None => {
            return Err(Fail::new(
                Code::External,
                format!("cannot tell whether lead terminal {term} is live (hc does not answer)"),
                format!("{}, then run {BIN} reopen again", crate::hc::FIX_RUNNING),
            ));
        }
        Some(false) => {}
    }
    let rule = match job.state {
        JobState::Held => Reopened::T9,
        JobState::Starting | JobState::Active | JobState::AwaitingFinal | JobState::Waiting => {
            Reopened::T10
        }
        JobState::Closing => Reopened::T11,
        JobState::Done => {
            return Err(Fail::new(
                Code::Transition,
                format!("the job is {}", job.state.label()),
                format!("check with {BIN} status"),
            ));
        }
    };
    match rule {
        Reopened::T9 | Reopened::T10 => {
            let name = if rule == Reopened::T9 { "T9" } else { "T10" };
            message::transition_note(
                conn,
                &job.name,
                JobState::Active,
                &actor,
                name,
                Some("reopened"),
            )?;
            conn.execute(
                "UPDATE jobs SET closed_at=NULL WHERE name=?1",
                params![job.name],
            )?;
        }
        Reopened::T11 => {
            message::event(
                conn,
                Some(&job.name),
                &actor,
                "transition",
                &json!({"from": JobState::Closing, "to": JobState::Closing, "rule": "T11"}),
            )?;
        }
    }
    let posted = match body.filter(|b| !b.trim().is_empty()) {
        Some(b) => Some(
            message::insert_message(
                conn,
                &NewMessage {
                    job: &job.name,
                    kind: crate::message::MessageKind::Request,
                    sender: &actor,
                    recipient: "lead",
                    ref_: None,
                    body: b,
                    decisions: None,
                    approve: None,
                    wait_ok: false,
                    dedup: true,
                },
                timefmt::now_ms(),
            )?
            .id(),
        ),
        None => None,
    };
    crate::context::register_term(conn, &term, &job.name, &Role::Lead, bind)?;
    let unread = unread_ids(conn, &job.name)?;
    // while held, its declaration did not count; tell about the jobs that started meanwhile with an overlapping
    // declaration (do not stop)
    let overlaps = if rule == Reopened::T9 {
        let d = records::get_declare(conn, &job.name)?.unwrap_or_else(|| records::Declare {
            repo: job.repo.clone(),
            ..Default::default()
        });
        records::declare_overlaps(conn, &job.name, job.kind, &d)?
    } else {
        Vec::new()
    };
    let job = records::must_job_full(conn, &job.name)?;
    Ok(ReopenOut {
        rule,
        job,
        unread,
        posted,
        overlaps,
    })
}

/// The overlap notice of a reopen from held (one line per job, and a last line on how to resolve it).
pub fn reopen_overlap_notice(o: &[records::Overlap]) -> Vec<String> {
    if o.is_empty() {
        return Vec::new();
    }
    let mut v: Vec<String> = o
        .iter()
        .map(|x| {
            format!(
                "Overlap: job {} on {} (their declaration: {}; started while this one was held)",
                x.other, x.mine, x.theirs
            )
        })
        .collect();
    v.push(format!(
        "Reopened anyway. Remove the declaration with {BIN} declare --replace, or wait for the other job to finish and run one after another"
    ));
    v
}

/// What is added to the start text of a reopen (the unread messages are passed).
pub fn reopen_extra(o: &ReopenOut) -> String {
    let mut s = String::from("Reopened.");
    if o.rule == Reopened::T11 {
        s.push_str(&format!(
            " The terminal went down while closing. Read the unread messages, then run {BIN} finish again."
        ));
    }
    if o.unread.is_empty() {
        s.push_str(" No unread messages.");
    } else {
        s.push_str(&format!(
            " Unread: {}. Read it with {BIN} inbox.",
            list_ids(&o.unread)
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_words() {
        assert_eq!(Route::parse("終了"), Some(Route::Done));
        assert_eq!(Route::parse("hold"), Some(Route::Hold));
        assert_eq!(Route::parse("待機"), Some(Route::Wait));
        assert_eq!(Route::parse("x"), None);
        assert_eq!(Outcome::parse("success"), Some(Outcome::Success));
        assert_eq!(Outcome::parse("中止"), Some(Outcome::Abort));
        assert_eq!(Outcome::parse("x"), None);
    }

    #[test]
    fn gate_uses_larger() {
        let g = Gate {
            limit: 4,
            new_root: 1,
            live_terms: 3,
        };
        assert_eq!(g.running(), 3);
    }
}
