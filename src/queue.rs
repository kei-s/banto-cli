//! `bnt queue add|list|next` (banto) and the tie to `bnt start --from-queue <ID>`.
//!
//! - add: puts the same arguments as start (checked by the same parser), the job text (stdin) and a reason in the queue
//!   table
//! - list: the queued items, oldest first (`--all` adds the started and cancelled ones)
//! - cancel: cancels an item not started yet, with a reason. The cancel is written only in events (ev=queue,
//!   op=cancel); the shape of the queue table does not change (no ledger migration, and the UI reads it from events)
//! - next: when the concurrency limit has room, shows the first item that is neither started nor cancelled (items that
//!   would stop on an overlap with a running job's declaration are skipped). Overlaps between kind repo jobs are not
//!   skipped; they are shown with a notice (later items of the same repo are shown too; set the order with `--after`).
//!   It does not start anything (`bnt start --from-queue <ID>` starts it and writes the started
//!   job's name in `started`)
//! - hold, unhold: the banto's mark to put an item back on purpose. Like cancel it is written only in events (ev=queue,
//!   op=hold|unhold), and the last hold or unhold decides (the queue table and SCHEMA do not change). next skips held
//!   items and the watcher does not wake for them. A hold whose reason starts with `after:<job name|q<ID>|#<PR>>[,…]`,
//!   `until:<YYYY-MM-DD[THH:MM]>` (local time) or both (`after:a until:2026-12-05T09:00 text`, either order) counts as
//!   none once all named jobs have finished and the time has come ([`hold_check`]), and that is written once per item
//!   in events (ev=queue-after-released). hold checks the after: names with the rule of `queue add --after`
//!   ([`resolve_after`]) and refuses a time it cannot read, so the stored reason is already checked
//! - The watcher's wake ([`wake_check`], [`mark_woken`], [`clear_woken`]): wakes the banto when there is room and next
//!   would show an item that can start

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use crate::config::Config;
use crate::ctx::{Args, no_args, open_ctx, read_body};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::external::{append_external, load_external_file, split_external_file};
use crate::ledger::Ledger;
use crate::lifecycle;
use crate::message;
use crate::names::{self, BIN, NEXT_MARK as NEXT};
use crate::records::{self, JobState, first_line};
use crate::startargs::{StartArgs, parse_start};
use crate::timefmt;

#[derive(Debug, Clone)]
pub struct QueueRow {
    pub id: i64,
    pub at: Option<i64>,
    pub args: Vec<String>,
    pub body: String,
    pub reason: Option<String>,
    pub started: Option<String>,
    /// the reason it was cancelled (events op=cancel; None when not cancelled)
    pub cancelled: Option<String>,
    /// the hold mark (the last op=hold|unhold of events is hold)
    pub held: bool,
    /// the reason of the hold (None when not held or without a reason)
    pub hold_reason: Option<String>,
    /// the backlog IDs that close when the job started from this item closes with done and success (`queue add --closes`;
    /// closed ones too)
    pub closes: Vec<i64>,
}

/// Joins the cancels (events ev=queue, op=cancel) to the queue rows.
const FROM: &str = "queue q LEFT JOIN (
    SELECT json_extract(data, '$.id') AS qid, json_extract(data, '$.reason') AS why, max(seq)
      FROM events WHERE ev='queue' AND json_extract(data, '$.op')='cancel' GROUP BY qid
  ) c ON c.qid = q.id
  LEFT JOIN (
    SELECT json_extract(data, '$.id') AS qid, json_extract(data, '$.op') AS op,
           json_extract(data, '$.reason') AS why, max(seq)
      FROM events WHERE ev='queue' AND json_extract(data, '$.op') IN ('hold', 'unhold') GROUP BY qid
  ) h ON h.qid = q.id";
const COLS: &str = "q.id, q.at, q.args, q.body, q.reason, q.started, c.why,
  coalesce(h.op = 'hold', 0), CASE WHEN h.op = 'hold' THEN h.why END,
  (SELECT group_concat(b.id) FROM backlog b WHERE b.closes_q = q.id)";

fn row(r: &rusqlite::Row) -> rusqlite::Result<QueueRow> {
    let args: String = r.get(2)?;
    Ok(QueueRow {
        id: r.get(0)?,
        at: r.get(1)?,
        args: serde_json::from_str(&args).unwrap_or_default(),
        body: r.get(3)?,
        reason: r.get(4)?,
        started: r.get(5)?,
        cancelled: r.get(6)?,
        held: r.get(7)?,
        hold_reason: r.get(8)?,
        closes: {
            let s: Option<String> = r.get(9)?;
            let mut v: Vec<i64> = s
                .as_deref()
                .unwrap_or("")
                .split(',')
                .filter_map(|x| x.parse().ok())
                .collect();
            v.sort_unstable();
            v
        },
    })
}

/// The mark of the line of the first item that queue next can start (the queue ID follows; the e2e scenarios read it).
pub const CAN_START_MARK: &str = "Can start: ";

pub fn parse_qid(s: &str) -> Res<i64> {
    s.parse::<i64>().ok().filter(|i| *i > 0).ok_or_else(|| {
        Fail::usage(
            format!("queue ID is not a number: {s}"),
            format!("the ID is the number at the left of {BIN} queue list"),
        )
    })
}

pub fn get(conn: &Connection, id: i64) -> Res<Option<QueueRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLS} FROM {FROM} WHERE q.id=?1"),
            params![id],
            row,
        )
        .optional()?)
}

/// Checks that it is still queued (not started, not cancelled).
pub fn must_unstarted(q: Option<QueueRow>, id: i64) -> Res<QueueRow> {
    let q = q.ok_or_else(|| missing(id))?;
    if let Some(name) = &q.started {
        return Err(already(id, name));
    }
    if let Some(why) = &q.cancelled {
        return Err(cancelled(id, why));
    }
    Ok(q)
}

fn missing(id: i64) -> Fail {
    Fail::usage(
        format!("no queue {id}"),
        format!("check the ID with {BIN} queue list --all"),
    )
}

fn cancelled(id: i64, why: &str) -> Fail {
    Fail::new(
        Code::Already,
        format!("queue {id} is cancelled (reason: {why})"),
        format!(
            "to start it, queue it again with {BIN} queue add (see it with {BIN} queue list --all)"
        ),
    )
}

fn already(id: i64, name: &str) -> Fail {
    Fail::new(
        Code::Already,
        format!("queue {id} is already started as job {name}"),
        format!(
            "see it with {BIN} show {name} (to start it again, queue it again with {BIN} queue add)"
        ),
    )
}

pub fn list(conn: &Connection, all: bool) -> Res<Vec<QueueRow>> {
    let mut st = conn.prepare(&format!(
        "SELECT {COLS} FROM {FROM} WHERE (?1 OR (q.started IS NULL AND c.qid IS NULL)) ORDER BY q.id"
    ))?;
    let rows = st
        .query_map(params![all], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn add(conn: &Connection, args: &[String], body: &str, reason: Option<&str>) -> Res<i64> {
    conn.execute(
        "INSERT INTO queue(at, args, body, reason) VALUES (?1, ?2, ?3, ?4)",
        params![
            timefmt::now_ms(),
            serde_json::to_string(args)?,
            body,
            reason
        ],
    )?;
    let id = conn.last_insert_rowid();
    message::event(
        conn,
        None,
        "banto",
        "queue",
        &json!({"op": "add", "id": id, "args": args, "reason": reason}),
    )?;
    Ok(id)
}

/// Cancels an item not started yet (writes op=cancel in events). Started or already cancelled is exit 7; missing is
/// exit 2.
pub fn cancel(conn: &Connection, id: i64, reason: &str) -> Res<QueueRow> {
    let q = must_unstarted(get(conn, id)?, id)?;
    message::event(
        conn,
        None,
        "banto",
        "queue",
        &json!({"op": "cancel", "id": id, "reason": reason}),
    )?;
    Ok(q)
}

/// Sets the hold (`on`) or unhold mark. Started, cancelled or already with that mark is exit 7; missing is exit 2.
pub fn set_hold(conn: &Connection, id: i64, on: bool, reason: Option<&str>) -> Res<QueueRow> {
    let q = must_unstarted(get(conn, id)?, id)?;
    if q.held == on {
        let (now, how) = if on {
            ("already on hold", "unhold")
        } else {
            ("not on hold", "hold")
        };
        return Err(Fail::new(
            Code::Already,
            format!("queue {id} is {now}"),
            format!(
                "nothing to do (to change it: {BIN} queue {how} {id}; see the marks with {BIN} queue list)"
            ),
        ));
    }
    let op = if on { "hold" } else { "unhold" };
    message::event(
        conn,
        None,
        "banto",
        "queue",
        &json!({"op": op, "id": id, "reason": reason}),
    )?;
    Ok(q)
}

/// The parsed conditions of a hold reason
/// `[after:<name>[,<name>…]] [until:<time>] <text>[／<another condition>]` (after: and until: in either order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldSpec {
    pub after: Option<AfterSpec>,
    pub until: Option<Until>,
    /// another condition after `／` (with one, it is not removed automatically even when the conditions are met)
    pub other: Option<String>,
}

/// The names of `after:`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AfterSpec {
    /// job names or `q<ID>` (in the order written)
    pub names: Vec<String>,
    /// the list of names ends with `,` and no name follows (it cannot be read, so it is not removed)
    pub malformed: bool,
}

/// The time of `until:`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Until {
    /// epoch ms ([`timefmt::parse_local`])
    At(i64),
    /// not a time [`timefmt::parse_local`] reads (it is not removed)
    Unreadable,
}

/// Reads the reason text. None (an ordinary hold) when it starts with neither `after:` with a name (or a broken list)
/// nor `until:`. See [`read_after`] for the names.
pub fn parse_hold(reason: &str) -> Option<HoldSpec> {
    read_hold(reason).map(|(h, _)| h)
}

/// [`parse_hold`] and the byte range of the after: names in `reason`.
fn read_hold(reason: &str) -> Option<(HoldSpec, Option<std::ops::Range<usize>>)> {
    let sep = names::QUEUE_AFTER_OTHER_SEP;
    let mut rest = reason.trim_start();
    let mut after = None;
    let mut span = None;
    let mut until = None;
    for _ in 0..2 {
        if after.is_none()
            && let Some(r) = rest.strip_prefix(names::QUEUE_AFTER_PREFIX)
        {
            let r = r.trim_start();
            let at = reason.len() - r.len();
            let (a, r) = read_after(r);
            span = a.is_some().then(|| at..reason.len() - r.len());
            after = a;
            rest = r.trim_start();
        } else if until.is_none()
            && let Some(r) = rest.strip_prefix(names::QUEUE_UNTIL_PREFIX)
        {
            let end = r
                .find(|c: char| c.is_whitespace() || c == sep)
                .unwrap_or(r.len());
            until = Some(timefmt::parse_local(&r[..end]).map_or(Until::Unreadable, Until::At));
            rest = r[end..].trim_start();
        } else {
            break;
        }
    }
    if after.is_none() && until.is_none() {
        return None;
    }
    let other = rest.split_once(sep).map(|(_, o)| o.trim().to_string());
    Some((
        HoldSpec {
            after,
            until,
            other,
        },
        span,
    ))
}

/// Reads the names after `after:` and returns them with the rest. None when there is no name (and the list is not
/// broken). Spaces right after `after:` are allowed. A name runs up to a space, `,` or `／`, and spaces around `,`
/// continue the list (`after:a, b text` is a and b). A list that ends after `,` or meets `／` is `malformed`. Empty names
/// (`a,,b`) are dropped.
fn read_after(mut rest: &str) -> (Option<AfterSpec>, &str) {
    let sep = names::QUEUE_AFTER_OTHER_SEP;
    let mut names = Vec::new();
    let mut malformed = false;
    loop {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == ',' || c == sep)
            .unwrap_or(rest.len());
        if end > 0 {
            names.push(rest[..end].to_string());
        }
        let after = rest[end..].trim_start();
        let Some(next) = after.strip_prefix(',') else {
            rest = &rest[end..];
            break;
        };
        rest = next.trim_start();
        if rest.is_empty() || rest.starts_with(sep) {
            malformed = true;
            break;
        }
    }
    if names.is_empty() && !malformed {
        return (None, rest);
    }
    (Some(AfterSpec { names, malformed }), rest)
}

/// Checks the reason of `queue hold` and `backlog hold` (inside its write transaction): an unreadable list of after:
/// names or until: time is exit 2, and the after: names go through [`resolve_after`] (a title becomes its `q<ID>` in
/// the stored reason). Returns the reason to store and the rewrites.
pub fn hold_reason(
    conn: &Connection,
    reason: &str,
    project: Option<&str>,
) -> Res<(String, Resolved)> {
    let Some((h, span)) = read_hold(reason) else {
        return Ok((reason.to_string(), Vec::new()));
    };
    let until = names::QUEUE_UNTIL_PREFIX;
    let form = format!(
        "write {}<job|{}<ID>|{}<PR>|queued title>[,…] and/or {until}<YYYY-MM-DD[THH:MM]> (local time) before the text",
        names::QUEUE_AFTER_PREFIX,
        names::QUEUE_AFTER_QID_PREFIX,
        names::QUEUE_AFTER_PR_PREFIX
    );
    if h.until == Some(Until::Unreadable) {
        return Err(Fail::usage(
            format!("cannot read the {until} time in the reason (not held)"),
            form,
        ));
    }
    let (Some(a), Some(span)) = (h.after, span) else {
        return Ok((reason.to_string(), Vec::new()));
    };
    if a.malformed {
        return Err(Fail::usage(
            format!(
                "cannot read the {} names in the reason (not held)",
                names::QUEUE_AFTER_PREFIX
            ),
            form,
        ));
    }
    let (out, resolved) = resolve_after(conn, &a.names, AfterFrom::Hold, project)?;
    if resolved.is_empty() {
        return Ok((reason.to_string(), resolved));
    }
    let r = format!(
        "{}{}{}",
        &reason[..span.start],
        out.join(","),
        &reason[span.end..]
    );
    Ok((r, resolved))
}

/// The state of one after name.
#[derive(Debug, Clone, PartialEq, Eq)]
enum NameState {
    /// finished (the name of the started job)
    Done(String),
    /// not yet (the word shown)
    Pending(String),
    /// ended without success: a job done with failure or abort, or a cancelled `q<ID>` (the word shown, with the
    /// outcome)
    Ended(String),
    /// not in the ledger
    Missing,
}

/// A job has finished when its state is done (finish done) and its result is success. done with failure or abort has
/// ended without success; held, waiting and active are not yet.
fn job_state(conn: &Connection, name: &str) -> Res<NameState> {
    let r: Option<(JobState, Option<String>)> = conn
        .query_row(
            "SELECT state, result FROM jobs WHERE name=?1",
            params![name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match r {
        None => NameState::Missing,
        Some((s, res))
            if s == JobState::Done
                && lifecycle::stored_outcome(res.as_deref())
                    == Some(lifecycle::Outcome::Success) =>
        {
            NameState::Done(name.to_string())
        }
        Some((s, Some(res))) if s == JobState::Done => {
            NameState::Ended(format!("{}, {}", s.label(), lifecycle::result_label(&res)))
        }
        Some((s, _)) => NameState::Pending(s.label().to_string()),
    })
}

/// The queue ID of a `q<ID>` name (`q3` → 3); None for any other word (a job name).
pub fn qref(name: &str) -> Option<i64> {
    name.strip_prefix(names::QUEUE_AFTER_QID_PREFIX)
        .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|d| d.parse::<i64>().ok())
}

fn name_state(conn: &Connection, name: &str) -> Res<NameState> {
    let Some(qid) = qref(name) else {
        return job_state(conn, name);
    };
    let Some(q) = get(conn, qid)? else {
        return Ok(NameState::Missing);
    };
    Ok(match (&q.started, &q.cancelled) {
        (Some(job), _) => match job_state(conn, job)? {
            NameState::Pending(w) => NameState::Pending(format!("{job}, {w}")),
            NameState::Ended(w) => NameState::Ended(format!("{job}, {w}")),
            other @ (NameState::Done(_) | NameState::Missing) => other,
        },
        (None, Some(_)) => NameState::Ended("cancelled".into()),
        (None, None) => NameState::Pending("not started yet".into()),
    })
}

/// The PR number of a `#<PR>` name (`#127` → 127); None for any other word (`#` followed by anything but digits stays
/// an unknown name).
fn pr_ref(name: &str) -> Option<u64> {
    name.strip_prefix(names::QUEUE_AFTER_PR_PREFIX)
        .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|d| d.parse::<u64>().ok())
}

/// What an after name was rewritten from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedFrom {
    /// the title of one queued item (to its `q<ID>`)
    Title,
    /// the PR number of one job (to its name)
    Pr,
}

/// One rewrite of an after name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolve {
    /// the name as written
    pub name: String,
    /// the name stored
    pub to: String,
    pub from: ResolvedFrom,
}

impl Resolve {
    /// The line that reports the rewrite (`place`: `--after` or `after:`).
    pub fn line(&self, place: &str) -> String {
        let what = match self.from {
            ResolvedFrom::Title => "a queued title",
            ResolvedFrom::Pr => "the PR of a job",
        };
        format!(
            "Resolved: {} in {place} is {what}, so {}",
            self.name, self.to
        )
    }
}

/// How `--after` names were rewritten.
pub type Resolved = Vec<Resolve>;

/// The names of the jobs whose PR has number `n` (in name order). When two or more do, only the ones whose PR is in a
/// repo (`<owner>/<repo>`) where a job of `project` has a PR are kept, if that leaves exactly one; else all of them
/// (the caller refuses two or more). Reads only the ledger, never GitHub.
fn pr_matches(conn: &Connection, n: u64, project: Option<&str>) -> Res<Vec<String>> {
    let mut st = conn
        .prepare("SELECT name, project, pr_url FROM jobs WHERE pr_url IS NOT NULL ORDER BY name")?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let all: Vec<_> = rows
        .iter()
        .filter(|(_, _, u)| crate::flow::pr_number(u) == Some(n))
        .collect();
    let names = |v: &[&(String, String, String)]| v.iter().map(|(j, _, _)| j.clone()).collect();
    if all.len() < 2 {
        return Ok(names(&all));
    }
    let repos: Vec<&str> = rows
        .iter()
        .filter(|(_, p, _)| Some(p.as_str()) == project)
        .filter_map(|(_, _, u)| crate::flow::pr_repo(u))
        .collect();
    let near: Vec<_> = all
        .iter()
        .copied()
        .filter(|(_, _, u)| crate::flow::pr_repo(u).is_some_and(|r| repos.contains(&r)))
        .collect();
    Ok(if near.len() == 1 {
        names(&near)
    } else {
        names(&all)
    })
}

/// The IDs of queued items whose title (the theme of start: the part after the date of the job name) matches `name`
/// (cancelled ones left out).
fn title_matches(conn: &Connection, name: &str) -> Res<Vec<i64>> {
    Ok(list(conn, true)?
        .into_iter()
        .filter(|q| q.cancelled.is_none())
        .filter(|q| parse_start(&q.args).is_ok_and(|a| a.theme == name))
        .map(|q| q.id)
        .collect())
}

/// Where the after names come from (only the words of the refusal differ).
#[derive(Debug, Clone, Copy)]
enum AfterFrom {
    /// `queue add --after`
    Add,
    /// the `after:` of a `queue hold` reason
    Hold,
}

/// Checks the names of `queue add --after` and of a `queue hold` reason. Job names and existing `q<ID>` stay; a name
/// that matches the title of exactly one queued item becomes that `q<ID>`; a `#<PR>` becomes the name of the one job
/// whose PR has that number ([`pr_matches`], with `project`: the project of the item that waits, when known). Any name
/// that matches nothing, the titles of two or more items or two or more jobs is exit 2 (the caller's transaction rolls
/// back). Returns (the list after the rewrite, the rewrites).
fn resolve_after(
    conn: &Connection,
    after: &[String],
    from: AfterFrom,
    project: Option<&str>,
) -> Res<(Vec<String>, Resolved)> {
    let (flag, outcome) = match from {
        AfterFrom::Add => (format!("--{}", names::QUEUE_AFTER_FLAG), "not queued"),
        AfterFrom::Hold => (names::QUEUE_AFTER_PREFIX.to_string(), "not held"),
    };
    let qp = names::QUEUE_AFTER_QID_PREFIX;
    let mut out: Vec<String> = Vec::new();
    let mut resolved = Vec::new();
    let mut missing = Vec::new();
    let mut ambiguous = Vec::new();
    let mut pr_ambiguous = Vec::new();
    for n in after {
        // a job name never starts with the PR prefix, so a #<PR> is not tried as a job name
        let r = if let Some(pr) = pr_ref(n) {
            match pr_matches(conn, pr, project)?.as_slice() {
                [job] => {
                    resolved.push(Resolve {
                        name: n.clone(),
                        to: job.clone(),
                        from: ResolvedFrom::Pr,
                    });
                    job.clone()
                }
                [] => {
                    missing.push(n.clone());
                    continue;
                }
                jobs => {
                    pr_ambiguous.push(format!("{n} (candidates: {})", jobs.join(", ")));
                    continue;
                }
            }
        } else if name_state(conn, n)? != NameState::Missing {
            n.clone()
        } else {
            match title_matches(conn, n)?.as_slice() {
                [id] => {
                    let q = format!("{qp}{id}");
                    resolved.push(Resolve {
                        name: n.clone(),
                        to: q.clone(),
                        from: ResolvedFrom::Title,
                    });
                    q
                }
                [] => {
                    missing.push(n.clone());
                    continue;
                }
                ids => {
                    let c = ids.iter().map(|i| format!("{qp}{i}")).collect::<Vec<_>>();
                    ambiguous.push(format!("{n} (candidates: {})", c.join(", ")));
                    continue;
                }
            }
        };
        if !out.contains(&r) {
            out.push(r);
        }
    }
    if missing.is_empty() && ambiguous.is_empty() && pr_ambiguous.is_empty() {
        return Ok((out, resolved));
    }
    let pp = names::QUEUE_AFTER_PR_PREFIX;
    let mut msg = Vec::new();
    if !missing.is_empty() {
        msg.push(format!(
            "{flag} names that match no job name, {qp}<ID>, job PR ({pp}<PR>) or queued title: {}",
            missing.join(", ")
        ));
    }
    if !pr_ambiguous.is_empty() {
        msg.push(format!(
            "{flag} PR numbers that match the PRs of two or more jobs: {}",
            pr_ambiguous.join(", ")
        ));
    }
    if !ambiguous.is_empty() {
        msg.push(format!(
            "{flag} titles that match two or more queued items: {}",
            ambiguous.join(", ")
        ));
    }
    let fix = if pr_ambiguous.is_empty() {
        format!(
            "find the ID with {BIN} queue list --all and run again with {flag} {qp}<ID> (for a job, use the name in {BIN} status as is)"
        )
    } else {
        format!(
            "run again with {flag} <job name> (one of the candidates) in place of {pp}<PR>; for a queued item, {flag} {qp}<ID> from {BIN} queue list --all"
        )
    };
    Err(Fail::usage(format!("{} ({outcome})", msg.join(". ")), fix))
}

/// When the after: names of a hold count as met.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterRule {
    /// every name finished with success (the queue: a queued start must not run after its prerequisite failed)
    Success,
    /// every name ended, with any outcome (the backlog: the banto is woken and decides with the outcome)
    Ended,
}

/// The check of a hold with after: or until:.
#[derive(Debug, Clone)]
pub struct HoldCheck {
    pub spec: HoldSpec,
    /// when the after: names count as met
    pub rule: AfterRule,
    /// the names of finished jobs (`q<ID>` rewritten to the name of the job it started)
    pub done: Vec<String>,
    /// the names not yet finished (`name (state)`)
    pub pending: Vec<String>,
    /// the names that ended without success (`name (state, outcome)`)
    pub ended: Vec<String>,
    /// the names not found in the ledger
    pub missing: Vec<String>,
    /// epoch ms of the check (compared with until:)
    pub now: i64,
}

impl HoldCheck {
    /// Whether the after: names (if any) are met by the rule.
    fn after_met(&self) -> bool {
        let ended_ok = match self.rule {
            AfterRule::Success => self.ended.is_empty(),
            AfterRule::Ended => true,
        };
        self.spec.after.as_ref().is_none_or(|a| {
            !a.malformed && self.pending.is_empty() && self.missing.is_empty() && ended_ok
        })
    }

    /// Whether the until: time (if any) has come.
    fn until_met(&self) -> bool {
        match self.spec.until {
            None => true,
            Some(Until::At(t)) => self.now >= t,
            Some(Until::Unreadable) => false,
        }
    }

    /// Whether the hold counts as none (every condition is met and there is no other condition).
    pub fn released(&self) -> bool {
        self.after_met() && self.until_met() && self.spec.other.is_none()
    }

    /// Whether every after: name ended and at least one without success, and none is still pending or missing: with
    /// [`AfterRule::Success`] such a hold is never released by itself ([`end_wake`]).
    pub fn after_failed(&self) -> bool {
        self.spec.after.as_ref().is_some_and(|a| !a.malformed)
            && self.pending.is_empty()
            && self.missing.is_empty()
            && !self.ended.is_empty()
    }

    /// The state shown in list and next.
    pub fn note(&self) -> String {
        let mut v = Vec::new();
        if self.spec.after.as_ref().is_some_and(|a| a.malformed) {
            v.push("cannot read the after names (no name after `,`)".to_string());
        }
        if !self.missing.is_empty() {
            v.push(format!(
                "after names not found: {}",
                self.missing.join(", ")
            ));
        }
        match self.rule {
            AfterRule::Success => {
                let waiting = [self.pending.as_slice(), self.ended.as_slice()].concat();
                if !waiting.is_empty() {
                    v.push(format!("after waiting for: {}", waiting.join(", ")));
                }
            }
            AfterRule::Ended => {
                if !self.pending.is_empty() {
                    v.push(format!("after waiting for: {}", self.pending.join(", ")));
                }
                if !self.ended.is_empty() {
                    v.push(format!(
                        "after ended without success: {}",
                        self.ended.join(", ")
                    ));
                }
            }
        }
        match self.spec.until {
            Some(Until::Unreadable) => v.push("cannot read the until time".to_string()),
            Some(Until::At(t)) if self.now < t => {
                v.push(format!("until {}", timefmt::local_full(t)));
            }
            _ => {}
        }
        if v.is_empty() {
            let met = [
                self.spec.after.as_ref().map(|_| "after done"),
                self.spec.until.map(|_| "until passed"),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ");
            match &self.spec.other {
                Some(o) => v.push(format!("{met}, other condition left ({o})")),
                None => v.push(format!("{met} (the hold counts as off)")),
            }
        }
        v.join(". ")
    }
}

/// Checks a held item whose reason has after: or until: (None when not held or an ordinary hold).
pub fn hold_check(conn: &Connection, q: &QueueRow) -> Res<Option<HoldCheck>> {
    let Some(spec) = q
        .held
        .then_some(q.hold_reason.as_deref())
        .flatten()
        .and_then(parse_hold)
    else {
        return Ok(None);
    };
    check_spec(conn, spec, AfterRule::Success).map(Some)
}

/// Checks the after: names and the until: time of `spec` now (the queue's holds and the backlog's,
/// `crate::backlog`), met by `rule`.
pub fn check_spec(conn: &Connection, spec: HoldSpec, rule: AfterRule) -> Res<HoldCheck> {
    let mut c = HoldCheck {
        spec,
        rule,
        done: Vec::new(),
        pending: Vec::new(),
        ended: Vec::new(),
        missing: Vec::new(),
        now: timefmt::now_ms(),
    };
    let names = c
        .spec
        .after
        .as_ref()
        .map(|a| a.names.clone())
        .unwrap_or_default();
    for n in &names {
        match name_state(conn, n)? {
            NameState::Done(r) => c.done.push(r),
            NameState::Pending(w) => c.pending.push(format!("{n} ({w})")),
            NameState::Ended(w) => c.ended.push(format!("{n} ({w})")),
            NameState::Missing => c.missing.push(n.clone()),
        }
    }
    Ok(c)
}

/// Whether the hold is in effect (held, and not removed by its after: and until: conditions).
pub fn hold_effective(q: &QueueRow, check: Option<&HoldCheck>) -> bool {
    q.held && !check.is_some_and(HoldCheck::released)
}

fn after_recorded(conn: &Connection, id: i64) -> Res<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE ev=?1 AND json_extract(data, '$.id')=?2",
        params![names::QUEUE_AFTER_RELEASED_EVENT, id],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// The queued, held items removed by after: or until: that are not recorded in events yet.
pub fn pending_released(conn: &Connection) -> Res<Vec<(i64, HoldCheck)>> {
    let mut out = Vec::new();
    for q in list(conn, false)? {
        if let Some(a) = hold_check(conn, &q)?
            && a.released()
            && !after_recorded(conn, q.id)?
        {
            out.push((q.id, a));
        }
    }
    Ok(out)
}

/// Writes the items removed by after: or until: in events once (it looks again inside the write transaction, so next and the
/// watcher looking at the same time never write twice). Returns how many it wrote.
pub fn record_released(conn: &Connection) -> Res<usize> {
    let rel = pending_released(conn)?;
    for (id, a) in &rel {
        message::event(
            conn,
            None,
            "banto",
            names::QUEUE_AFTER_RELEASED_EVENT,
            &json!({
                "id": id,
                "after": a.spec.after.as_ref().map(|x| x.names.clone()).unwrap_or_default(),
                "jobs": a.done,
                "until": match a.spec.until {
                    Some(Until::At(t)) => Some(t),
                    Some(Until::Unreadable) | None => None,
                },
            }),
        )?;
    }
    Ok(rel.len())
}

/// Records any removed items (when reading is enough it takes no write transaction; a failure does not stop next or the
/// watcher).
pub fn note_released(l: &mut Ledger) {
    if l.read(|tx| pending_released(tx))
        .is_ok_and(|v| !v.is_empty())
    {
        let _ = l.write_quiet(|tx| record_released(tx));
    }
}

/// The seq of the hold event of a held item (the last op=hold of events; one wake per hold).
fn hold_seq(conn: &Connection, id: i64) -> Res<Option<i64>> {
    Ok(conn.query_row(
        "SELECT max(seq) FROM events WHERE ev='queue' AND json_extract(data, '$.op')='hold'
         AND json_extract(data, '$.id')=?1",
        params![id],
        |r| r.get(0),
    )?)
}

/// Whether the banto was woken for hold `seq` of item `id` ([`names::QUEUE_HOLD_ENDED_WOKEN_EVENT`]).
fn end_woken(conn: &Connection, id: i64, seq: i64) -> Res<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE ev=?1 AND json_extract(data, '$.id')=?2
         AND json_extract(data, '$.hold')=?3",
        params![names::QUEUE_HOLD_ENDED_WOKEN_EVENT, id, seq],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// The queued items held after jobs that ended without success ([`HoldCheck::after_failed`]) that the banto was not
/// woken for, and the wake text. They stay held.
#[derive(Debug, Clone)]
pub struct EndWake {
    /// (queue ID, seq of its hold)
    pub items: Vec<(i64, i64)>,
    pub lines: Vec<String>,
}

/// The wake for the held items whose after: names ended without success and that were not woken for (None when none).
pub fn end_wake(conn: &Connection) -> Res<Option<EndWake>> {
    end_wake_of(conn, |_| true)
}

/// [`end_wake`] of the holds (queue ID, seq) that `keep` accepts.
fn end_wake_of(conn: &Connection, keep: impl Fn((i64, i64)) -> bool) -> Res<Option<EndWake>> {
    let mut items = Vec::new();
    let mut lines = Vec::new();
    for q in list(conn, false)? {
        let Some(c) = hold_check(conn, &q)?.filter(HoldCheck::after_failed) else {
            continue;
        };
        let Some(seq) = hold_seq(conn, q.id)? else {
            continue;
        };
        if !keep((q.id, seq)) || end_woken(conn, q.id, seq)? {
            continue;
        }
        items.push((q.id, seq));
        let theme = parse_start(&q.args).map(|sa| sa.theme).unwrap_or_default();
        // how each after: job ended, so the banto decides with the outcome
        let ended: Vec<String> = c
            .done
            .iter()
            .map(|j| format!("{j} (done, {})", lifecycle::Outcome::Success.label()))
            .chain(c.ended.iter().cloned())
            .collect();
        lines.push(format!(
            "queue {}{} {theme}: stays held, its after: jobs ended without success ({}); after: jobs ended: {}",
            names::QUEUE_AFTER_QID_PREFIX,
            q.id,
            q.hold_reason.as_deref().unwrap_or_default(),
            ended.join(", ")
        ));
    }
    if items.is_empty() {
        return Ok(None);
    }
    lines.push(format!(
        "{NEXT}see {BIN} queue list, then release it with {BIN} queue unhold <ID>, hold it again with {BIN} queue unhold <ID> and {BIN} queue hold <ID> --reason '<reason>', or cancel it with {BIN} queue cancel <ID> --reason '<reason>'"
    ));
    // one wake text, marked like every text bnt passes to the banto
    let lines = vec![crate::deliver::marked(&lines.join("\n"))];
    Ok(Some(EndWake { items, lines }))
}

/// Writes that the banto was woken for `w`'s holds, so they do not wake it again. It reads them again first (call it
/// inside a write transaction): only a hold that is still the item's hold, ended without success and not woken for
/// gets the mark. Returns the wake of the holds it marked (None when none): the watcher gives only that one.
pub fn mark_end_woken(conn: &Connection, w: &EndWake, actor: &str) -> Res<Option<EndWake>> {
    let Some(now) = end_wake_of(conn, |item| w.items.contains(&item))? else {
        return Ok(None);
    };
    for (id, seq) in &now.items {
        message::event(
            conn,
            None,
            actor,
            names::QUEUE_HOLD_ENDED_WOKEN_EVENT,
            &json!({"id": id, "hold": seq}),
        )?;
    }
    Ok(Some(now))
}

/// Records the started job (called in the same transaction as start; when someone started or cancelled it first, exit 7
/// rolls back).
pub fn mark_started(conn: &Connection, id: i64, name: &str) -> Res<()> {
    // check that it was not cancelled between the read and the write (looked at again inside the same write transaction)
    if let Some(why) = get(conn, id)?.and_then(|q| q.cancelled) {
        return Err(cancelled(id, &why));
    }
    let n = conn.execute(
        "UPDATE queue SET started=?2 WHERE id=?1 AND started IS NULL",
        params![id, name],
    )?;
    if n == 0 {
        let q = get(conn, id)?;
        return Err(match q.and_then(|q| q.started) {
            Some(other) => already(id, &other),
            None => missing(id),
        });
    }
    message::event(
        conn,
        Some(name),
        "banto",
        "queue",
        &json!({"op": "started", "id": id, "job": name}),
    )?;
    Ok(())
}

/// What queue next sees.
#[derive(Debug, Clone)]
pub struct NextPick {
    pub running: u32,
    pub limit: u32,
    /// the first item that can start
    pub pick: Option<QueueRow>,
    /// the hold check, when the first item that can start was released from an after: or until: hold
    pub pick_hold: Option<HoldCheck>,
    /// the overlaps told and let through for the first item that can start
    pub overlaps: Vec<records::Overlap>,
    /// the marker of the jobs that may have done the first item that can start ([`DoneSince::mark`])
    pub pick_done: Option<String>,
    /// the skipped items (ID and reason)
    pub skipped: Vec<(i64, String)>,
    /// how many are still queued (not started)
    pub waiting: usize,
}

/// The concurrency by the ledger count. Jobs waiting for final count, since whether their terminal is live is unknown
/// (never an undercount). start also counts hc's live lead terminals, so start can refuse where this does not.
pub fn pick_next(conn: &Connection, limit: u32) -> Res<NextPick> {
    let running = lifecycle::count_new_root(conn, &HashMap::new())?;
    let rows = list(conn, false)?;
    let waiting = rows.len();
    let mut skipped = Vec::new();
    let mut pick = None;
    let mut pick_hold = None;
    let mut overlaps = Vec::new();
    let mut pick_done = None;
    if running < limit {
        for q in rows {
            let after = hold_check(conn, &q)?;
            if hold_effective(&q, after.as_ref()) {
                let why = match &after {
                    Some(a) => format!(
                        "hold ({}; to undo by hand: {BIN} queue unhold {})",
                        a.note(),
                        q.id
                    ),
                    None => format!(
                        "hold (the banto put it off; to undo: {BIN} queue unhold {})",
                        q.id
                    ),
                };
                skipped.push((q.id, why));
                continue;
            }
            let sa = match parse_start(&q.args) {
                Err(f) => {
                    skipped.push((q.id, format!("the arguments do not pass now ({})", f.msg)));
                    continue;
                }
                Ok(sa) => sa,
            };
            match overlap(conn, &sa)? {
                Err(why) => skipped.push((q.id, why)),
                Ok(o) => {
                    pick_done = done_since_queued(conn, &mut DoneReads::new(conn)?, &q)?.mark();
                    pick = Some(q);
                    pick_hold = after;
                    overlaps = o;
                    break;
                }
            }
        }
    }
    Ok(NextPick {
        running,
        limit,
        pick,
        pick_hold,
        overlaps,
        pick_done,
        skipped,
        waiting,
    })
}

/// Whether it can run next to the running jobs (the same rule as start). Err(reason) when it stops; otherwise the
/// overlaps to tell.
fn overlap(conn: &Connection, sa: &StartArgs) -> Res<Result<Vec<records::Overlap>, String>> {
    let d = sa.declare.clone().unwrap_or_else(|| records::Declare {
        repo: sa.repo.clone(),
        ..Default::default()
    });
    // compare under a job name that does not exist yet (a name the rule that skips oneself does not match)
    match records::check_declare(conn, "", sa.kind, &d) {
        Ok(o) => Ok(Ok(o)),
        Err(f) if f.code == Code::Gate => Ok(Err(f.msg)),
        Err(f) => Err(f),
    }
}

/// What an item is checked against: the jobs that ended since it was queued may already have done it ([`done_since`]).
/// Kept apart from [`QueueRow`] so other rows (the backlog) can be checked the same way.
#[derive(Debug, Clone)]
pub struct DoneTarget {
    /// the project of the jobs to look at (None: every project; a backlog item added by hand has none)
    pub project: Option<String>,
    /// epoch ms: only jobs closed at or after it count
    pub since: i64,
    /// the queue ID (a job that names it as `q<ID>` matches)
    pub qid: Option<i64>,
    /// the backlog IDs it closes or names (a job that closed one of them matches)
    pub backlog: Vec<i64>,
    /// its text (a job whose name or PR `#<n>` it names matches)
    pub text: String,
    /// the jobs waited for on purpose (its `after:` names); never a match
    pub skip: Vec<String>,
}

/// Why a job may have done the item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoneWhy {
    /// the job closed (or the queue item it started was linked to) this backlog item, which the item closes or names
    Backlog(i64),
    /// the job's title, a request text or the text of the queue item it started names this backlog item as `B<n>`
    /// (without closing it), which the item closes or names
    NamesBacklog(i64),
    /// the job's title or request text names the item as `q<ID>`
    NamesItem(i64),
    /// the item's text names the job (its name or its PR `#<n>`, as written)
    NamedByItem(String),
}

impl DoneWhy {
    pub fn label(&self) -> String {
        match self {
            DoneWhy::Backlog(b) => format!("both close {}", crate::backlog::fmt_id(*b)),
            DoneWhy::NamesBacklog(b) => format!("the job names {}", crate::backlog::fmt_id(*b)),
            DoneWhy::NamesItem(q) => format!("the job names {}{q}", names::QUEUE_AFTER_QID_PREFIX),
            DoneWhy::NamedByItem(w) => format!("the item names {w}"),
        }
    }
}

/// A job of the same project that ended with success since the item was queued.
#[derive(Debug, Clone)]
pub struct DoneJob {
    pub job: String,
    /// the first line of its first request (its theme when it has none)
    pub title: String,
    /// empty for a weak match
    pub why: Vec<DoneWhy>,
}

impl DoneJob {
    pub fn line(&self) -> String {
        let why = self
            .why
            .iter()
            .map(DoneWhy::label)
            .collect::<Vec<_>>()
            .join("; ");
        if why.is_empty() {
            format!("{} ({})", self.job, self.title)
        } else {
            format!("{} ({}): {why}", self.job, self.title)
        }
    }
}

/// The jobs that may have done an item: strong ones (with a reason) and weak ones (other jobs of the project ended with
/// success since; at most [`names::DONE_SINCE_WEAK_MAX`]). Both newest first.
#[derive(Debug, Clone, Default)]
pub struct DoneSince {
    pub strong: Vec<DoneJob>,
    pub weak: Vec<DoneJob>,
}

impl DoneSince {
    /// The marker of list and next (None without strong matches).
    pub fn mark(&self) -> Option<String> {
        (!self.strong.is_empty()).then(|| {
            format!(
                "{}{}",
                names::DONE_SINCE_MARK,
                self.strong
                    .iter()
                    .map(|j| j.job.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            )
        })
    }
}

/// The words of `text` cut at every character that is not ASCII alphanumeric and not in `keep`.
fn words<'a>(text: &'a str, keep: &'a [char]) -> impl Iterator<Item = &'a str> + 'a {
    text.split(move |c: char| !c.is_ascii_alphanumeric() && !keep.contains(&c))
        .filter(|w| !w.is_empty())
}

/// What the checks of [`done_since`] read of the ledger, whatever the item: a command makes one and passes it down, so
/// its items do not read the same rows again.
pub struct DoneReads {
    /// the backlog items each queue item is or was linked to (`queue add --closes`: `backlog.closes_q` and the events
    /// op=backlog-link)
    links: HashMap<i64, Vec<i64>>,
    /// the jobs looked at so far, by name
    jobs: HashMap<String, JobFacts>,
}

/// What an ended job did and names ([`job_why`] compares it with an item).
struct JobFacts {
    /// the first line of its first request (its theme when it has none)
    title: String,
    /// the backlog items it closed or the queue item it started is or was linked to
    closed: Vec<i64>,
    /// the other backlog items its title, its requests or the text of the queue item it started name as `B<n>`
    named: Vec<i64>,
    /// the queue items its title or its requests name as `q<ID>`
    queued: Vec<i64>,
}

impl DoneReads {
    pub fn new(conn: &Connection) -> Res<Self> {
        let mut st = conn.prepare(
            "SELECT closes_q AS queue, id FROM backlog WHERE closes_q IS NOT NULL
             UNION SELECT json_extract(data, '$.queue') AS queue, json_extract(data, '$.id') FROM events
              WHERE ev=?1 AND json_extract(data, '$.op')=?2 AND queue IS NOT NULL",
        )?;
        let mut links: HashMap<i64, Vec<i64>> = HashMap::new();
        for r in st.query_map(params![names::BACKLOG_EVENT, names::OP_BACKLOG_LINK], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })? {
            let (qid, id) = r?;
            links.entry(qid).or_default().push(id);
        }
        Ok(Self {
            links,
            jobs: HashMap::new(),
        })
    }

    /// The backlog items queue item `qid` is or was linked to.
    fn linked(&self, qid: i64) -> &[i64] {
        self.links.get(&qid).map_or(&[], Vec::as_slice)
    }

    fn job(&mut self, conn: &Connection, j: &EndedJob) -> Res<&JobFacts> {
        if !self.jobs.contains_key(&j.name) {
            let facts = self.job_facts(conn, j)?;
            self.jobs.insert(j.name.clone(), facts);
        }
        Ok(&self.jobs[&j.name])
    }

    fn job_facts(&self, conn: &Connection, j: &EndedJob) -> Res<JobFacts> {
        let requests = requests_of(conn, &j.name)?;
        let mut closed: Vec<i64> = conn
            .prepare("SELECT id FROM backlog WHERE closed_by=?1")?
            .query_map(params![j.name], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let started: Vec<(i64, String)> = conn
            .prepare("SELECT id, body FROM queue WHERE started=?1")?
            .query_map(params![j.name], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (q, _) in &started {
            closed.extend(self.linked(*q));
        }
        closed.sort_unstable();
        closed.dedup();
        let texts: Vec<&str> = std::iter::once(j.theme.as_str())
            .chain(requests.iter().map(String::as_str))
            .collect();
        let mut named: Vec<i64> = texts
            .iter()
            .copied()
            .chain(started.iter().map(|(_, b)| b.as_str()))
            .flat_map(|x| words(x, &[]).filter_map(crate::backlog::bref))
            .filter(|b| !closed.contains(b))
            .collect();
        named.sort_unstable();
        named.dedup();
        let queued = texts
            .iter()
            .flat_map(|x| words(x, &[]).filter_map(qref))
            .collect();
        Ok(JobFacts {
            title: title_of(&requests, &j.theme),
            closed,
            named,
            queued,
        })
    }
}

/// The target of an unstarted queue item (None when it is started or cancelled, has no queued time or its arguments do
/// not parse now).
pub fn queue_target(conn: &Connection, reads: &DoneReads, q: &QueueRow) -> Res<Option<DoneTarget>> {
    let (None, None, Some(since)) = (&q.started, &q.cancelled, q.at) else {
        return Ok(None);
    };
    let Ok(sa) = parse_start(&q.args) else {
        return Ok(None);
    };
    let mut backlog = reads.linked(q.id).to_vec();
    backlog.extend(words(&q.body, &[]).filter_map(crate::backlog::bref));
    let mut skip = Vec::new();
    let after = q
        .hold_reason
        .as_deref()
        .and_then(parse_hold)
        .and_then(|h| h.after)
        .map(|a| a.names)
        .unwrap_or_default();
    for n in after {
        match qref(&n) {
            Some(id) => skip.extend(get(conn, id)?.and_then(|r| r.started)),
            None => skip.push(n),
        }
    }
    Ok(Some(DoneTarget {
        project: Some(sa.project),
        since,
        qid: Some(q.id),
        backlog,
        text: q.body.clone(),
        skip,
    }))
}

/// A job of the project that ended (or is ending) with success, as [`job_why`] reads it.
struct EndedJob {
    name: String,
    theme: String,
    pr_url: Option<String>,
}

/// The jobs of `t.project` that ended with success (done, success) at or after `t.since`, except `t.skip`, split into
/// strong matches ([`DoneWhy`]) and weak ones. Reads the ledger only.
pub fn done_since(conn: &Connection, reads: &mut DoneReads, t: &DoneTarget) -> Res<DoneSince> {
    let mut st = conn.prepare(
        "SELECT name, theme, result, pr_url FROM jobs
          WHERE (?1 IS NULL OR project=?1) AND state=?2 AND closed_at >= ?3 ORDER BY closed_at DESC, name",
    )?;
    let jobs = st
        .query_map(params![t.project, JobState::Done, t.since], |r| {
            Ok((
                EndedJob {
                    name: r.get(0)?,
                    theme: r.get(1)?,
                    pr_url: r.get(3)?,
                },
                r.get::<_, Option<String>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = DoneSince::default();
    for (j, result) in jobs {
        if t.skip.contains(&j.name)
            || lifecycle::stored_outcome(result.as_deref()) != Some(lifecycle::Outcome::Success)
        {
            continue;
        }
        let facts = reads.job(conn, &j)?;
        let d = DoneJob {
            title: facts.title.clone(),
            why: job_why(t, &j, facts),
            job: j.name,
        };
        if !d.why.is_empty() {
            out.strong.push(d);
        } else if out.weak.len() < names::DONE_SINCE_WEAK_MAX {
            out.weak.push(d);
        }
    }
    Ok(out)
}

/// The reasons why job `job`, which is ending with success now, may have done target `t` (empty when it is of another
/// project or in `t.skip`). The caller makes sure the job ends after `t.since` (`finish` of a job that started before the
/// item was added still ends after it).
pub fn done_by(
    conn: &Connection,
    reads: &mut DoneReads,
    t: &DoneTarget,
    job: &str,
) -> Res<Vec<DoneWhy>> {
    let Some((j, project)) = conn
        .query_row(
            "SELECT name, theme, pr_url, project FROM jobs WHERE name=?1",
            params![job],
            |r| {
                Ok((
                    EndedJob {
                        name: r.get(0)?,
                        theme: r.get(1)?,
                        pr_url: r.get(2)?,
                    },
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(Vec::new());
    };
    if t.skip.contains(&j.name) || t.project.as_ref().is_some_and(|p| *p != project) {
        return Ok(Vec::new());
    }
    Ok(job_why(t, &j, reads.job(conn, &j)?))
}

/// The title of a job: the first line of its first request, else its theme.
fn title_of(requests: &[String], theme: &str) -> String {
    requests
        .first()
        .map(|b| first_line(b, 60))
        .filter(|x| !x.is_empty())
        .unwrap_or_else(|| theme.to_string())
}

/// [`title_of`] read from the ledger.
pub fn job_title(conn: &Connection, job: &str, theme: &str) -> Res<String> {
    Ok(title_of(&requests_of(conn, job)?, theme))
}

/// The request texts of a job, oldest first.
fn requests_of(conn: &Connection, job: &str) -> Res<Vec<String>> {
    Ok(conn
        .prepare("SELECT body FROM messages WHERE job=?1 AND kind='request' ORDER BY id")?
        .query_map(params![job], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// The strong reasons why job `j` may have done target `t`.
fn job_why(t: &DoneTarget, j: &EndedJob, facts: &JobFacts) -> Vec<DoneWhy> {
    let job = j.name.as_str();
    let of_item = |ids: &[i64], why: fn(i64) -> DoneWhy| -> Vec<DoneWhy> {
        ids.iter()
            .filter(|b| t.backlog.contains(b))
            .map(|b| why(*b))
            .collect()
    };
    let mut why = of_item(&facts.closed, DoneWhy::Backlog);
    why.extend(of_item(&facts.named, DoneWhy::NamesBacklog));
    if let Some(id) = t.qid
        && facts.queued.contains(&id)
    {
        why.push(DoneWhy::NamesItem(id));
    }
    let item_names: Vec<&str> = words(&t.text, &['-', '#']).collect();
    if item_names.contains(&job) {
        why.push(DoneWhy::NamedByItem(job.to_string()));
    }
    if let Some(n) = j.pr_url.as_deref().and_then(crate::flow::pr_number) {
        let pr = format!("{}{n}", names::QUEUE_AFTER_PR_PREFIX);
        if item_names.contains(&pr.as_str()) {
            why.push(DoneWhy::NamedByItem(pr));
        }
    }
    why
}

/// The two ways on for an item with strong matches: cancel it, or start it anyway (recorded in events).
pub fn done_since_next(id: i64) -> String {
    format!(
        "read those jobs; if they did it: {BIN} queue cancel {id} --reason 'done in <job>'; if not: {BIN} start --from-queue {id} --{}",
        names::QUEUE_CHECKED_FLAG
    )
}

/// [`done_since`] of an unstarted queue item (empty for any other).
pub fn done_since_queued(conn: &Connection, reads: &mut DoneReads, q: &QueueRow) -> Res<DoneSince> {
    match queue_target(conn, reads, q)? {
        Some(t) => done_since(conn, reads, &t),
        None => Ok(DoneSince::default()),
    }
}

/// The meta key that remembers the woken pair (queue ID and free room); the same pair is not woken twice.
pub const WAKE_KEY: &str = "watch_queue_woken";

/// A candidate for the watcher to wake the banto (decided from the ledger, the load and the free space only; hc is not
/// called).
#[derive(Debug, Clone)]
pub struct WakeCand {
    pub id: i64,
    /// the title (the theme of start's arguments)
    pub theme: String,
    pub limit: u32,
    /// the mark of the woken pair (`<ID>:<ledger concurrency>/<limit>`)
    pub key: String,
}

/// The 1-minute load average (tests replace it with `BANTO_DEV=1` and `BANTO_DEV_LOADAVG_FILE` or `BANTO_DEV_LOADAVG`).
/// None when it cannot be read.
pub fn load1(env: &Env) -> Option<f64> {
    if env.dev_enabled() {
        // the file is read on every call (tests change the load halfway)
        if let Some(p) = env.banto(names::DEV_LOADAVG_FILE) {
            return std::fs::read_to_string(p).ok()?.trim().parse().ok();
        }
        if let Some(v) = env.banto(names::DEV_LOADAVG) {
            return v.parse().ok();
        }
    }
    let mut a = [0f64; 3];
    // SAFETY: a has room for 3 f64; getloadavg returns how many it wrote, and a is read only when that is 1 or more
    let n = unsafe { libc::getloadavg(a.as_mut_ptr(), 1) };
    (n >= 1).then_some(a[0])
}

/// The result of the watcher's check.
#[derive(Debug, Clone)]
pub enum WakeCheck {
    /// a candidate to wake for
    Wake(WakeCand),
    /// stopped by the resource gate ([`crate::loadgate::judge`]). `marked` says whether there is a wake mark (if so the caller
    /// removes it with [`clear_woken`]; once the gate opens, the same pair wakes again)
    GateClosed { marked: bool },
    /// do not wake (the mark stays)
    Quiet,
}

fn woken(conn: &Connection) -> Res<Option<String>> {
    crate::ledger::meta_get(conn, WAKE_KEY)
}

/// Decides whether to wake. Quiet when new starts are paused, nothing can start (the same rule as queue next; held items
/// are skipped), the ledger count has no room, with a load gate the load average is at or above the watcher's limit
/// ([`crate::loadgate::load_lets_wake`]: the threshold minus the margin), or the same pair was woken already.
/// GateClosed when the resource gate stops it ([`crate::loadgate::judge`]: the load average at or above the threshold of
/// a load gate, or the worktree free space below its threshold). When the load (with a load gate) or the free space
/// cannot be read, it leans to not waking (GateClosed).
pub fn wake_check(conn: &Connection, env: &Env, root: &Path) -> Res<WakeCheck> {
    if crate::pause::get(conn)?.is_some() {
        return Ok(WakeCheck::Quiet);
    }
    let cfg = Config::load(env);
    let limit = cfg.max_leads(env);
    let p = pick_next(conn, limit)?;
    let Some(q) = p.pick else {
        return Ok(WakeCheck::Quiet);
    };
    // the load and the free space use the same gate as start and worker (unreadable leans to not waking)
    let gate = crate::loadgate::read(env, root);
    let woken = woken(conn)?;
    if crate::loadgate::judge(&gate, crate::loadgate::OnUnknown::Refuse).is_some() {
        return Ok(WakeCheck::GateClosed {
            marked: woken.is_some(),
        });
    }
    // a little below the gate threshold (within the margin), neither wake nor remove the mark
    if !crate::loadgate::load_lets_wake(env, gate.load) {
        return Ok(WakeCheck::Quiet);
    }
    let key = format!("{}:{}/{}", q.id, p.running, limit);
    if woken.as_deref() == Some(key.as_str()) {
        return Ok(WakeCheck::Quiet);
    }
    let theme = parse_start(&q.args).map(|sa| sa.theme).unwrap_or_default();
    Ok(WakeCheck::Wake(WakeCand {
        id: q.id,
        theme,
        limit,
        key,
    }))
}

/// Remembers the woken pair (a pair that hc checked and did not wake is not remembered).
pub fn mark_woken(conn: &Connection, c: &WakeCand) -> Res<()> {
    crate::ledger::meta_put(conn, WAKE_KEY, &c.key)
}

/// Removes the wake mark (only the mark of queue ID `id` when given). Afterwards, when the gate passes, the same pair
/// wakes again.
pub fn clear_woken(conn: &Connection, id: Option<i64>) -> Res<()> {
    match id {
        None => {
            crate::ledger::meta_del(conn, WAKE_KEY)?;
        }
        Some(id) => {
            conn.execute(
                "DELETE FROM meta WHERE key=?1 AND value LIKE ?2",
                params![WAKE_KEY, format!("{id}:%")],
            )?;
        }
    };
    Ok(())
}

/// The resource gate of the entry ([`crate::loadgate::enter`]). When it refuses, it removes the wake mark of `id` first
/// (the watcher waits for the gate to open and wakes again).
pub fn enter_gate(
    l: &mut Ledger,
    env: &Env,
    id: Option<i64>,
    cmd: &str,
    force: bool,
) -> Res<Option<(crate::loadgate::Reading, crate::loadgate::Why)>> {
    let at = l.root.join(names::JOBS_DIR);
    let mut refused = None;
    let got = crate::loadgate::enter_noted(env, &at, cmd, force, |r, why| {
        refused = Some(r.refused_event(crate::loadgate::CMD_START, why, None, None));
    });
    // keep the step the gate refused in events (start has no step key)
    if let Some(mut d) = refused {
        d["queue"] = serde_json::json!(id);
        d["line"] = serde_json::json!(cmd);
        let _ = l.write_quiet(|tx| message::event(tx, None, "banto", "note", &d).map(|_| ()));
    }
    got.inspect_err(|f| {
        if let Some(id) = id
            && (f.code == Code::Gate || f.code == Code::Full)
        {
            let _ = l.write_quiet(|tx| clear_woken(tx, Some(id)));
        }
    })
}

/// The concurrency counted as start counts it (the larger of the ledger count and hc's live lead terminals; a lead
/// waiting for final counts when it is unknown whether its terminal is live). None when hc does not answer.
pub fn live_running(l: &mut Ledger, hc_path: &Path) -> Option<u32> {
    let p = lifecycle::probe_leads(l, hc_path).ok()?;
    lifecycle::running_count(l, &p).ok()
}

/// The queue half of the watcher's wake check, shared by the terminal watcher and the SDK banto's tick. When the gate is
/// closed and a pair was woken, the mark is removed so the same pair wakes again once the gate opens. Any error reads as
/// "no wake".
pub fn wake_scan(l: &mut Ledger, env: &Env, root: &Path) -> Option<WakeCand> {
    match l.read(|tx| wake_check(tx, env, root)) {
        Ok(WakeCheck::Wake(c)) => Some(c),
        Ok(WakeCheck::GateClosed { marked: true }) => {
            let _ = l.write_quiet(|tx| clear_woken(tx, None));
            None
        }
        _ => None,
    }
}

/// Whether a free slot is really there for `c`, counted as start counts (hc's live lead terminals too).
/// Returns the running count, or None while a gate turn is held or unreadable ([`crate::loadgate::turn_live`]), when
/// there is no hc, when hc does not answer, or when the slots are full. It does not write the mark; the caller marks
/// only when the wake is given.
pub fn wake_free(l: &mut Ledger, hc_path: Option<&Path>, c: &WakeCand) -> Option<u32> {
    let now = timefmt::now_ms();
    if !l
        .read(|tx| crate::loadgate::turn_live(tx, now))
        .is_ok_and(|t| t.is_none())
    {
        return None;
    }
    live_running(l, hc_path?).filter(|n| *n < c.limit)
}

/// The wake text.
pub fn wake_line(running: u32, c: &WakeCand) -> String {
    format!(
        "{BIN} free slot: leads {running}/{}, queue {} can start ({}). {BIN} start --from-queue {}",
        c.limit, c.id, c.theme, c.id
    )
}

/// `done`: the marker of strong matches ([`DoneSince::mark`]).
fn row_line(q: &QueueRow, after: Option<&HoldCheck>, done: Option<&str>) -> String {
    let mut s = format!(
        "{} {} {}",
        q.id,
        q.at.map(timefmt::local_full).unwrap_or_else(|| "-".into()),
        q.args.join(" ")
    );
    if let Some(r) = &q.reason {
        s.push_str(&format!(" reason={r}"));
    }
    if let Some(n) = &q.started {
        s.push_str(&format!(" started={n}"));
    }
    if let Some(w) = &q.cancelled {
        s.push_str(&format!(" cancelled={w}"));
    }
    if !q.closes.is_empty() {
        s.push_str(&format!(
            " closes={}",
            q.closes
                .iter()
                .map(|id| crate::backlog::fmt_id(*id))
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    if q.held {
        s.push_str(&format!(
            " hold={}",
            q.hold_reason.as_deref().unwrap_or("no reason")
        ));
        if let Some(a) = after {
            s.push_str(&format!(" {}", a.note()));
        }
    }
    if let Some(d) = done {
        s.push_str(&format!(" {d}"));
    }
    s.push_str(&format!(" — {}", first_line(&q.body, 60)));
    s
}

/// Removes `--closes B1,B2` (queue add only) and returns the IDs read and the rest.
fn split_closes(rest: &[String], usage: &str) -> Res<(Vec<i64>, Vec<String>)> {
    let flag = format!("--{}", names::QUEUE_CLOSES_FLAG);
    let mut ids = Vec::new();
    let mut out = Vec::new();
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let v = if *a == flag {
            Some(
                it.next()
                    .ok_or_else(|| Fail::usage(format!("{flag} needs a value"), usage.to_string()))?
                    .clone(),
            )
        } else {
            a.strip_prefix(&format!("{flag}=")).map(str::to_string)
        };
        match v {
            Some(v) => {
                for id in crate::backlog::parse_ids(&v)? {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
            None => out.push(a.clone()),
        }
    }
    Ok((ids, out))
}

/// Removes `--after a,q3` (queue add only; any number of times) and returns the names read (in the order written,
/// without duplicates) and the rest. A list of names that cannot be read (empty, `a,`, only `,`, with spaces or `／`) is
/// exit 2.
fn split_after(rest: &[String], usage: &str) -> Res<(Vec<String>, Vec<String>)> {
    let flag = format!("--{}", names::QUEUE_AFTER_FLAG);
    let mut found = Vec::new();
    let mut out = Vec::new();
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let v = if *a == flag {
            Some(
                it.next()
                    .ok_or_else(|| Fail::usage(format!("{flag} needs a value"), usage.to_string()))?
                    .clone(),
            )
        } else {
            a.strip_prefix(&format!("{flag}=")).map(str::to_string)
        };
        let Some(v) = v else {
            out.push(a.clone());
            continue;
        };
        for n in v.split(',') {
            let n = n.trim();
            if n.is_empty()
                || n.contains(|c: char| c.is_whitespace() || c == names::QUEUE_AFTER_OTHER_SEP)
            {
                return Err(Fail::usage(
                    format!("cannot read the {flag} names: {v:?}"),
                    format!(
                        "write {flag} <job|{q}<ID>>[,…] with no empty name (e.g. {flag} 20261119-foo,{q}3)",
                        q = names::QUEUE_AFTER_QID_PREFIX
                    ),
                ));
            }
            if !found.iter().any(|f| f == n) {
                found.push(n.to_string());
            }
        }
    }
    Ok((found, out))
}

/// The hold reason of `queue add --after` (`after:<names> <R or the default text>`).
fn after_reason(after: &[String], reason: Option<&str>) -> String {
    let note = reason
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .unwrap_or(names::QUEUE_AFTER_DEFAULT_NOTE);
    format!("{}{} {note}", names::QUEUE_AFTER_PREFIX, after.join(","))
}

/// Removes `--reason` and returns the rest as start's arguments.
fn split_reason(rest: &[String], usage: &str) -> Res<(Option<String>, Vec<String>)> {
    let mut reason = None;
    let mut out = Vec::new();
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        if a == "--reason" {
            let v = it
                .next()
                .ok_or_else(|| Fail::usage("--reason needs a value", usage.to_string()))?;
            reason = Some(v.clone());
        } else if let Some(v) = a.strip_prefix("--reason=") {
            reason = Some(v.to_string());
        } else if a.starts_with("--from-queue") {
            return Err(Fail::usage(
                "queue add does not take --from-queue",
                usage.to_string(),
            ));
        } else {
            out.push(a.clone());
        }
    }
    Ok((reason, out))
}

pub fn cmd_queue(rest: &[String], env: &Env) -> Res<()> {
    let until = names::QUEUE_UNTIL_PREFIX;
    let pr = names::QUEUE_AFTER_PR_PREFIX;
    let usage = format!(
        "{BIN} queue add [--after <job|q<ID>|{pr}<PR>|queued title>[,…]] [--reason <reason>] [--closes B1,B2] [--external-file <path>] <start arguments…> (job text on stdin. --external-file: text the user pasted (wrapped as external text and appended after the job text). With --after, next and the watcher skip the item until every named job finishes (done, success). A title that matches exactly one item becomes q<ID>, and {pr}<PR> becomes the job whose PR has that number (two or more: only the ones in the repo of the item's project); a name that matches none or two or more is not queued. To change it later: queue hold <ID> --reason 'after:…') | {BIN} queue list [--all] [--json] | {BIN} queue next [--force] | {BIN} queue cancel <ID> --reason <reason> | {BIN} queue hold <ID> [--reason <reason>] (a reason that starts with after:<job|q<ID>|{pr}<PR>|queued title>[,…] and/or {until}<YYYY-MM-DD[THH:MM]> (local time), e.g. 'after:q3 {until}2026-12-05T09:00 <text>', counts as none once every named job finishes (done, success) and the time has come; the names are checked as in --after and a name that matches none or two or more is not held; text after ／ is another condition that keeps the hold) | {BIN} queue unhold <ID>"
    );
    let Some(sub) = rest.first().map(String::as_str) else {
        return Err(Fail::usage(
            "after queue: add, list, next, cancel, hold or unhold",
            usage,
        ));
    };
    let rest = &rest[1..];
    match sub {
        "add" => {
            let (closes, rest) = split_closes(rest, &usage)?;
            let (after, rest) = split_after(&rest, &usage)?;
            let (reason, rest) = split_reason(&rest, &usage)?;
            // the pasted text is wrapped and added to the job text when queued (it is not kept in the queued arguments; start
            // --from-queue gets the same body)
            let (external, args) = split_external_file(&rest, &usage)?;
            if args.is_empty() {
                return Err(Fail::usage("no start arguments", usage));
            }
            // check with the same parser as start first (so that a wrong form is not found only after it was queued)
            let start = parse_start(&args)?;
            let external = external.map(|p| load_external_file(&p)).transpose()?;
            let (mut l, ctx) = open_ctx(env)?;
            ctx.require_role(
                &[crate::context::RoleKind::Banto],
                &format!("{BIN} queue add"),
            )?;
            let body = read_body()?;
            if body.trim().is_empty() {
                return Err(Fail::usage(
                    "the job text is empty",
                    format!("pass the job text on stdin (e.g. cat job.md | {BIN} queue add …)"),
                ));
            }
            let body = append_external(&body, external.as_deref());
            let (id, after, resolved) = l.write(|tx| {
                // a name that matches nothing is refused with exit 2 before queueing (a title becomes q<ID>)
                let (after, resolved) =
                    resolve_after(tx, &after, AfterFrom::Add, Some(&start.project))?;
                let id = add(tx, &args, &body, reason.as_deref())?;
                // a closed or missing item is exit 2 and rolls back the queued item too
                crate::backlog::link_queue(tx, &closes, id)?;
                if after.is_empty() {
                    return Ok((id, after, resolved));
                }
                // the order is kept with the same mark as an after: hold (the check, list, next, the watcher and the JSON are reused)
                let why = after_reason(&after, reason.as_deref());
                message::event(
                    tx,
                    None,
                    "banto",
                    "queue",
                    &json!({"op": "hold", "id": id, "reason": why}),
                )?;
                Ok((id, after, resolved))
            })?;
            println!("Queued: queue {id} ({})", args.join(" "));
            for r in &resolved {
                println!("{}", r.line(&format!("--{}", names::QUEUE_AFTER_FLAG)));
            }
            if !after.is_empty() {
                println!(
                    "Order: queue next and the watcher skip it until {} all finish (done, success)",
                    after.join(",")
                );
            }
            if !closes.is_empty() {
                println!(
                    "Linked: backlog {} (closed when the started job finishes with done, success)",
                    closes
                        .iter()
                        .map(|b| crate::backlog::fmt_id(*b))
                        .collect::<Vec<_>>()
                        .join(",")
                );
            }
            println!(
                "{NEXT}when there is a free slot, check with {BIN} queue next, then {BIN} start --from-queue {id}"
            );
            Ok(())
        }
        "cancel" => {
            let (reason, pos) = split_reason(rest, &usage)?;
            let [id] = pos.as_slice() else {
                return Err(Fail::usage("give one queue ID to cancel", usage));
            };
            let id = parse_qid(id)?;
            let reason = reason
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty())
                .ok_or_else(|| {
                    Fail::usage(
                        "no reason to cancel",
                        format!("{BIN} queue cancel {id} --reason '<reason>' (e.g. --reason 'done in PR #3')"),
                    )
                })?;
            let (mut l, ctx) = open_ctx(env)?;
            ctx.require_role(
                &[crate::context::RoleKind::Banto],
                &format!("{BIN} queue cancel"),
            )?;
            let q = l.write(|tx| cancel(tx, id, &reason))?;
            println!(
                "Cancelled: queue {id} ({}) reason={reason}",
                q.args.join(" ")
            );
            println!("{NEXT}nothing to do (it stays in {BIN} queue list --all with the reason)");
            Ok(())
        }
        "hold" | "unhold" => {
            let on = sub == "hold";
            let (reason, pos) = split_reason(rest, &usage)?;
            let [id] = pos.as_slice() else {
                return Err(Fail::usage(format!("give one queue ID to {sub}"), usage));
            };
            let id = parse_qid(id)?;
            if !on && reason.is_some() {
                return Err(Fail::usage("unhold does not take --reason", usage));
            }
            let reason = reason
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty());
            let (mut l, ctx) = open_ctx(env)?;
            ctx.require_role(
                &[crate::context::RoleKind::Banto],
                &format!("{BIN} queue {sub}"),
            )?;
            let (q, resolved) = l.write(|tx| {
                // the after: names and the until: time are checked before the hold is written (exit 2 writes nothing)
                let (reason, resolved) = match reason.as_deref() {
                    Some(r) if on => {
                        // the project of the held item decides a #<PR> found in two repos
                        let project = get(tx, id)?
                            .and_then(|q| parse_start(&q.args).ok())
                            .map(|a| a.project);
                        let (r, resolved) = hold_reason(tx, r, project.as_deref())?;
                        (Some(r), resolved)
                    }
                    _ => (reason.clone(), Vec::new()),
                };
                Ok((set_hold(tx, id, on, reason.as_deref())?, resolved))
            })?;
            if on {
                println!("On hold: queue {id} ({})", q.args.join(" "));
                for r in &resolved {
                    println!("{}", r.line(names::QUEUE_AFTER_PREFIX));
                }
                println!(
                    "{NEXT}nothing to do ({BIN} queue next and the watcher skip it; when it may start: {BIN} queue unhold {id})"
                );
            } else {
                println!("Hold removed: queue {id} ({})", q.args.join(" "));
                println!("{NEXT}check for a free slot with {BIN} queue next");
            }
            Ok(())
        }
        "list" => {
            let a = Args::parse(rest, &[], &["all", "json"], &usage)?;
            no_args(&a.pos, &usage)?;
            let (mut l, _ctx) = open_ctx(env)?;
            if a.has("json") {
                let all = a.has("all");
                let v = l.read(|tx| crate::jsonout::queue(tx, &list(tx, all)?, all))?;
                println!("{}", serde_json::to_string(&v)?);
                return Ok(());
            }
            let rows = l.read(|tx| {
                let mut reads = DoneReads::new(tx)?;
                list(tx, a.has("all"))?
                    .into_iter()
                    .map(|q| {
                        Ok((
                            hold_check(tx, &q)?,
                            done_since_queued(tx, &mut reads, &q)?.mark(),
                            q,
                        ))
                    })
                    .collect::<Res<Vec<_>>>()
            })?;
            for (after, done, q) in &rows {
                println!("{}", row_line(q, after.as_ref(), done.as_deref()));
            }
            println!("Queue: {}", rows.len());
            if rows
                .iter()
                .any(|(_, _, q)| q.started.is_none() && q.cancelled.is_none())
            {
                println!("{NEXT}check for a free slot with {BIN} queue next");
            } else {
                println!("{NEXT}nothing to do");
            }
            Ok(())
        }
        "next" => {
            let a = Args::parse(rest, &[], &[names::FORCE_FLAG], &usage)?;
            no_args(&a.pos, &usage)?;
            let (mut l, ctx) = open_ctx(env)?;
            ctx.require_role(
                &[crate::context::RoleKind::Banto],
                &format!("{BIN} queue next"),
            )?;
            let limit = Config::load(env).max_leads(env);
            note_released(&mut l);
            let (p, paused) = l.read(|tx| {
                Ok((
                    pick_next(tx, limit)?,
                    crate::pause::notice(tx, crate::timefmt::now_ms())?,
                ))
            })?;
            // look at the resource gate only when it suggests an item that can start (unreadable passes)
            if paused.is_none() && p.running < p.limit && p.pick.is_some() {
                let cmd = "queue next";
                let forced = enter_gate(
                    &mut l,
                    env,
                    p.pick.as_ref().map(|q| q.id),
                    &format!("{BIN} {cmd}"),
                    a.has(names::FORCE_FLAG),
                )?;
                if let Some((g, why)) = forced {
                    l.write(|tx| {
                        message::event(tx, None, "banto", "note", &g.forced_event(cmd, why))
                            .map(|_| ())
                    })?;
                    println!(
                        "{} (start --from-queue needs --force too)",
                        g.forced_line(why)
                    );
                }
            }
            print_next(&p, paused.as_deref())
        }
        other => Err(Fail::usage(
            format!("unknown queue command: {other}"),
            usage,
        )),
    }
}

/// `paused` is the one line while new starts are paused (then no start is suggested, and with queued items exit 12).
fn print_next(p: &NextPick, paused: Option<&str>) -> Res<()> {
    let gate = format!(
        "Running: {}/{} (ledger count; {BIN} start also counts lead terminals in hc)",
        p.running, p.limit
    );
    if let Some(x) = paused {
        println!("{x}");
    }
    if p.waiting == 0 {
        println!("The queue is empty. {gate}");
        println!("{NEXT}nothing to do");
        return Ok(());
    }
    if let Some(x) = paused {
        println!("Queued: {}. {gate}", p.waiting);
        return Err(Fail::new(
            Code::Gate,
            x.to_string(),
            format!("keep them queued. The user or the UI lifts the pause ({BIN} resume)"),
        ));
    }
    if p.running >= p.limit {
        println!("No free slot: {gate}. Queued: {}", p.waiting);
        return Err(Fail::new(
            Code::Gate,
            format!(
                "the limit of running jobs is reached ({}/{})",
                p.running, p.limit
            ),
            format!(
                "wait for a running job to finish ({BIN} status). {} changes the limit",
                names::env_var("MAX_LEADS")
            ),
        ));
    }
    for (id, why) in &p.skipped {
        println!("Skipped: queue {id} ({why})");
    }
    match &p.pick {
        Some(q) => {
            println!(
                "{CAN_START_MARK}{}",
                row_line(q, p.pick_hold.as_ref(), p.pick_done.as_deref())
            );
            for x in records::overlap_notice(&p.overlaps) {
                println!("{x}");
            }
            println!("{gate}");
            match &p.pick_done {
                Some(_) => println!("{NEXT}{}", done_since_next(q.id)),
                None => println!("{NEXT}{BIN} start --from-queue {}", q.id),
            }
            Ok(())
        }
        None => {
            println!("Nothing can start (all {} skipped). {gate}", p.waiting);
            Err(Fail::new(
                Code::Gate,
                "none of the queued jobs can start now",
                format!(
                    "read the skip reasons; wait for the overlapping job to finish, or fix the arguments and queue again with {BIN} queue add"
                ),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(names: &[&str], other: Option<&str>) -> HoldSpec {
        HoldSpec {
            after: Some(AfterSpec {
                names: names.iter().map(|s| s.to_string()).collect(),
                malformed: false,
            }),
            until: None,
            other: other.map(String::from),
        }
    }

    #[test]
    fn parse_after_reads_names_and_other_condition() {
        assert_eq!(parse_hold("after:a"), Some(spec(&["a"], None)));
        assert_eq!(parse_hold("after:a,q3 文"), Some(spec(&["a", "q3"], None)));
        // spaces around `,` continue the list
        assert_eq!(parse_hold(" after: a, 文"), Some(spec(&["a", "文"], None)));
        assert_eq!(
            parse_hold("after:a, b 両方の後"),
            Some(spec(&["a", "b"], None))
        );
        assert_eq!(parse_hold("after:a ,b"), Some(spec(&["a", "b"], None)));
        assert_eq!(
            parse_hold("after:a , b／答え"),
            Some(spec(&["a", "b"], Some("答え")))
        );
        // a list ending with `,` cannot be read (it stays held)
        for r in ["after:a,", "after:a, ", "after:a,／答え", "after:,"] {
            assert!(
                parse_hold(r)
                    .and_then(|x| x.after)
                    .is_some_and(|a| a.malformed),
                "{r}"
            );
        }
        assert_eq!(parse_hold("after:a,,b"), Some(spec(&["a", "b"], None)));
        assert_eq!(
            parse_hold("after:a 文／答え待ち"),
            Some(spec(&["a"], Some("答え待ち")))
        );
        assert_eq!(parse_hold("after:a／b"), Some(spec(&["a"], Some("b"))));
        assert_eq!(parse_hold("after:"), None);
        // spaces right after it are allowed, so a text without names is read as a name (not in the ledger, it shows in list and
        // stays held)
        assert_eq!(parse_hold("after: 文"), Some(spec(&["文"], None)));
        assert_eq!(parse_hold("a の後 after:b"), None);
        assert_eq!(parse_hold("After:a"), None);
    }

    #[test]
    fn parse_hold_reads_until_alone_and_with_after() {
        let at = timefmt::parse_local("2026-12-05T09:00").map(Until::At);
        let until = |after: Option<&[&str]>, other: Option<&str>| HoldSpec {
            after: after.map(|n| AfterSpec {
                names: n.iter().map(|s| s.to_string()).collect(),
                malformed: false,
            }),
            until: at,
            other: other.map(String::from),
        };
        assert_eq!(
            parse_hold("until:2026-12-05T09:00 later"),
            Some(until(None, None))
        );
        assert_eq!(
            parse_hold("after:a until:2026-12-05T09:00 text"),
            Some(until(Some(&["a"]), None))
        );
        assert_eq!(
            parse_hold("until:2026-12-05T09:00 after:a,b／答え"),
            Some(until(Some(&["a", "b"]), Some("答え")))
        );
        assert_eq!(
            parse_hold("until:tomorrow").and_then(|h| h.until),
            Some(Until::Unreadable)
        );
        assert_eq!(parse_hold("wait until:2026-12-05"), None);
    }
}
