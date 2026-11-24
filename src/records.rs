//! Reading and writing the tables that replace the job sheet (tasks, terms, declares and the note of jobs). The ops table
//! stays in the ledger, but this version neither writes nor reads it.
//!
//! Every function runs inside a transaction the caller opened (writes are called inside `BEGIN IMMEDIATE`). They hold no
//! command concerns (argument parsing, display), so that worker, reviewer and report can use them too.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::json;

use crate::error::{Code, Fail, Res};
use crate::message;
use crate::names::{self, BIN};

/// The limit of a note in bytes (long content goes into a message or a report, not the note).
pub const NOTE_MAX: usize = 200;

// ---------------------------------------------------------------- jobs

crate::word::word_enum! {
    /// `jobs.state` (the words of the CHECK of the jobs table).
    pub enum JobState {
        Starting => "starting",
        Active => "active",
        AwaitingFinal => "awaiting_final",
        Waiting => "waiting",
        Closing => "closing",
        Held => "held",
        Done => "done",
    }
}

impl JobState {
    /// The shown name.
    pub fn label(self) -> &'static str {
        match self {
            JobState::AwaitingFinal => "awaiting final",
            JobState::Starting
            | JobState::Active
            | JobState::Waiting
            | JobState::Closing
            | JobState::Held
            | JobState::Done => self.as_str(),
        }
    }

    /// Finished or held: no lead is behind the job.
    pub fn is_closed(self) -> bool {
        matches!(self, JobState::Done | JobState::Held)
    }
}

crate::word::word_enum! {
    /// `jobs.kind` (`start --kind`; the words of the CHECK of the jobs table).
    pub enum JobKind {
        Repo => "repo",
        Machine => "machine",
        Scratch => "scratch",
        External => "external",
    }
}

impl JobKind {
    /// Kinds that need `--rollback` (they change things outside a repository).
    pub fn needs_rollback(self) -> bool {
        match self {
            JobKind::Machine | JobKind::External => true,
            JobKind::Repo | JobKind::Scratch => false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct JobFull {
    pub name: String,
    pub short: String,
    pub theme: String,
    pub project: String,
    pub kind: JobKind,
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub base: Option<String>,
    pub model: String,
    pub state: JobState,
    pub note: String,
    pub epoch: i64,
    pub wait_ok: bool,
    pub result: Option<String>,
    pub pr_url: Option<String>,
    pub created_at: i64,
    pub closed_at: Option<i64>,
}

const JOB_FULL_COLS: &str = "name, short, theme, project, kind, repo, branch, base, model, state, note, epoch, wait_ok, result, pr_url, created_at, closed_at";

fn job_full(r: &Row) -> rusqlite::Result<JobFull> {
    Ok(JobFull {
        name: r.get(0)?,
        short: r.get(1)?,
        theme: r.get(2)?,
        project: r.get(3)?,
        kind: r.get(4)?,
        repo: r.get(5)?,
        branch: r.get(6)?,
        base: r.get(7)?,
        model: r.get(8)?,
        state: r.get(9)?,
        note: r.get(10)?,
        epoch: r.get(11)?,
        wait_ok: r.get::<_, i64>(12)? != 0,
        result: r.get(13)?,
        pr_url: r.get(14)?,
        created_at: r.get(15)?,
        closed_at: r.get(16)?,
    })
}

pub fn get_job_full(conn: &Connection, name: &str) -> Res<Option<JobFull>> {
    Ok(conn
        .query_row(
            &format!("SELECT {JOB_FULL_COLS} FROM jobs WHERE name=?1"),
            params![name],
            job_full,
        )
        .optional()?)
}

pub fn must_job_full(conn: &Connection, name: &str) -> Res<JobFull> {
    get_job_full(conn, name)?.ok_or_else(|| {
        Fail::context(
            format!("job {name} is not in the ledger"),
            "check the job name",
        )
    })
}

/// The jobs in the given states (for the concurrency count and the check of terminals waiting for final).
pub fn jobs_in(conn: &Connection, states: &[JobState]) -> Res<Vec<JobFull>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {JOB_FULL_COLS} FROM jobs ORDER BY created_at, name"
    ))?;
    let all = stmt
        .query_map([], job_full)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(all
        .into_iter()
        .filter(|r| states.contains(&r.state))
        .collect())
}

/// The first line, cut on a character boundary (for the note).
pub fn first_line(s: &str, max_chars: usize) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(max_chars)
        .collect()
}

/// Writes jobs.note and one events note.
pub fn set_note(conn: &Connection, job: &str, note: &str, actor: &str) -> Res<()> {
    let note = message::cut_at(note.trim(), NOTE_MAX);
    conn.execute("UPDATE jobs SET note=?1 WHERE name=?2", params![note, job])?;
    message::event(conn, Some(job), actor, "note", &json!({ "note": note }))?;
    Ok(())
}

/// The two record files of a project (`projects/<project>/` under the state root). bnt does not make them; it only checks
/// that they exist.
#[derive(Debug, Clone)]
pub struct ProjectRecords {
    pub pitfalls: PathBuf,
    pub memory: PathBuf,
}

impl ProjectRecords {
    /// None when the project is none (or empty): no guidance is shown.
    pub fn of(root: &Path, project: &str) -> Option<ProjectRecords> {
        if project.is_empty() || project == crate::lifecycle::NO_PROJECT {
            return None;
        }
        let dir = root.join(names::PROJECTS_DIR).join(project);
        Some(ProjectRecords {
            pitfalls: dir.join(names::PROJECT_PITFALLS),
            memory: dir.join(names::PROJECT_MEMORY),
        })
    }

    /// `<path> (exists), <path> (missing)`
    pub fn paths_text(&self) -> String {
        let one = |p: &Path| {
            format!(
                "{} ({})",
                p.display(),
                if p.is_file() { "exists" } else { "missing" }
            )
        };
        format!("{}, {}", one(&self.pitfalls), one(&self.memory))
    }
}

// ---------------------------------------------------------------- tasks

/// A row of tasks (worker, reviewer and report write the other columns).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRow {
    pub job: String,
    pub task: String,
    pub wave: Option<i64>,
    pub verify: String,
    pub setup: Option<String>,
    pub review: bool,
    pub allow: Option<String>,
    pub worker: Option<String>,
    pub wt: Option<String>,
    pub branch: Option<String>,
    pub verify_rc: Option<i64>,
    pub rework: i64,
    pub merged_at: Option<i64>,
    pub removed_at: Option<i64>,
}

const TASK_COLS: &str = "job, task, wave, verify, setup, review, allow, worker, wt, branch, verify_rc, rework, merged_at, removed_at";

fn task_row(r: &Row) -> rusqlite::Result<TaskRow> {
    Ok(TaskRow {
        job: r.get(0)?,
        task: r.get(1)?,
        wave: r.get(2)?,
        verify: r.get(3)?,
        setup: r.get(4)?,
        review: r.get::<_, i64>(5)? != 0,
        allow: r.get(6)?,
        worker: r.get(7)?,
        wt: r.get(8)?,
        branch: r.get(9)?,
        verify_rc: r.get(10)?,
        rework: r.get(11)?,
        merged_at: r.get(12)?,
        removed_at: r.get(13)?,
    })
}

pub fn get_task(conn: &Connection, job: &str, task: &str) -> Res<Option<TaskRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {TASK_COLS} FROM tasks WHERE job=?1 AND task=?2"),
            params![job, task],
            task_row,
        )
        .optional()?)
}

pub fn list_tasks(conn: &Connection, job: &str) -> Res<Vec<TaskRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {TASK_COLS} FROM tasks WHERE job=?1 ORDER BY coalesce(wave, 0), task"
    ))?;
    let rows = stmt
        .query_map(params![job], task_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// A write to a task: only the given columns change; the row is made when missing (then verify is needed).
#[derive(Debug, Clone, Default)]
pub struct TaskPatch {
    pub wave: Option<i64>,
    pub verify: Option<String>,
    pub setup: Option<String>,
    pub review: Option<bool>,
    pub allow: Option<String>,
}

/// The form of a task name (`^[a-z0-9-]{1,24}$`; it goes into the worker's terminal name `<short>-<task>`).
pub fn valid_task_name(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 24
        && t.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Writes the task. True when it was made.
pub fn upsert_task(
    conn: &Connection,
    job: &str,
    task: &str,
    p: &TaskPatch,
    actor: &str,
) -> Res<bool> {
    if !valid_task_name(task) {
        return Err(Fail::usage(
            format!("bad task name: {task}"),
            "a task name is lower-case letters, digits and hyphens, up to 24 characters",
        ));
    }
    let created = match get_task(conn, job, task)? {
        None => {
            let verify = p.verify.as_deref().ok_or_else(|| {
                Fail::usage(
                    format!("new task {task} needs --verify"),
                    format!("{BIN} task {task} --verify '<test command>' [--wave N]"),
                )
            })?;
            conn.execute(
                "INSERT INTO tasks(job, task, wave, verify, setup, review, allow) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![job, task, p.wave, verify, p.setup, p.review.unwrap_or(true) as i64, p.allow],
            )?;
            true
        }
        Some(_) => {
            conn.execute(
                "UPDATE tasks SET wave=coalesce(?3, wave), verify=coalesce(?4, verify), setup=coalesce(?5, setup),
                   review=coalesce(?6, review), allow=coalesce(?7, allow) WHERE job=?1 AND task=?2",
                params![job, task, p.wave, p.verify, p.setup, p.review.map(|b| b as i64), p.allow],
            )?;
            false
        }
    };
    message::event(
        conn,
        Some(job),
        actor,
        "note",
        &json!({"op": "task", "task": task, "created": created}),
    )?;
    Ok(created)
}

// ---------------------------------------------------------------- terms

/// A terminal of the job (a terms row).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermInfo {
    pub name: String,
    pub role: crate::context::Role,
    pub status: Option<String>,
    pub bound: bool,
}

pub fn terms_of(conn: &Connection, job: &str) -> Res<Vec<TermInfo>> {
    let mut stmt = conn.prepare(
        "SELECT name, role, status, session_id IS NOT NULL FROM terms WHERE job=?1 ORDER BY name",
    )?;
    let rows = stmt
        .query_map(params![job], |r| {
            Ok(TermInfo {
                name: r.get(0)?,
                role: r.get(1)?,
                status: r.get(2)?,
                bound: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The lead's terminal name (terms; else the lead's name).
pub fn lead_term(conn: &Connection, job: &str) -> Res<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT name FROM terms WHERE job=?1 AND role='lead' ORDER BY status_at DESC LIMIT 1",
            params![job],
            |r| r.get(0),
        )
        .optional()?)
}

// ---------------------------------------------------------------- declares

/// The declaration: the paths it touches and the paths it shares with other jobs. The ledger column declares.exclusive is
/// the exclusive mark of an earlier version; this version neither writes nor reads it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Declare {
    pub repo: Option<String>,
    pub paths: Vec<String>,
    pub shared: Vec<String>,
    pub base_branch: Option<String>,
}

/// What a job may use (`--mcp`, `--web`, `--artifact` of start). The three are independent: any mix is a valid job.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Allow {
    /// the job may use MCP (`start --mcp`)
    pub mcp: bool,
    /// the job may use the web (`start --web`)
    pub web: bool,
    /// a job that makes things (`start --artifact`: only the lead gets the Artifact and Claude Docs tools)
    pub artifact: bool,
}

impl Allow {
    /// Reads the marks of the job from events.
    pub fn read(conn: &Connection, job: &str) -> Res<Allow> {
        Ok(Allow {
            mcp: mcp_allowed(conn, job)?,
            web: web_allowed(conn, job)?,
            artifact: artifact_allowed(conn, job)?,
        })
    }
}

/// Whether the job may use MCP (`--mcp` of start: a row of events [`names::MCP_EVENT`]).
pub fn mcp_allowed(conn: &Connection, job: &str) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev=?2)",
        params![job, names::MCP_EVENT],
        |r| r.get::<_, i64>(0),
    )? != 0)
}

/// Writes the mark that allows MCP (once, inside the start transaction).
pub fn put_mcp(conn: &Connection, job: &str, actor: &str) -> Res<()> {
    message::event(
        conn,
        Some(job),
        actor,
        names::MCP_EVENT,
        &json!({"allow": true}),
    )?;
    Ok(())
}

/// Refuses when the job has the "fell back to the CLI" mark ([`names::MCP_CLI_EVENT`], written by the PreToolUse hook)
/// but no line of the final body starts with [`names::MCP_FINAL_LINE`] (or the Japanese [`names::MCP_FINAL_LINE_JA`]).
pub fn mcp_cli_final(l: &mut crate::ledger::Ledger, job: &str, body: &str) -> Res<()> {
    let servers: Vec<String> = l.read(|tx| {
        let mut st = tx.prepare(
            "SELECT json_extract(data, '$.server') AS sv FROM events
             WHERE job=?1 AND ev=?2 GROUP BY sv ORDER BY MIN(seq)",
        )?;
        let v = st
            .query_map(params![job, names::MCP_CLI_EVENT], |r| {
                r.get::<_, Option<String>>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(v.into_iter().flatten().collect())
    })?;
    if servers.is_empty()
        || body.lines().map(str::trim_start).any(|x| {
            x.starts_with(names::MCP_FINAL_LINE_JA) || x.starts_with(names::MCP_FINAL_LINE)
        })
    {
        return Ok(());
    }
    Err(crate::error::Fail::new(
        crate::error::Code::Guard,
        format!(
            "this job fell back to a CLI instead of MCP ({}) (events {}), but the final has no \"{}\" line (the final was not posted)",
            servers.join(", "),
            names::MCP_CLI_EVENT,
            names::MCP_FINAL_LINE
        ),
        format!(
            "write one line \"{} <server>, <CLI used>, <reason>\" before the first decision and run {} post final again",
            names::MCP_FINAL_LINE,
            names::BIN
        ),
    ))
}

/// Whether the job may use the web (`--web` of start: a row of events [`names::WEB_EVENT`]).
pub fn web_allowed(conn: &Connection, job: &str) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev=?2)",
        params![job, names::WEB_EVENT],
        |r| r.get::<_, i64>(0),
    )? != 0)
}

/// Writes the mark that allows the web (once, inside the start transaction).
pub fn put_web(conn: &Connection, job: &str, actor: &str) -> Res<()> {
    message::event(
        conn,
        Some(job),
        actor,
        names::WEB_EVENT,
        &json!({"allow": true}),
    )?;
    Ok(())
}

/// Whether the job may make things (`--artifact` of start: a row of events [`names::ARTIFACT_EVENT`]).
pub fn artifact_allowed(conn: &Connection, job: &str) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev=?2)",
        params![job, names::ARTIFACT_EVENT],
        |r| r.get::<_, i64>(0),
    )? != 0)
}

/// Writes the mark that allows making things (once, inside the start transaction).
pub fn put_artifact(conn: &Connection, job: &str, actor: &str) -> Res<()> {
    message::event(
        conn,
        Some(job),
        actor,
        names::ARTIFACT_EVENT,
        &json!({"allow": true}),
    )?;
    Ok(())
}

/// The surface of the job's lead (jobs.surface; term for NULL or when there is no job).
pub fn surface_of(conn: &Connection, job: &str) -> Res<String> {
    let v: Option<String> = conn
        .query_row(
            "SELECT surface FROM jobs WHERE name=?1",
            params![job],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(v.unwrap_or_else(|| crate::limits::SURFACE_TERM.to_string()))
}

/// Writes the surface of the job's lead (once, inside the start transaction).
pub fn put_surface(conn: &Connection, job: &str, surface: &str) -> Res<()> {
    conn.execute(
        "UPDATE jobs SET surface=?2 WHERE name=?1",
        params![job, surface],
    )?;
    Ok(())
}

/// Writes how to undo (`--rollback` of start: one row of events [`names::ROLLBACK_EVENT`]).
pub fn put_rollback(conn: &Connection, job: &str, text: &str, actor: &str) -> Res<()> {
    message::event(
        conn,
        Some(job),
        actor,
        names::ROLLBACK_EVENT,
        &json!({"text": text}),
    )?;
    Ok(())
}

/// How to undo the job (the last one written; None when none).
pub fn get_rollback(conn: &Connection, job: &str) -> Res<Option<String>> {
    let data: Option<String> = conn
        .query_row(
            "SELECT data FROM events WHERE job=?1 AND ev=?2 ORDER BY seq DESC LIMIT 1",
            params![job, names::ROLLBACK_EVENT],
            |r| r.get(0),
        )
        .optional()?;
    Ok(data
        .and_then(|d| serde_json::from_str::<serde_json::Value>(&d).ok())
        .and_then(|v| v.get("text").and_then(|t| t.as_str()).map(str::to_string)))
}

pub fn get_declare(conn: &Connection, job: &str) -> Res<Option<Declare>> {
    Ok(conn
        .query_row(
            "SELECT repo, paths, shared, base_branch FROM declares WHERE job=?1",
            params![job],
            |r| {
                let list = |i: usize| -> rusqlite::Result<Vec<String>> {
                    Ok(serde_json::from_str(&r.get::<_, String>(i)?).unwrap_or_default())
                };
                Ok(Declare {
                    repo: r.get(0)?,
                    paths: list(1)?,
                    shared: list(2)?,
                    base_branch: r.get(3)?,
                })
            },
        )
        .optional()?)
}

/// The form in which paths are compared: drops `./` and a trailing `/`, `/**` or `/*`, and cuts from the part that holds
/// `*`.
pub fn norm_path(p: &str) -> String {
    let mut s = p.trim().trim_start_matches("./").to_string();
    if let Some(i) = s.find('*') {
        s.truncate(i);
    }
    s.trim_end_matches('/').to_string()
}

/// Whether two paths overlap (the same, or one is a folder of the other; empty is the whole repository).
pub fn paths_overlap(a: &str, b: &str) -> bool {
    let (a, b) = (norm_path(a), norm_path(b));
    a.is_empty()
        || b.is_empty()
        || a == b
        || b.starts_with(&format!("{a}/"))
        || a.starts_with(&format!("{b}/"))
}

/// The kind of overlap (decides whether it stops or only tells, and the text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// shared and shared (the job that declared first owns it)
    Owner,
    Shared,
    /// paths and paths (between kind repo jobs it tells and lets it through)
    Paths,
}

/// One overlap of declarations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overlap {
    /// the other job
    pub other: String,
    /// my side (a path)
    pub mine: String,
    /// their side
    pub theirs: String,
    pub why: Why,
    /// stop (exit 12), or tell and let it through
    pub block: bool,
}

/// The overlaps of declarations with other jobs that have not ended (held jobs are left out). `kind` is the kind of my
/// job.
///
/// - paths with paths, paths with shared, shared with shared: when both jobs are kind repo, tell and let it through (the
///   side that reaches main later takes the other in with sync; for shared with shared, the job that declared first owns
///   it). Pairs with machine, external or any kind other than repo stop (serializing everything is the banto's call; code
///   does not force it)
/// - The exclusive mark of declarations (`exclusive`) is not used (the ledger column stays)
pub fn declare_overlaps(
    conn: &Connection,
    job: &str,
    kind: JobKind,
    d: &Declare,
) -> Res<Vec<Overlap>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT r.name, r.kind, COALESCE(d.repo, r.repo) FROM jobs r
           LEFT JOIN declares d ON d.job=r.name
         WHERE r.name<>?1 AND {} ORDER BY r.name",
        crate::lifecycle::sql_not_closed("r.state")
    ))?;
    let others: Vec<(String, JobKind, Option<String>)> = stmt
        .query_map(params![job], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for (o, okind, orepo) in others {
        let one = |mine: String, theirs: String, why: Why, block: bool| Overlap {
            other: o.clone(),
            mine,
            theirs,
            why,
            block,
        };
        if orepo != d.repo {
            continue;
        }
        let od = get_declare(conn, &o)?.unwrap_or_default();
        let block = !(kind == JobKind::Repo && okind == JobKind::Repo);
        for (mine, theirs, why) in [
            (&d.paths, &od.paths, Why::Paths),
            (&d.paths, &od.shared, Why::Shared),
            (&d.shared, &od.paths, Why::Shared),
            (&d.shared, &od.shared, Why::Owner),
        ] {
            for m in mine {
                for t in theirs {
                    if paths_overlap(m, t) {
                        out.push(one(m.clone(), t.clone(), why, block));
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Checks the overlaps: exit 12 for an overlap that stops; otherwise returns the overlaps to tell (kind repo with kind
/// repo).
pub fn check_declare(
    conn: &Connection,
    job: &str,
    kind: JobKind,
    d: &Declare,
) -> Res<Vec<Overlap>> {
    let o = declare_overlaps(conn, job, kind, d)?;
    let blocks: Vec<&Overlap> = o.iter().filter(|x| x.block).collect();
    let Some(f) = blocks.first() else {
        return Ok(o);
    };
    let (other, mine, theirs) = (&f.other, &f.mine, &f.theirs);
    let rest = blocks.len() - 1;
    let (what, fix) = match f.why {
        Why::Owner => (
            format!(
                "shared {mine} was declared first by job {other} (owner: {other}, declaration: {theirs}; {rest} more)"
            ),
            format!(
                "wait for {other} to finish, or leave the change to {other} and drop it from --shared (see the declaration with {BIN} show {other})"
            ),
        ),
        Why::Shared | Why::Paths => (
            format!("the declaration overlaps job {other} ({mine} and {theirs}; {rest} more)"),
            format!(
                "wait for {other} to finish, or use paths that do not overlap (see the declaration with {BIN} show {other})"
            ),
        ),
    };
    Err(Fail::new(Code::Gate, what, fix))
}

/// The notice of overlaps, split into the overlap lines and the line on how to take the other in (so callers do not tell
/// them apart by the text's prefix).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OverlapNotice {
    /// one line per path that overlaps another job
    pub overlaps: Vec<String>,
    /// the line on how to take the other in (None without overlaps)
    pub resolve: Option<String>,
}

impl OverlapNotice {
    /// The lines in order (the overlap lines, then how to take the other in).
    pub fn lines(self) -> Vec<String> {
        let mut v = self.overlaps;
        v.extend(self.resolve);
        v
    }
}

/// The overlaps to tell (one line per path that overlaps another job, and one line on how to take it in; empty without
/// overlaps).
pub fn overlap_notice_parts(o: &[Overlap]) -> OverlapNotice {
    if o.is_empty() {
        return OverlapNotice::default();
    }
    let overlaps = o
        .iter()
        .map(|x| {
            let owner = if x.why == Why::Owner {
                "; the owner of shared is the one who declared first"
            } else {
                ""
            };
            format!(
                "Overlap: job {} on {} (their declaration: {}{owner})",
                x.other, x.mine, x.theirs
            )
        })
        .collect();
    OverlapNotice {
        overlaps,
        resolve: Some(format!(
            "Going on anyway. The one that reaches main later merges main in with {BIN} sync and resolves the conflicts"
        )),
    }
}

/// The text of the overlaps to tell ([`overlap_notice_parts`] in the order to show).
pub fn overlap_notice(o: &[Overlap]) -> Vec<String> {
    overlap_notice_parts(o).lines()
}

/// Whether `p` is inside one of `cover` (the same, or under a folder of `cover`; compared in the form of [`norm_path`];
/// empty is the whole repository).
fn path_covered(p: &str, cover: &[String]) -> bool {
    let p = norm_path(p);
    cover.iter().any(|q| {
        let q = norm_path(q);
        q.is_empty() || p == q || p.starts_with(&format!("{q}/"))
    })
}

/// What `new` widens beyond the current declaration `old` (`paths+=x`, `shared+=y`, `repo=R`, `base=B`). Empty when it
/// does not widen (the same or narrower). For paths and shared, an entry inside one of the same side's current entries
/// counts as not added. repo and base count as widened when the value changes.
pub fn declare_widening(old: &Declare, new: &Declare) -> Vec<String> {
    let mut v = Vec::new();
    for (side, mine, cover) in [
        ("paths", &new.paths, &old.paths),
        ("shared", &new.shared, &old.shared),
    ] {
        let added: Vec<&str> = mine
            .iter()
            .filter(|p| !path_covered(p, cover))
            .map(String::as_str)
            .collect();
        if !added.is_empty() {
            v.push(format!("{side}+={}", added.join(",")));
        }
    }
    if new.repo != old.repo {
        v.push(format!("repo={}", new.repo.as_deref().unwrap_or("-")));
    }
    if new.base_branch != old.base_branch {
        v.push(format!(
            "base={}",
            new.base_branch.as_deref().unwrap_or("-")
        ));
    }
    v
}

/// Adds the given items to the current declaration. paths and shared keep their order, and missing ones go at the end
/// (no duplicates). Exclusive when either is exclusive. For repo and base the given one wins.
pub fn merge_declare(old: &Declare, given: &Declare) -> Declare {
    let union = |a: &[String], b: &[String]| {
        let mut v = a.to_vec();
        for x in b {
            if !v.contains(x) {
                v.push(x.clone());
            }
        }
        v
    };
    Declare {
        repo: given.repo.clone().or(old.repo.clone()),
        paths: union(&old.paths, &given.paths),
        shared: union(&old.shared, &given.shared),
        base_branch: given.base_branch.clone().or(old.base_branch.clone()),
    }
}

/// Writes the declaration (the caller checks overlaps first with [`check_declare`]).
pub fn put_declare(conn: &Connection, job: &str, d: &Declare, actor: &str) -> Res<()> {
    conn.execute(
        "INSERT INTO declares(job, repo, paths, shared, base_branch) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(job) DO UPDATE SET repo=excluded.repo, paths=excluded.paths, shared=excluded.shared,
           base_branch=excluded.base_branch",
        params![
            job,
            d.repo,
            serde_json::to_string(&d.paths)?,
            serde_json::to_string(&d.shared)?,
            d.base_branch,
        ],
    )?;
    message::event(
        conn,
        Some(job),
        actor,
        "note",
        &json!({"op": "declare", "paths": d.paths, "shared": d.shared}),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_rules() {
        assert!(paths_overlap("src", "src/a.rs"));
        assert!(paths_overlap("src/**", "src/a.rs"));
        assert!(paths_overlap("./docs/", "docs"));
        assert!(!paths_overlap("src", "srcx/a.rs"));
        assert!(!paths_overlap("src/a.rs", "src/b.rs"));
        assert!(paths_overlap("", "x"));
        assert!(paths_overlap("tests/*.rs", "tests/cli.rs"));
    }

    #[test]
    fn first_line_cuts_chars() {
        assert_eq!(first_line("\n  あいうえお\n次", 3), "あいう");
        assert_eq!(first_line("", 3), "");
    }
}
