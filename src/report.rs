//! The state summary (status, show, status.txt). Reads only.

use std::fs;
use std::io::Write as _;

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::context;
use crate::deliver;
use crate::error::Res;
use crate::ledger::{self, Ledger};
use crate::message::{self, JOB_COLS, state_label};
use crate::names::{self, BIN};
use crate::timefmt;

#[derive(Debug, Clone, Serialize)]
#[expect(clippy::struct_excessive_bools, reason = "stage 6c")]
pub struct JobSummary {
    pub name: String,
    pub short: String,
    pub kind: String,
    pub state: String,
    pub state_label: String,
    pub note: String,
    pub epoch: i64,
    pub wait_ok: bool,
    /// the job may use MCP (`start --mcp`)
    pub mcp: bool,
    /// the job may use the web (`start --web`)
    pub web: bool,
    /// a job that makes things (`start --artifact`)
    pub artifact: bool,
    /// unread messages to the lead
    pub unread_to_lead: i64,
    /// the oldest unread message to the lead (ms)
    pub oldest_unread_to_lead: Option<i64>,
    /// unread messages to the banto
    pub unread_to_banto: i64,
    /// unanswered (question and final without done)
    pub unanswered: i64,
    /// when the oldest unanswered message was posted (ms)
    pub oldest_unanswered: Option<i64>,
    /// the ID of the oldest unanswered message
    pub oldest_unanswered_id: Option<i64>,
    /// whether SessionStart has bound the lead's bind
    pub bound: bool,
    /// undelivered messages (not to the banto; no read and no delivery attempt): the count and the oldest (ms)
    pub undelivered: i64,
    pub oldest_undelivered: Option<i64>,
    /// when closing began (only while closing)
    pub closing_since: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub schema: String,
    pub generated_at: i64,
    /// the registered terminal of the banto
    pub banto: Option<String>,
    pub banto_unread: i64,
    /// why the banto's watcher cannot run (None when it can)
    pub banto_watch: Option<String>,
    pub jobs: Vec<JobSummary>,
}

pub fn summary(conn: &Connection, only: Option<&str>, include_done: bool) -> Res<Summary> {
    summary_scoped(conn, only, if include_done { -1 } else { 0 }, None)
}

/// Picks how [`summary`] shows done jobs by count: a negative `done_limit` shows all of them, 0 none, a positive one up to
/// that many, newest closed first (`status --json --all`). With `done_since` (epoch ms), every done job closed at or
/// after it is shown whatever the count (`status --json --all --done-since`; older done jobs follow the count rule).
pub fn summary_scoped(
    conn: &Connection,
    only: Option<&str>,
    done_limit: i64,
    done_since: Option<i64>,
) -> Res<Summary> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {JOB_COLS} FROM jobs
         WHERE (?1 IS NULL OR name=?1)
           AND (state<>'done'
                OR (?3 IS NOT NULL AND closed_at >= ?3)
                OR name IN (SELECT name FROM jobs WHERE state='done'
                            ORDER BY closed_at DESC, created_at DESC, name DESC LIMIT ?2))
         ORDER BY created_at, name"
    ))?;
    let jobs = stmt
        .query_map(params![only, done_limit, done_since], message::job_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for r in jobs {
        let (uh, oldest_uh): (i64, Option<i64>) = conn.query_row(
            "SELECT count(*), min(created_at) FROM messages WHERE job=?1 AND recipient='lead' AND read_at IS NULL",
            params![r.name],
            |x| Ok((x.get(0)?, x.get(1)?)),
        )?;
        let uf: i64 = conn.query_row(
            "SELECT count(*) FROM messages WHERE job=?1 AND recipient='banto' AND read_at IS NULL",
            params![r.name],
            |x| x.get(0),
        )?;
        let (ua, oldest_ua) = message::unanswered(conn, Some(&r.name))?;
        let (ud, oldest_ud): (i64, Option<i64>) = conn.query_row(
            &format!(
                "SELECT count(*), min(created_at) FROM messages m WHERE {} AND m.job=?1",
                deliver::UNDELIVERED_WHERE
            ),
            params![r.name],
            |x| Ok((x.get(0)?, x.get(1)?)),
        )?;
        let bound: i64 = conn.query_row(
            "SELECT count(*) FROM terms WHERE job=?1 AND role='lead' AND session_id IS NOT NULL",
            params![r.name],
            |x| x.get(0),
        )?;
        let closing_since: Option<i64> = if r.state == "closing" {
            conn.query_row(
                "SELECT max(at) FROM events WHERE job=?1 AND ev='transition'
                   AND json_extract(data, '$.to')='closing'",
                params![r.name],
                |x| x.get(0),
            )?
        } else {
            None
        };
        let mcp = crate::records::mcp_allowed(conn, &r.name)?;
        let web = crate::records::web_allowed(conn, &r.name)?;
        let artifact = crate::records::artifact_allowed(conn, &r.name)?;
        out.push(JobSummary {
            mcp,
            web,
            artifact,
            closing_since,
            state_label: state_label(&r.state).to_string(),
            name: r.name,
            short: r.short,
            kind: r.kind,
            state: r.state,
            note: r.note,
            epoch: r.epoch,
            wait_ok: r.wait_ok,
            unread_to_lead: uh,
            oldest_unread_to_lead: oldest_uh,
            unread_to_banto: uf,
            unanswered: ua,
            oldest_unanswered: oldest_ua.map(|o| o.at),
            oldest_unanswered_id: oldest_ua.map(|o| o.id),
            bound: bound > 0,
            undelivered: ud,
            oldest_undelivered: oldest_ud,
        });
    }
    Ok(Summary {
        schema: crate::ledger::meta_require(conn, crate::ledger::META_SCHEMA_VERSION)?,
        generated_at: timefmt::now_ms(),
        banto: context::banto_term(conn)?,
        banto_unread: message::unread_count(conn, "banto", None)?,
        banto_watch: context::banto_watch_problem(conn)?,
        jobs: out,
    })
}

/// One line per job (`<job> <state> <word> [! drift]`).
pub fn brief_line(r: &JobSummary, now: i64) -> String {
    let mut s = format!("{} {}", r.name, r.state_label);
    if !r.note.is_empty() {
        s.push_str(&format!(" — {}", r.note));
    }
    let mut marks = Vec::new();
    if r.unread_to_lead > 0 {
        let m = r
            .oldest_unread_to_lead
            .map(|t| timefmt::minutes_since(t, now))
            .unwrap_or(0);
        marks.push(format!(
            "lead unread: {} (oldest {m} min)",
            r.unread_to_lead
        ));
    }
    if r.unread_to_banto > 0 {
        marks.push(format!("banto unread: {}", r.unread_to_banto));
    }
    if r.unanswered > 0 {
        let m = match (r.oldest_unanswered, r.oldest_unanswered_id) {
            (Some(at), Some(id)) => message::Oldest { at, id }.label(now),
            _ => "0 min".into(),
        };
        marks.push(format!("unanswered: {} (oldest {m})", r.unanswered));
    }
    if r.undelivered > 0 {
        let m = r
            .oldest_undelivered
            .map(|t| timefmt::minutes_since(t, now))
            .unwrap_or(0);
        marks.push(format!("undelivered {m} min ({})", r.undelivered));
    }
    if !r.bound && !matches!(r.state.as_str(), "done" | "held") {
        marks.push("no binding".into());
    }
    if let Some(t) = r.closing_since
        && now - t >= crate::limits::CLOSING_STALE_MS
    {
        marks.push(format!(
            "closing for {} min (if the lead terminal is live, ask it to run {BIN} finish again; if it is down, {BIN} reopen)",
            timefmt::minutes_since(t, now)
        ));
    }
    if !marks.is_empty() {
        s.push_str(&format!(" ! {}", marks.join("; ")));
    }
    s
}

pub fn render_status(s: &Summary, brief: bool) -> String {
    let now = s.generated_at;
    let mut out = String::new();
    for r in &s.jobs {
        out.push_str(&brief_line(r, now));
        out.push('\n');
        if !brief {
            out.push_str(&format!(
                "  short={} kind={} epoch={}{}{}{}{}\n",
                r.short,
                r.kind,
                r.epoch,
                if r.wait_ok { " wait-ok" } else { "" },
                if r.mcp { " MCP-ok" } else { "" },
                if r.web { " Web-ok" } else { "" },
                if r.artifact { " Artifact-ok" } else { "" }
            ));
        }
    }
    if s.jobs.is_empty() {
        out.push_str("No active jobs\n");
    }
    match &s.banto {
        Some(t) => {
            if !brief || s.banto_unread > 0 {
                out.push_str(&format!(
                    "Banto: terminal {t}, unread: {}\n",
                    s.banto_unread
                ));
            }
        }
        None => out.push_str(&format!("Banto not registered ({BIN} banto register)\n")),
    }
    if let Some(why) = &s.banto_watch {
        out.push_str(&format!(
            "Banto watcher: not running ({why}. Run {BIN} banto register again from the Bash of the banto's claude)\n"
        ));
    }
    out
}

/// Writes status.txt with tmp→rename (for display only; never read back).
pub fn write_status_file(l: &mut Ledger) -> Res<()> {
    let s = l.read(|tx| summary(tx, None, false))?;
    let mut text = format!(
        "{BIN} status (display only; the source of truth is the ledger {}) Updated {}\n",
        names::DB_FILE,
        timefmt::local_full(s.generated_at)
    );
    text.push_str(&render_status(&s, false));
    let path = l.root.join(names::STATUS_FILE);
    let tmp = l
        .root
        .join(format!("{}.tmp.{}", names::STATUS_FILE, std::process::id()));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// The head of a job (the ID, state, project and rollback lines) and its task table, shared by the summary and the
/// full view of show. `gone` holds the terminals that hc says ended or does not know (their rows show gone;
/// [`crate::deliver::gone_terms`]).
fn job_head(conn: &Connection, r: &JobSummary, now: i64) -> Res<String> {
    let name = r.name.as_str();
    let mut out = String::new();
    out.push_str(&format!(
        "job={} short={} kind={} epoch={} wait-ok={}{}{}{}\n",
        r.name,
        r.short,
        r.kind,
        r.epoch,
        if r.wait_ok { "yes" } else { "no" },
        if r.mcp { " MCP-ok" } else { "" },
        if r.web { " Web-ok" } else { "" },
        if r.artifact { " Artifact-ok" } else { "" }
    ));
    out.push_str(&format!("{}\n", brief_line(r, now)));
    if let Some(full) = crate::records::get_job_full(conn, name)? {
        let mut line = format!("project={}", full.project);
        if let Some(x) = &full.repo {
            line.push_str(&format!(" repo={x}"));
        }
        if let Some(x) = &full.branch {
            line.push_str(&format!(" branch={x}"));
        }
        if let Some(x) = &full.base {
            line.push_str(&format!(" base={x}"));
        }
        if let Some(x) = &full.result {
            line.push_str(&format!(" result={}", crate::lifecycle::result_label(x)));
        }
        if let Some(x) = &full.pr_url {
            line.push_str(&format!(" PR={x}"));
        }
        line.push_str(&format!(
            " surface={}",
            crate::records::surface_of(conn, name)?
        ));
        out.push_str(&format!("{line}\n"));
    }
    if let Some(x) = crate::records::get_rollback(conn, name)? {
        out.push_str(&format!("Rollback: {x}\n"));
    }

    out.push_str("\nTasks:\n");
    let tasks = crate::records::list_tasks(conn, name)?;
    for t in &tasks {
        out.push_str(&format!(
            "  {} wave={} review={} verify={}{}{}\n",
            t.task,
            t.wave.map(|w| w.to_string()).unwrap_or_else(|| "-".into()),
            if t.review { "yes" } else { "no" },
            t.verify,
            t.worker
                .as_deref()
                .map(|d| format!(" term={d}"))
                .unwrap_or_default(),
            if t.merged_at.is_some() { " merged" } else { "" }
        ));
    }
    if tasks.is_empty() {
        out.push_str("  (none)\n");
    }
    Ok(out)
}

/// The job's messages, by ID.
fn job_messages(conn: &Connection, name: &str) -> Res<Vec<message::MessageRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {} FROM messages WHERE job=?1 ORDER BY id",
        message::MESSAGE_COLS
    ))?;
    let messages = stmt
        .query_map(params![name], message::message_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(messages)
}

/// One line per message (head, unread/read/done, the first line of the body).
fn push_message_lines(out: &mut String, messages: &[message::MessageRow]) {
    for m in messages {
        let st = match (m.read_at, m.done_at) {
            (None, _) => "unread",
            (Some(_), None) => "read",
            (Some(_), Some(_)) => "done",
        };
        let first = m.body.lines().next().unwrap_or("");
        let first = message::cut_at(first, 120);
        out.push_str(&format!("  {} [{st}] {first}\n", message::render_header(m)));
    }
    if messages.is_empty() {
        out.push_str("  (none)\n");
    }
}

/// The default (summary) of `show <job>`: the state, the task table and the messages that are not done. Declarations,
/// terminals, done messages and events are only in [`render_job`] (`--full`).
pub fn render_job_summary(conn: &Connection, name: &str) -> Res<String> {
    let s = summary(conn, Some(name), true)?;
    let Some(r) = s.jobs.first() else {
        return Ok(String::new());
    };
    let mut out = job_head(conn, r, s.generated_at)?;
    let open: Vec<_> = job_messages(conn, name)?
        .into_iter()
        .filter(|m| m.done_at.is_none())
        .collect();
    out.push_str("\nMessage (not done):\n");
    push_message_lines(&mut out, &open);
    Ok(out)
}

pub fn render_job(
    conn: &Connection,
    name: &str,
    all_events: bool,
    gone: &std::collections::HashSet<String>,
) -> Res<String> {
    let s = summary(conn, Some(name), true)?;
    let Some(r) = s.jobs.first() else {
        return Ok(String::new());
    };
    let now = s.generated_at;
    let mut out = if r.note.is_empty() {
        format!("{}\n", r.state_label)
    } else {
        format!("{} — {}\n", r.state_label, r.note)
    };
    out.push_str(&job_head(conn, r, now)?);
    out.push_str("\nDeclaration:\n");
    match crate::records::get_declare(conn, name)? {
        Some(d) => out.push_str(&format!(
            "  paths={} shared={}\n",
            if d.paths.is_empty() {
                "-".to_string()
            } else {
                d.paths.join(",")
            },
            if d.shared.is_empty() {
                "-".to_string()
            } else {
                d.shared.join(",")
            }
        )),
        None => out.push_str("  (none)\n"),
    }
    let terms = crate::records::terms_of(conn, name)?;
    if !terms.is_empty() {
        out.push_str("\nTerminals:\n");
        for t in &terms {
            out.push_str(&format!(
                "  {} {} state={} bound={}\n",
                t.name,
                t.role,
                if gone.contains(&t.name) {
                    "gone"
                } else {
                    t.status.as_deref().unwrap_or("-")
                },
                if t.bound { "yes" } else { "no" }
            ));
        }
    }

    out.push_str("\nMessage:\n");
    push_message_lines(&mut out, &job_messages(conn, name)?);

    let limit: i64 = if all_events {
        -1
    } else {
        crate::jsonout::SHOW_EVENTS
    };
    out.push_str(&format!(
        "\nevents ({}):\n",
        if all_events {
            "all".to_string()
        } else {
            format!("latest {}", crate::jsonout::SHOW_EVENTS)
        }
    ));
    let mut stmt = conn.prepare(
        "SELECT seq, at, actor, ev, data FROM (
           SELECT seq, at, actor, ev, data FROM events WHERE job=?1 ORDER BY seq DESC LIMIT ?2
         ) ORDER BY seq",
    )?;
    let evs = stmt
        .query_map(params![name, limit], |x| {
            Ok(format!(
                "  {} {} {} {} {}",
                x.get::<_, i64>(0)?,
                timefmt::local_full(x.get(1)?),
                x.get::<_, String>(2)?,
                x.get::<_, String>(3)?,
                x.get::<_, String>(4)?
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for e in evs {
        out.push_str(&e);
        out.push('\n');
    }
    Ok(out)
}

/// The ledger version line (for version and doctor).
pub fn schema_line(conn: &Connection) -> Res<String> {
    let v = crate::ledger::meta_require(conn, crate::ledger::META_SCHEMA_VERSION)?;
    Ok(format!(
        "ledger schema {v} (this {BIN}: {})",
        ledger::schema_version()
    ))
}
