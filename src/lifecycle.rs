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

use std::path::{Path, PathBuf};

use crate::context::{self, Ctx, JobTerm, Role};
use crate::env::Env;
use crate::error::{Code, Fail, Reason, Res};
use crate::flow::Unfinished;
use crate::hc;
use crate::jobstate::{self, Columns, End, JobEvent, Refusal, Rule, Transition};
use crate::launch::{self, Launch};
use crate::ledger::Ledger;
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
    let finals = l.read(|tx| {
        records::jobs_in(tx, &[JobState::AwaitingFinal])?
            .into_iter()
            .map(|r| {
                let term = crate::context::job_term(tx, &r.name, &r.short, JobTerm::Lead)?;
                Ok((r.short, term))
            })
            .collect::<Res<Vec<_>>>()
    })?;
    let mut final_live = HashMap::new();
    for (short, term) in finals {
        let up = crate::hc::is_live(hc_path, &term) == Some(true);
        final_live.insert(short, up);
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
    /// `--branch`: the integration branch (None: `<theme>`)
    pub branch: Option<crate::startargs::BranchName>,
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
    /// the warning when the base without `--base` fell back because origin/HEAD is stale
    pub base_warning: Option<String>,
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

/// The integration branch of a new job of kind repo or machine: `--branch`, else `<theme>`. The ledger row (jobs.branch)
/// is how bnt knows the branch is the job's own, so a name another job not done holds in the same repo is refused (exit 2),
/// and so is a name (`--branch` or the theme) equal to the base or a branch every job guards. A name that is already a
/// local branch of the repo is refused too: the job would take over commits that are not its own (a branch of the user,
/// or of a job done before).
fn integration_branch(conn: &Connection, spec: &StartSpec, base: &str) -> Res<String> {
    let branch = match &spec.branch {
        Some(b) => b.as_str().to_string(),
        None => crate::startargs::BranchName::parse(&spec.theme)
            .map_err(|why| {
                Fail::usage(
                    format!("theme {} is not a valid branch name: {why}", spec.theme),
                    "choose a theme that is a valid branch name (not starting with '-'), or give --branch <name>",
                )
            })?
            .as_str()
            .to_string(),
    };
    if branch == base || crate::pretool::MAIN_BRANCHES.contains(&branch.as_str()) {
        return Err(Fail::usage(
            format!("branch {branch} is the base or a main branch, not an integration branch"),
            match &spec.branch {
                Some(_) => format!(
                    "give another name to --branch, or leave it out for {}",
                    spec.theme
                ),
                None => "choose another theme, or give --branch <name>".to_string(),
            },
        ));
    }
    let holder: Option<String> = conn
        .query_row(
            "SELECT name FROM jobs WHERE repo=?1 AND branch=?2 AND state<>'done'",
            params![spec.repo, branch],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(other) = holder {
        return Err(Fail::usage(
            format!("branch {branch} is the integration branch of job {other} in the same repo"),
            "give another name to --branch (or another theme), or start after that job is done",
        ));
    }
    if let Some(repo) = spec.repo.as_deref().map(std::path::Path::new)
        && crate::ext::git::is_git(repo)
        && crate::ext::git::branch_head(repo, &branch)?.is_some()
    {
        return Err(Fail::usage(
            format!("branch {branch} already exists in {}", repo.display()),
            "give another name to --branch (or another theme), or delete that branch first if it is not needed",
        ));
    }
    Ok(branch)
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
    let mut base_warning = None;
    let (branch, base) = match spec.kind {
        JobKind::Repo | JobKind::Machine => {
            let base = spec.base.clone().unwrap_or_else(|| match &spec.repo {
                Some(repo) => {
                    let d = crate::ext::git::default_base(std::path::Path::new(repo));
                    base_warning = d.warning();
                    d.name().to_string()
                }
                None => crate::limits::BASE_DEFAULT.into(),
            });
            let branch = integration_branch(conn, spec, &base)?;
            (Some(branch), Some(base))
        }
        JobKind::Scratch | JobKind::External => (None, None),
    };
    let t1 = jobstate::next(None, JobEvent::Start).map_err(Refusal::bug)?;
    conn.execute(
        "INSERT INTO jobs(name, short, theme, project, kind, repo, branch, base, model, state, note, wait_ok, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?12, '', ?10, ?11)",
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
            now,
            t1.to
        ],
    )?;
    let mut gate_line = serde_json::Map::new();
    gate_line.insert("gate".into(), json!(gate.line()));
    message::transition_with(conn, name, &actor, &t1, None, gate_line)?;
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
            head: None,
        },
        now,
    )?;
    let term = JobTerm::Lead.name(&spec.short);
    crate::context::register_term(conn, &term, name, &Role::Lead, bind)?;
    Ok(StartOut {
        message: posted.id(),
        gate,
        overlaps,
        parallel,
        base_warning,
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
    let t = match jobstate::next(Some(r.state), JobEvent::FirstCall) {
        Ok(t) => t,
        Err(Refusal::NoRule(_)) => return Ok(false),
        Err(
            r @ (Refusal::Already(_)
            | Refusal::Closed
            | Refusal::Unread
            | Refusal::NoWaitOk
            | Refusal::Live
            | Refusal::Unfinished
            | Refusal::LiveUnknown
            | Refusal::NoJob),
        ) => return Err(r.bug()),
    };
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
    message::transition_note(conn, job, actor, &t, Some(&note))?;
    Ok(true)
}

// ---------------------------------------------------------------- finish

/// The route of finish: wait (T5), or an end that passes through closing (T7, T8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Wait,
    End(End),
}

impl Route {
    pub fn parse(s: &str) -> Option<Route> {
        Some(match s {
            "終了" | "done" => Route::End(End::Done),
            "保留" | "hold" => Route::End(End::Hold),
            "待機" | "wait" => Route::Wait,
            _ => return None,
        })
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
    let ids = unread_ids(conn, job)?;
    let ev = JobEvent::FinishWait {
        wait_ok: r.wait_ok,
        unread: !ids.is_empty(),
    };
    let t = match jobstate::next(Some(r.state), ev) {
        Ok(t) => t,
        Err(Refusal::Already(_)) => {
            return Err(Fail::new(
                Code::Already,
                "already waiting",
                "nothing to do (wait for a request from the banto)",
            ));
        }
        Err(Refusal::NoRule(s)) => {
            return Err(Fail::new(
                Code::Transition,
                format!("the job is {}", s.label()),
                "only an active job can wait. In this state: bnt inbox, bnt post question",
            ));
        }
        Err(Refusal::NoWaitOk) => {
            return Err(Fail::new(
                Code::Guard,
                "no wait instruction (no start, request or answer with --wait-ok since the last wait)",
                format!(
                    "no wait instruction. Ask the banto with {} before closing",
                    message::ask_banto()
                ),
            ));
        }
        Err(Refusal::Unread) => return Err(unread_fail(&ids, false)),
        Err(
            r @ (Refusal::Closed
            | Refusal::Unfinished
            | Refusal::Live
            | Refusal::LiveUnknown
            | Refusal::NoJob),
        ) => {
            return Err(r.bug());
        }
    };
    let body = if body.trim().is_empty() {
        "(no body)"
    } else {
        body
    };
    let posted = post_info(conn, job, body)?;
    // T5 also uses up the permission (the next wait needs a new --wait-ok)
    message::transition_note(
        conn,
        job,
        "lead",
        &t,
        Some(&records::first_line(body, message::NOTE_CHARS)),
    )?;
    Ok(posted)
}

/// The first line of the info of finish done and hold (`<route> (<result>)`); a blank line and the body follow it.
fn close_head(end: End, result: Outcome) -> String {
    format!("{} ({})", end.label(), result.label())
}

/// The body that the lead gave, from the stored info of a finish (the head of done and hold taken off).
fn finish_body_of(info: &str) -> &str {
    let Some((head, body)) = info.split_once("\n\n") else {
        return info;
    };
    let is_head = [End::Done, End::Hold]
        .into_iter()
        .any(|e| Outcome::ALL.into_iter().any(|o| head == close_head(e, o)));
    if is_head { body } else { info }
}

/// Whether `body` repeats the body of an earlier finish (`earlier`: the stored infos). Compared after trimming whitespace at
/// both ends; an empty body is never a repeat.
pub fn repeats_body(body: &str, earlier: &[String]) -> bool {
    let body = body.trim();
    !body.is_empty() && earlier.iter().any(|i| finish_body_of(i).trim() == body)
}

/// Refuses a finish body that an earlier finish (wait, done, hold) of this job already sent to the banto, so a stale body
/// (an old `notice.md`) does not reach the banto again. Reads the infos the lead posted to the banto; writes nothing.
/// A rerun while closing or after closing is not checked: the first run was, and the rerun posts no new info from it.
pub fn refuse_repeated_body(conn: &Connection, ctx: &Ctx, body: &str) -> Res<()> {
    let job = lead_job(ctx, &format!("{BIN} finish"))?;
    match records::must_job_full(conn, job)?.state {
        JobState::Closing | JobState::Held | JobState::Done => return Ok(()),
        JobState::Starting | JobState::Active | JobState::AwaitingFinal | JobState::Waiting => {}
    }
    let mut st = conn.prepare(
        "SELECT body FROM messages WHERE job=?1 AND kind=?2 AND sender='lead' AND recipient='banto'",
    )?;
    let earlier = st
        .query_map(params![job, crate::message::MessageKind::Info], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if repeats_body(body, &earlier) {
        return Err(Fail::new(
            Code::Guard,
            "the body is the same as the body of an earlier finish of this job",
            "write a new body for this finish (the earlier finish already sent this text to the banto)",
        ));
    }
    Ok(())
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
            head: None,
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
/// `work`: what done with success ([`crate::flow::unfinished`]) or hold ([`crate::ground::hold_left_on`]) would leave, read
/// before the transaction.
pub fn finish_begin(
    conn: &Connection,
    ctx: &Ctx,
    end: End,
    result: Outcome,
    work: Option<Unfinished>,
) -> Res<Begin> {
    let job = lead_job(ctx, &format!("{BIN} finish"))?;
    let r = records::must_job_full(conn, job)?;
    let ids = unread_ids(conn, job)?;
    let work = match end {
        End::Done => work,
        End::Hold if work.is_none() => crate::flow::merge_unasked(conn, job)?,
        End::Hold => work,
    };
    let t = match jobstate::next(
        Some(r.state),
        JobEvent::FinishBegin {
            unread: !ids.is_empty(),
            unfinished: work.is_some(),
        },
    ) {
        Ok(t) => t,
        Err(Refusal::Already(JobState::Closing)) => {
            // even when the route or the result differs from last time, go on from the ops (the exception to "other arguments
            // are exit 4" of the transition key)
            message::event(
                conn,
                Some(job),
                "lead",
                "note",
                &json!({"op": "finish-again", "route": end.label(), "result": result.label()}),
            )?;
            return Ok(Begin::Closing { again: true });
        }
        Err(Refusal::Already(state)) => return Ok(Begin::Closed { state }),
        Err(Refusal::NoRule(s)) => {
            return Err(Fail::new(
                Code::Transition,
                format!("the job is {}", s.label()),
                format!("in this state: {BIN} inbox (read the first request)"),
            ));
        }
        Err(Refusal::Unread) => return Err(unread_fail(&ids, false)),
        Err(Refusal::Unfinished) => {
            let w = work.ok_or_else(|| Refusal::Unfinished.bug())?;
            return Err(Fail::new(Code::Guard, w.msg, w.fix));
        }
        Err(
            r @ (Refusal::Closed
            | Refusal::NoWaitOk
            | Refusal::Live
            | Refusal::LiveUnknown
            | Refusal::NoJob),
        ) => return Err(r.bug()),
    };
    message::transition_note(conn, job, "lead", &t, Some("closing"))?;
    message::event(
        conn,
        Some(job),
        "lead",
        "note",
        &json!({"op": "finish", "route": end.label(), "result": result.label()}),
    )?;
    Ok(Begin::Closing { again: false })
}

/// What step (3) of finish wrote ([`finish_close`]).
#[derive(Debug, Clone)]
pub struct Closed {
    /// the info to the banto
    pub info: i64,
    /// the backlog items it closed
    pub closed: Vec<i64>,
    /// the lines of the open items that may be done
    pub maybe: Vec<String>,
    /// the backlog items it added from the next candidates
    pub added: Vec<i64>,
}

/// Step (3): closing → done | held. Counts the unread again (more than before: stays closing with exit 5) and posts the
/// info (one transaction). The next candidates `cands` of the body go to the backlog. For done with success, also closes the open backlog items tied to the queue item this job
/// started from, and adds to the info the open items the job names without closing them
/// ([`crate::backlog::maybe_done_by`]; they stay open).
pub fn finish_close(
    conn: &Connection,
    ctx: &Ctx,
    end: End,
    result: Outcome,
    body: &str,
    cands: &[crate::backlog::Cand],
) -> Res<Closed> {
    let job = lead_job(ctx, &format!("{BIN} finish"))?;
    let r = records::must_job_full(conn, job)?;
    let ids = unread_ids(conn, job)?;
    let ev = JobEvent::FinishClose {
        end,
        result,
        unread: !ids.is_empty(),
    };
    let t = match jobstate::next(Some(r.state), ev) {
        Ok(t) => t,
        Err(Refusal::NoRule(s)) => {
            return Err(Fail::new(
                Code::Transition,
                format!("the job is {} (not closing)", s.label()),
                format!("run {BIN} finish again"),
            ));
        }
        Err(Refusal::Unread) => return Err(unread_fail(&ids, true)),
        Err(
            r @ (Refusal::Already(_)
            | Refusal::Closed
            | Refusal::Unfinished
            | Refusal::NoWaitOk
            | Refusal::Live
            | Refusal::LiveUnknown
            | Refusal::NoJob),
        ) => return Err(r.bug()),
    };
    let body = if body.trim().is_empty() {
        "(no body)"
    } else {
        body
    };
    let maybe = if closes_with_success(&t) {
        crate::backlog::maybe_done_lines(job, &crate::backlog::maybe_done_by(conn, job)?)
    } else {
        Vec::new()
    };
    let mut info = format!("{}\n\n{body}", close_head(end, result));
    if !maybe.is_empty() {
        info.push_str(&format!("\n\n{}", maybe.join("\n")));
    }
    let posted = post_info(conn, job, &info)?;
    let line = records::first_line(body, message::NOTE_CHARS);
    let closed = close_state(conn, job, "lead", &t, &line)?;
    let added = if cands.is_empty() {
        Vec::new()
    } else {
        crate::backlog::import_cands(conn, "lead", job, cands)?
    };
    Ok(Closed {
        info: posted.id(),
        closed,
        maybe,
        added,
    })
}

/// Writes a closing transition (T8, T13: done | held with the result and the closing time). For done with success,
/// closes the tied open backlog items. Shared by finish and the close of a held job, so that their end states cannot
/// differ.
fn close_state(
    conn: &Connection,
    job: &str,
    actor: &str,
    t: &Transition,
    line: &str,
) -> Res<Vec<i64>> {
    message::transition_note(conn, job, actor, t, Some(line))?;
    if closes_with_success(t) {
        crate::backlog::close_for_finished(conn, job)
    } else {
        Ok(Vec::new())
    }
}

/// Whether the transition closes the job with done, success.
fn closes_with_success(t: &Transition) -> bool {
    t.to == JobState::Done && t.columns == Columns::Close(Outcome::Success)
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
    let t = match jobstate::next(Some(job.state), JobEvent::Close) {
        Ok(t) => t,
        Err(Refusal::Already(_)) => {
            return Err(Fail::new(
                Code::Already,
                format!("job {} is already done", job.name),
                "nothing to do",
            ));
        }
        Err(Refusal::NoRule(s)) => {
            let fix = if s == JobState::Closing {
                format!("close is for held jobs only. Check with {BIN} status")
            } else {
                format!(
                    "close is for held jobs only. To stop a running job, have the lead stop it with {BIN} post stop {}",
                    job.name
                )
            };
            return Err(Fail::new(
                Code::Transition,
                format!("job {} is {} (not held)", job.name, s.label()),
                fix,
            ));
        }
        Err(
            r @ (Refusal::Closed
            | Refusal::Unread
            | Refusal::NoWaitOk
            | Refusal::Live
            | Refusal::Unfinished
            | Refusal::LiveUnknown
            | Refusal::NoJob),
        ) => return Err(r.bug()),
    };
    message::event(
        conn,
        Some(&job.name),
        &actor,
        "note",
        &json!({"op": "close", "route": End::Done.label(), "result": CLOSE_RESULT.label(), "reason": reason}),
    )?;
    let line = records::first_line(reason, message::NOTE_CHARS);
    close_state(conn, &job.name, &actor, &t, &line)?;
    Ok(job.name)
}

#[derive(Debug, Clone)]
pub struct ReopenOut {
    /// the transition that reopen made: T9 (held → active), T10 (down → active) or T11 (down while closing → closing;
    /// the rest of finish is passed as a job)
    pub rule: Rule,
    pub job: JobFull,
    /// the unread messages passed at start (with the posted message)
    pub unread: Vec<(i64, message::MessageKind)>,
    pub posted: Option<i64>,
    /// overlaps of declarations with jobs that started while it was held (told, not stopped)
    pub overlaps: Vec<records::Overlap>,
}

/// Reopen. `live` is whether the agent runs in the lead's terminal (a terminal with only the shell left is not live;
/// None when hc does not answer: exit 13).
pub fn reopen_tx(
    conn: &Connection,
    ctx: &Ctx,
    target: &str,
    live: Option<bool>,
    body: Option<&str>,
    bind: &str,
) -> Res<ReopenOut> {
    let role = ctx.require_role(
        &[
            crate::context::RoleKind::Banto,
            crate::context::RoleKind::Ui,
        ],
        &format!("{BIN} reopen"),
    )?;
    let actor = role.addr();
    let r = message::resolve_job(conn, target)?;
    let job = records::must_job_full(conn, &r.name)?;
    if *role == Role::Ui {
        ui_may_reopen(&job.name, job.state)?;
    }
    let term = || crate::context::job_term(conn, &job.name, &job.short, JobTerm::Lead);
    let t = match jobstate::next(Some(job.state), JobEvent::Reopen { live }) {
        Ok(t) => t,
        Err(Refusal::Closed) => {
            return Err(Fail::new(
                Code::Closed,
                format!("job {} is done", job.name),
                format!("start a new lead ({BIN} start)"),
            )
            .with_reason(Reason::JobDone));
        }
        Err(Refusal::Live) => {
            let term = term()?;
            return Err(Fail::new(
                Code::Transition,
                format!(
                    "the agent runs in lead terminal {term} ({})",
                    job.state.label()
                ),
                format!(
                    "no need to reopen. If it is waiting or awaiting final, send with {BIN} post request {}. If it is stuck, close it with hc kill {term}, then run {BIN} reopen {} again",
                    job.name, job.name
                ),
            )
            .with_reason(Reason::LeadAlive));
        }
        Err(Refusal::LiveUnknown) => {
            return Err(Fail::new(
                Code::External,
                format!(
                    "cannot tell whether lead terminal {} is live (hc does not answer)",
                    term()?
                ),
                format!("{}, then run {BIN} reopen again", crate::hc::FIX_RUNNING),
            )
            .with_reason(Reason::LeadUnknown));
        }
        Err(
            r @ (Refusal::NoRule(_)
            | Refusal::Already(_)
            | Refusal::Unread
            | Refusal::Unfinished
            | Refusal::NoWaitOk
            | Refusal::NoJob),
        ) => return Err(r.bug()),
    };
    let term = term()?;
    // T11 stays closing and keeps its note
    let note = (t.rule != Rule::T11).then_some("reopened");
    message::transition_note(conn, &job.name, &actor, &t, note)?;
    let rule = t.rule;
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
                    head: None,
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
    let overlaps = if rule == Rule::T9 {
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

/// Whether the ui role (the banto's screen) may reopen a job in this state. It may only restart the lead of an open job
/// whose lead does not run (T10, T11; the liveness is checked after this by [`jobstate::next`]). A held job is the
/// banto's to reopen (T9 is its decision: overlaps, a request), and a done job cannot be reopened at all. The ui reopen
/// never takes a request body (the caller reads no stdin for it).
pub fn ui_may_reopen(job: &str, state: JobState) -> Res<()> {
    match state {
        JobState::Starting
        | JobState::Active
        | JobState::AwaitingFinal
        | JobState::Waiting
        | JobState::Closing => Ok(()),
        JobState::Held => Err(Fail::new(
            Code::Closed,
            format!(
                "job {job} is held; the {} cannot reopen it",
                Role::Ui.kind()
            ),
            format!("the banto reopens a held job with {BIN} reopen {job}"),
        )
        .with_reason(Reason::JobHeld)),
        JobState::Done => Err(Fail::new(
            Code::Closed,
            format!("job {job} is done"),
            format!("start a new lead ({BIN} start)"),
        )
        .with_reason(Reason::JobDone)),
    }
}

/// What [`reopen_launch`] did: the ledger's side ([`ReopenOut`]), the lead's terminal and what was answered while the
/// lead started.
#[derive(Debug)]
pub struct Reopened {
    pub out: ReopenOut,
    pub term: String,
    pub answered: crate::workers::Answered,
    /// whether the lead's saved session goes on ([`launch::start_role`])
    pub started: launch::Started,
}

/// `bnt reopen` after its arguments: whether the lead's agent runs (hc), the transition ([`reopen_tx`]), and the start
/// of the lead (a terminal, or the Agent SDK host for a job on surface sdk). `bnt reopen` and the reader of held PRs
/// (`heldpr::refresh`, a merged PR) both run this.
pub fn reopen_launch(
    env: &Env,
    l: &mut Ledger,
    ctx: &Ctx,
    target: &str,
    body: Option<&str>,
) -> Res<Reopened> {
    let r = l.read(|tx| message::resolve_job(tx, target))?;
    let term = l.read(|tx| context::job_term(tx, &r.name, &r.short, JobTerm::Lead))?;
    let hc_path = hc::check(l, env)?.path;
    let agent = crate::config::Config::load(env).agent_kind(env)?;
    let job_use = l.read(|tx| {
        Ok(crate::agent::JobUse {
            sdk: records::surface_of(tx, &r.name)? == crate::limits::SURFACE_SDK,
            mcp: records::allowed(tx, &r.name, records::JobFlag::Mcp)?,
            artifact: records::allowed(tx, &r.name, records::JobFlag::Artifact)?,
        })
    })?;
    // live means the agent runs: a terminal with only the shell left is rebuilt. An Agent SDK host has no input box on
    // its screen, so for it a live terminal is live unless its conversation ended (a host that went down is marked lost
    // first; its terminal can stay after the host ended, and reopen_lead_host stops it)
    let seen = if job_use.sdk {
        crate::sdk::mark_lost_hosts(l, env)?;
        let ended = l.read(|tx| crate::sdk::lead_ended(tx, &term, &r.name))?;
        hc::is_live(&hc_path, &term).map(|up| {
            if up && !ended {
                hc::Presence::Agent
            } else {
                hc::Presence::Gone
            }
        })
    } else {
        hc::presence(&hc_path, &term, agent)
    };
    let live = seen.map(|p| p == hc::Presence::Agent);
    crate::agent::may_run(agent, job_use)?;
    crate::agent::bin(agent, env)?;
    crate::agent::gate_ready(agent, env)?;
    // a terminal lead whose agent died (only the shell is left, and the agent pid in the ledger is gone): its saved
    // session, read before reopen_tx registers the terminal again
    let saved = if !job_use.sdk && seen == Some(hc::Presence::Shell) {
        let pid = l.read(|tx| context::term_pid(tx, &term))?;
        match hc::get_peer(&hc_path, &term, pid) {
            Some(hc::Peer::Dead) => {
                l.read(|tx| context::saved_session(tx, &term, &r.name, &Role::Lead))?
            }
            Some(
                hc::Peer::Gone
                | hc::Peer::Idle
                | hc::Peer::Working
                | hc::Peer::Blocked
                | hc::Peer::Done
                | hc::Peer::Other,
            )
            | None => None,
        }
    } else {
        None
    };
    let bind = launch::new_bind()?;
    let out = l.write(|tx| reopen_tx(tx, ctx, &r.name, live, body, &bind))?;
    if seen == Some(hc::Presence::Shell) {
        hc::kill_and_rm(&hc_path, &term)?;
    }
    let dir = launch::make_job_dir(&l.root, &out.job.name)?;
    let cwd = out
        .job
        .repo
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.clone());
    let home = env.home()?;
    let banto = l.read(|tx| context::banto_term(tx))?;
    let mcp = l.read(|tx| records::allowed(tx, &out.job.name, records::JobFlag::Mcp))?;
    let web = l.read(|tx| records::allowed(tx, &out.job.name, records::JobFlag::Web))?;
    let artifact = l.read(|tx| records::allowed(tx, &out.job.name, records::JobFlag::Artifact))?;
    // the saved session goes on only in the same folder
    let resume = saved.filter(|sid| crate::agent::can_resume(agent, env, &cwd, sid));
    if let Some(sid) = &resume {
        l.write(|tx| context::mark_resume(tx, &bind, sid))?;
    }
    let mut la = Launch {
        agent,
        term: term.clone(),
        role: Role::Lead,
        job: out.job.name.clone(),
        bind,
        cwd,
        model: out.job.model.clone(),
        prompt: launch::lead_prompt(env, &reopen_extra(&out))?,
        add_dirs: launch::lead_add_dirs(&l.root, &home, dir, &out.job.project)?,
        herdr: launch::lead_herdr(env, &hc_path, banto.as_deref(), &r.short),
        mcp,
        web,
        artifact,
        resume: resume
            .map(|sid| {
                Ok::<_, Fail>(launch::Resume {
                    sid,
                    prompt: launch::resume_prompt(env, &reopen_extra(&out))?,
                })
            })
            .transpose()?,
    };
    // a job on surface sdk restarts its Agent SDK host by resuming the same conversation (no trust prompt to wait for)
    let sdk = l.read(|tx| records::surface_of(tx, &out.job.name))? == crate::limits::SURFACE_SDK;
    let (answered, started) = if sdk {
        let started = crate::sdk::reopen_lead_host(l, env, &hc_path, &la, &reopen_extra(&out))?;
        (crate::workers::Answered::default(), started)
    } else {
        let allow =
            crate::workers::trust_allowed(&l.root, &la.cwd, out.job.repo.as_deref().map(Path::new));
        launch::start_role(env, l, &hc_path, &mut la, allow, &|f| f)?
    };
    Ok(Reopened {
        out,
        term,
        answered,
        started,
    })
}

/// Waits until the started lead runs. It answers the trust prompt only for the workspace or the job's repo (as for
/// workers).
pub fn lead_wait_started(
    env: &Env,
    l: &mut Ledger,
    hc_path: &Path,
    la: &Launch,
    repo: Option<&Path>,
) -> Res<crate::workers::Answered> {
    let allow = crate::workers::trust_allowed(&l.root, &la.cwd, repo);
    crate::workers::wait_started(env, l, hc_path, &la.boot(), allow, &la.add_dirs)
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
    if o.rule == Rule::T11 {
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
        assert_eq!(Route::parse("終了"), Some(Route::End(End::Done)));
        assert_eq!(Route::parse("hold"), Some(Route::End(End::Hold)));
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
