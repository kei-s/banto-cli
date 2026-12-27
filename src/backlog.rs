//! `bnt backlog add|list|keep|drop|close|checked|hold|unhold`: the banto's backlog (next candidates and things to check
//! later), table backlog.
//!
//! - Kinds: a candidate (cand) and a check (check; needs the job that triggers it, `when_job`)
//! - States: unseen (new; came from a final) → kept → closed | dropped. Items added by hand start as kept
//! - `bnt queue add --closes B1,B2` ties items to the queue item (`closes_q`). When the job started from that queue item
//!   closes with `finish done --result success`, they become closed in the same transaction ([`close_for_finished`])
//! - Every write puts one line in events (ev=[`names::BACKLOG_EVENT`])
//! - checked: the banto read jobs marked as maybe-done on an open item and it stays open; written only in events, and
//!   list no longer marks the item with those jobs ([`set_checked`])
//! - hold, unhold: an open item waits for jobs or a time (`after:<job|q<ID>|#<PR>>[,…]` and/or `until:<YYYY-MM-DD[THH:MM]>`,
//!   read by the queue's parser, [`queue::hold_reason`]). Like the queue's hold it is written only in events (op
//!   hold|unhold; the last one decides), and the state stays new or kept. When every after: job has ended, with any
//!   outcome ([`queue::AfterRule::Ended`]), and the until: time came, the release is written once per hold
//!   ([`record_released`], ev=[`names::BACKLOG_HOLD_RELEASED_EVENT`]) and the banto is woken once for it ([`wake`],
//!   [`mark_woken`]; `crate::wake::WakeReason::Backlog`); the wake says how each after: job ended

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::ctx::{Args, no_args, open_ctx, read_body_opt};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::ledger::Ledger;
use crate::lifecycle::Outcome;
use crate::message;
use crate::names::{self, BIN, NEXT_MARK as NEXT};
use crate::queue::{self, HoldCheck};
use crate::records::first_line;
use crate::timefmt;

crate::word::word_enum! {
    /// `backlog.kind` (the words of the CHECK of the backlog table).
    pub enum BacklogKind {
        Cand => "cand",
        Check => "check",
    }
}

impl BacklogKind {
    /// The shown name.
    pub fn label(self) -> &'static str {
        match self {
            BacklogKind::Cand => "candidate",
            BacklogKind::Check => "check",
        }
    }
}

crate::word::word_enum! {
    /// `backlog.state` (the words of the CHECK of the backlog table).
    pub enum BacklogState {
        New => "new",
        Kept => "kept",
        Closed => "closed",
        Dropped => "dropped",
    }
}

/// The open states (the default of list, what queue add --closes takes and what finish closes).
const OPEN_SQL: &str = "state IN ('new','kept')";

#[derive(Debug, Clone)]
pub struct Item {
    pub id: i64,
    pub at: i64,
    pub kind: BacklogKind,
    pub state: BacklogState,
    pub title: String,
    pub reason: Option<String>,
    pub body: Option<String>,
    pub source_job: Option<String>,
    pub when_job: Option<String>,
    pub closes_q: Option<i64>,
    pub closed_at: Option<i64>,
    pub closed_by: Option<String>,
    pub note: Option<String>,
}

impl Item {
    pub fn is_open(&self) -> bool {
        matches!(self.state, BacklogState::New | BacklogState::Kept)
    }
}

/// An item to add (the final's import uses it too; with its source, and a choice of state).
#[derive(Debug, Clone)]
pub struct NewItem<'a> {
    pub kind: BacklogKind,
    pub state: BacklogState,
    pub title: &'a str,
    pub reason: Option<&'a str>,
    pub body: Option<&'a str>,
    pub source_job: Option<&'a str>,
    pub when_job: Option<&'a str>,
}

pub fn fmt_id(id: i64) -> String {
    format!("{}{id}", names::BACKLOG_ID_PREFIX)
}

/// The digits of a backlog ID: `B12` and `b12` give `12`, and with `bare` a plain `12` too. None for anything else.
fn id_of(s: &str, bare: bool) -> Option<i64> {
    let p = names::BACKLOG_ID_PREFIX;
    let d = match s
        .strip_prefix(p)
        .or_else(|| s.strip_prefix(&p.to_lowercase()))
    {
        Some(d) => d,
        None if bare => s,
        None => return None,
    };
    d.parse::<i64>().ok().filter(|n| *n > 0)
}

/// The backlog ID of a word written with its prefix (`B12`, `b12`); None for any other word.
pub fn bref(s: &str) -> Option<i64> {
    id_of(s, false)
}

/// Takes `B12`, `b12` and `12`.
pub fn parse_id(s: &str) -> Res<i64> {
    let p = names::BACKLOG_ID_PREFIX;
    id_of(s, true).ok_or_else(|| {
        Fail::usage(
            format!("cannot read the backlog ID: {s}"),
            format!("write {p}<number> (e.g. {p}3; see {BIN} backlog list)"),
        )
    })
}

const COLS: &str = "id, at, kind, state, title, reason, body, source_job, when_job, closes_q, closed_at, closed_by, note";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Item> {
    Ok(Item {
        id: r.get(0)?,
        at: r.get(1)?,
        kind: r.get(2)?,
        state: r.get(3)?,
        title: r.get(4)?,
        reason: r.get(5)?,
        body: r.get(6)?,
        source_job: r.get(7)?,
        when_job: r.get(8)?,
        closes_q: r.get(9)?,
        closed_at: r.get(10)?,
        closed_by: r.get(11)?,
        note: r.get(12)?,
    })
}

pub fn get(conn: &Connection, id: i64) -> Res<Option<Item>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLS} FROM backlog WHERE id=?1"),
            params![id],
            row,
        )
        .optional()?)
}

/// By default the open items (new, kept); `all` adds the closed and dropped ones.
pub fn list(conn: &Connection, all: bool) -> Res<Vec<Item>> {
    let mut st = conn.prepare(&format!(
        "SELECT {COLS} FROM backlog WHERE (?1 OR {OPEN_SQL}) ORDER BY id"
    ))?;
    let rows = st
        .query_map(params![all], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Adds an item (inside the caller's write transaction; one events line) and returns its ID.
pub fn add_item(conn: &Connection, actor: &str, it: &NewItem) -> Res<i64> {
    conn.execute(
        "INSERT INTO backlog(at, kind, state, title, reason, body, source_job, when_job)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            timefmt::now_ms(),
            it.kind,
            it.state,
            it.title,
            it.reason,
            it.body,
            it.source_job,
            it.when_job
        ],
    )?;
    let id = conn.last_insert_rowid();
    message::event(
        conn,
        it.source_job.or(it.when_job),
        actor,
        names::BACKLOG_EVENT,
        &json!({"op": names::OP_BACKLOG_ADD, "id": id, "kind": it.kind, "state": it.state,
               "title": it.title, "source_job": it.source_job, "when_job": it.when_job}),
    )?;
    Ok(id)
}

fn missing(id: i64) -> Fail {
    Fail::usage(
        format!("no backlog {}", fmt_id(id)),
        format!("see the IDs with {BIN} backlog list --all"),
    )
}

fn must_open(conn: &Connection, id: i64) -> Res<Item> {
    let it = get(conn, id)?.ok_or_else(|| missing(id))?;
    if !it.is_open() {
        return Err(Fail::new(
            Code::Already,
            format!(
                "backlog {} is {} ({})",
                fmt_id(id),
                it.state,
                it.note.as_deref().unwrap_or("no reason")
            ),
            format!(
                "nothing to do (see {BIN} backlog list --all; to redo it, add it again with {BIN} backlog add)"
            ),
        ));
    }
    Ok(it)
}

/// Keeps it (new → kept; kept stays). Closed or dropped items are exit 7.
pub fn keep(conn: &Connection, actor: &str, id: i64) -> Res<bool> {
    let it = must_open(conn, id)?;
    if it.state == BacklogState::Kept {
        return Ok(false);
    }
    conn.execute(
        "UPDATE backlog SET state=?2 WHERE id=?1",
        params![id, BacklogState::Kept],
    )?;
    message::event(
        conn,
        None,
        actor,
        names::BACKLOG_EVENT,
        &json!({"op": names::OP_BACKLOG_KEEP, "id": id}),
    )?;
    Ok(true)
}

/// Closes (closed) or drops (dropped) it. Closed or dropped items are exit 7.
pub fn end(conn: &Connection, actor: &str, id: i64, state: BacklogState, why: &str) -> Res<Item> {
    let it = must_open(conn, id)?;
    conn.execute(
        "UPDATE backlog SET state=?2, closed_at=?3, closed_by=?4, note=?5 WHERE id=?1",
        params![id, state, timefmt::now_ms(), actor, why],
    )?;
    let op = if state == BacklogState::Closed {
        names::OP_BACKLOG_CLOSE
    } else {
        names::OP_BACKLOG_DROP
    };
    message::event(
        conn,
        None,
        actor,
        names::BACKLOG_EVENT,
        &json!({"op": op, "id": id, "why": why}),
    )?;
    Ok(it)
}

/// queue add --closes: takes only open items and puts the queue ID in closes_q (exit 2 if any is not; the caller's
/// transaction rolls back as a whole).
pub fn link_queue(conn: &Connection, ids: &[i64], qid: i64) -> Res<()> {
    for &id in ids {
        let it = get(conn, id)?.ok_or_else(|| missing(id))?;
        if !it.is_open() {
            return Err(Fail::usage(
                format!(
                    "backlog {} is {} (only open items can be linked)",
                    fmt_id(id),
                    it.state
                ),
                format!("find the open item IDs with {BIN} backlog list and fix --closes"),
            ));
        }
        conn.execute(
            "UPDATE backlog SET closes_q=?2 WHERE id=?1",
            params![id, qid],
        )?;
        message::event(
            conn,
            None,
            "banto",
            names::BACKLOG_EVENT,
            &json!({"op": names::OP_BACKLOG_LINK, "id": id, "queue": qid, "prev": it.closes_q}),
        )?;
    }
    Ok(())
}

/// Reads `--closes B1,B2` (empty entries and duplicates are dropped).
pub fn parse_ids(s: &str) -> Res<Vec<i64>> {
    let mut out = Vec::new();
    for p in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let id = parse_id(p)?;
        if !out.contains(&id) {
            out.push(id);
        }
    }
    if out.is_empty() {
        return Err(Fail::usage(
            format!("--{} has no ID", names::QUEUE_CLOSES_FLAG),
            format!(
                "write --{} {p}1,{p}2",
                names::QUEUE_CLOSES_FLAG,
                p = names::BACKLOG_ID_PREFIX
            ),
        ));
    }
    Ok(out)
}

/// On finish done with success (in the same transaction as finish_close): when `job` started the queue item in
/// closes_q, its open items become closed (closed_by is the job name). Returns the closed IDs.
pub fn close_for_finished(conn: &Connection, job: &str) -> Res<Vec<i64>> {
    let mut st = conn.prepare(&format!(
        "SELECT b.id, b.closes_q FROM backlog b JOIN queue q ON q.id = b.closes_q
         WHERE q.started = ?1 AND b.{OPEN_SQL} ORDER BY b.id"
    ))?;
    let hits = st
        .query_map(params![job], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let now = timefmt::now_ms();
    let mut out = Vec::new();
    for (id, qid) in hits {
        let note = format!("job {job} of queue {qid} finished with done, success");
        conn.execute(
            "UPDATE backlog SET state=?2, closed_at=?3, closed_by=?4, note=?5 WHERE id=?1",
            params![id, BacklogState::Closed, now, job, note],
        )?;
        message::event(
            conn,
            Some(job),
            "lead",
            names::BACKLOG_EVENT,
            &json!({"op": names::OP_BACKLOG_CLOSE, "id": id, "queue": qid, "auto": true, "why": note}),
        )?;
        out.push(id);
    }
    Ok(out)
}

/// The project of an item: of its source job, of its `when` job, or of the queue item it closes (None when it has none,
/// such as an item added by hand).
fn project_of(conn: &Connection, it: &Item) -> Res<Option<String>> {
    for j in [&it.source_job, &it.when_job].into_iter().flatten() {
        let p: Option<String> = conn
            .query_row("SELECT project FROM jobs WHERE name=?1", params![j], |r| {
                r.get(0)
            })
            .optional()?;
        if p.is_some() {
            return Ok(p);
        }
    }
    let Some(q) = it
        .closes_q
        .map(|q| queue::get(conn, q))
        .transpose()?
        .flatten()
    else {
        return Ok(None);
    };
    Ok(crate::startargs::parse_start(&q.args)
        .ok()
        .map(|sa| sa.project))
}

/// What an open item is checked against ([`queue::done_since`]): jobs of its project (every project when it has none)
/// that ended with success since it was added. Its text is not read, so only a job that names it as `B<n>` matches.
fn target(conn: &Connection, it: &Item) -> Res<queue::DoneTarget> {
    Ok(queue::DoneTarget {
        project: project_of(conn, it)?,
        since: it.at,
        qid: None,
        backlog: vec![it.id],
        text: String::new(),
        skip: Vec::new(),
    })
}

/// Whether the reasons say the job names item `id` without closing it (the closed ones are closed by
/// [`close_for_finished`]).
fn names_item(why: &[queue::DoneWhy], id: i64) -> bool {
    why.contains(&queue::DoneWhy::NamesBacklog(id))
}

/// The jobs that may have done an open item: they ended with success since it was added and name it (newest first;
/// empty for an item that is not open). The ones the banto checked ([`checked_jobs`]) are still in it.
fn maybe_done(conn: &Connection, reads: &mut queue::DoneReads, it: &Item) -> Res<Vec<String>> {
    if !it.is_open() {
        return Ok(Vec::new());
    }
    Ok(queue::done_since(conn, reads, &target(conn, it)?)?
        .strong
        .into_iter()
        .filter(|d| names_item(&d.why, it.id))
        .map(|d| d.job)
        .collect())
}

/// The (item ID, job) pairs of every `backlog checked`. A command reads them once for all its items.
fn checked_jobs(conn: &Connection) -> Res<HashSet<(i64, String)>> {
    Ok(conn
        .prepare(
            "SELECT json_extract(e.data, '$.id'), j.value FROM events e, json_each(e.data, '$.jobs') j
             WHERE e.ev=?1 AND json_extract(e.data, '$.op')=?2",
        )?
        .query_map(
            params![names::BACKLOG_EVENT, names::OP_BACKLOG_CHECKED],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        .collect::<rusqlite::Result<_>>()?)
}

/// `backlog checked`: the banto read `jobs` and the open item stays open, so they no longer mark it. Every job must be a
/// maybe-done job of the item (exit 2); when all are checked already it is exit 7. Returns the item and the jobs that
/// still mark it.
pub fn set_checked(
    conn: &Connection,
    actor: &str,
    id: i64,
    jobs: &[String],
) -> Res<(Item, Vec<String>)> {
    let it = must_open(conn, id)?;
    let b = fmt_id(id);
    let checked = checked_jobs(conn)?;
    let (old, marks): (Vec<String>, Vec<String>) =
        maybe_done(conn, &mut queue::DoneReads::new(conn)?, &it)?
            .into_iter()
            .partition(|j| checked.contains(&(id, j.clone())));
    if let Some(j) = jobs.iter().find(|j| !old.contains(j) && !marks.contains(j)) {
        return Err(Fail::usage(
            format!("{j} is not a maybe-done job of backlog {b} (nothing written)"),
            if marks.is_empty() {
                format!("{b} has no maybe-done job to check (see {BIN} backlog list)")
            } else {
                format!("give jobs that mark {b} now: {}", marks.join(","))
            },
        ));
    }
    let (new, left): (Vec<String>, Vec<String>) = marks.into_iter().partition(|j| jobs.contains(j));
    if new.is_empty() {
        return Err(Fail::new(
            Code::Already,
            format!("already checked for backlog {b}: {}", jobs.join(",")),
            format!("nothing to do (see the marks with {BIN} backlog list)"),
        ));
    }
    message::event(
        conn,
        None,
        actor,
        names::BACKLOG_EVENT,
        &json!({"op": names::OP_BACKLOG_CHECKED, "id": id, "jobs": new}),
    )?;
    Ok((it, left))
}

/// On finish done with success (before the job is closed): the open items that `job` names without closing them. They
/// stay open; the banto closes them.
pub fn maybe_done_by(conn: &Connection, job: &str) -> Res<Vec<Item>> {
    let mut reads = queue::DoneReads::new(conn)?;
    let mut out = Vec::new();
    for it in list(conn, false)? {
        if names_item(
            &queue::done_by(conn, &mut reads, &target(conn, &it)?, job)?,
            it.id,
        ) {
            out.push(it);
        }
    }
    Ok(out)
}

/// The lines that show the banto the items `job` may have done, each with a ready close command and a ready
/// checked command (none when empty).
pub fn maybe_done_lines(job: &str, items: &[Item]) -> Vec<String> {
    if items.is_empty() {
        return Vec::new();
    }
    let mut out = vec![format!(
        "Open backlog items this job names (maybe done; still open): {}",
        items.len()
    )];
    for it in items {
        let b = fmt_id(it.id);
        out.push(format!(
            "{b} {}: if it did it, {BIN} backlog close {b} --why 'done in {job}'; if not: {BIN} backlog checked {b} {job}",
            first_line(&it.title, 60)
        ));
    }
    out
}

/// The hold of an open item: the last op hold of events when no op unhold came after it.
#[derive(Debug, Clone)]
pub struct Hold {
    /// the seq of the hold event (one release and one wake per hold)
    pub seq: i64,
    pub reason: String,
    /// its after: and until: conditions now
    pub check: HoldCheck,
    /// the release of this hold is in events
    pub released: bool,
}

impl Hold {
    /// Whether the item still waits (released holds read as none).
    pub fn effective(&self) -> bool {
        !self.released && !self.check.released()
    }
}

/// The hold of item `id` (None when it has none, or the last op was unhold). The stored reason was checked by
/// `backlog hold`, so it always has after: or until:.
pub fn hold_of(conn: &Connection, id: i64) -> Res<Option<Hold>> {
    let last: Option<(i64, String, Option<String>)> = conn
        .query_row(
            "SELECT seq, json_extract(data, '$.op'), json_extract(data, '$.reason') FROM events
             WHERE ev=?1 AND json_extract(data, '$.id')=?2 AND json_extract(data, '$.op') IN (?3, ?4)
             ORDER BY seq DESC LIMIT 1",
            params![
                names::BACKLOG_EVENT,
                id,
                names::OP_BACKLOG_HOLD,
                names::OP_BACKLOG_UNHOLD
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((seq, op, Some(reason))) = last else {
        return Ok(None);
    };
    let Some(spec) = (op == names::OP_BACKLOG_HOLD)
        .then(|| queue::parse_hold(&reason))
        .flatten()
    else {
        return Ok(None);
    };
    Ok(Some(Hold {
        seq,
        check: queue::check_spec(conn, spec, queue::AfterRule::Ended)?,
        released: hold_event(conn, names::BACKLOG_HOLD_RELEASED_EVENT, id, seq)?,
        reason,
    }))
}

/// Whether events has `ev` for hold `seq` of item `id`.
fn hold_event(conn: &Connection, ev: &str, id: i64, seq: i64) -> Res<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE ev=?1 AND json_extract(data, '$.id')=?2
         AND json_extract(data, '$.hold')=?3",
        params![ev, id, seq],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// The open items with a hold, oldest first.
fn holds(conn: &Connection) -> Res<Vec<(Item, Hold)>> {
    let mut out = Vec::new();
    for it in list(conn, false)? {
        if let Some(h) = hold_of(conn, it.id)? {
            out.push((it, h));
        }
    }
    Ok(out)
}

/// Writes the release of every hold whose conditions are met and whose release is not in events yet. Inside a write
/// transaction it looks again, so two readers never write it twice. Returns how many it wrote.
pub fn record_released(conn: &Connection) -> Res<usize> {
    let mut n = 0;
    for (it, h) in holds(conn)? {
        if h.released || !h.check.released() {
            continue;
        }
        message::event(
            conn,
            None,
            "banto",
            names::BACKLOG_HOLD_RELEASED_EVENT,
            &json!({"id": it.id, "hold": h.seq, "jobs": h.check.done, "ended": h.check.ended}),
        )?;
        n += 1;
    }
    Ok(n)
}

/// Records the released holds (no write transaction when reading is enough; a failure does not stop the wake check),
/// as `queue::note_released` does for the queue.
pub fn note_released(l: &mut Ledger) {
    let due = l.read(|tx| {
        Ok(holds(tx)?
            .iter()
            .any(|(_, h)| !h.released && h.check.released()))
    });
    if due.unwrap_or(false) {
        let _ = l.write_quiet(|tx| record_released(tx));
    }
}

/// The released holds the banto was not woken for, and the wake text.
#[derive(Debug, Clone)]
pub struct BacklogWake {
    /// (item ID, seq of its hold)
    pub items: Vec<(i64, i64)>,
    pub lines: Vec<String>,
}

/// The wake for the open items whose hold was released and not woken for (None when none).
pub fn wake(conn: &Connection) -> Res<Option<BacklogWake>> {
    wake_of(conn, |_| true)
}

/// [`wake`] of the holds (item ID, seq) that `keep` accepts.
fn wake_of(conn: &Connection, keep: impl Fn((i64, i64)) -> bool) -> Res<Option<BacklogWake>> {
    let mut items = Vec::new();
    let mut lines = Vec::new();
    for (it, h) in holds(conn)? {
        if !h.released
            || !keep((it.id, h.seq))
            || hold_event(conn, names::BACKLOG_HOLD_WOKEN_EVENT, it.id, h.seq)?
        {
            continue;
        }
        items.push((it.id, h.seq));
        let mut line = format!(
            "backlog {} {}: its hold is over ({})",
            fmt_id(it.id),
            first_line(&it.title, 60),
            h.reason
        );
        // how each after: job ended, so the banto decides with the outcome
        let ended: Vec<String> = h
            .check
            .done
            .iter()
            .map(|j| format!("{j} (done, {})", Outcome::Success.label()))
            .chain(h.check.ended.iter().cloned())
            .collect();
        if !ended.is_empty() {
            line.push_str(&format!("; after: jobs ended: {}", ended.join(", ")));
        }
        lines.push(line);
    }
    if items.is_empty() {
        return Ok(None);
    }
    lines.push(format!(
        "{NEXT}see {BIN} backlog list, then start it with {BIN} queue add --{} <B> …, hold it again with {BIN} backlog hold <B> --reason '<reason>', or drop it with {BIN} backlog drop <B> --why '<reason>'",
        names::QUEUE_CLOSES_FLAG
    ));
    // one wake text, marked like every text bnt passes to the banto
    let lines = vec![crate::deliver::marked(&lines.join("\n"))];
    Ok(Some(BacklogWake { items, lines }))
}

/// Writes that the banto was woken for `w`'s holds, so they do not wake it again. It reads them again first (call it
/// inside a write transaction): only a hold that is still the item's hold, released and not woken for gets the mark, so
/// a hold the other path (the watcher or the SDK tick) marked after `w` was read is not marked twice. Returns the wake
/// of the holds it marked (None when none): the watcher gives only that one.
pub fn mark_woken(conn: &Connection, w: &BacklogWake, actor: &str) -> Res<Option<BacklogWake>> {
    let Some(now) = wake_of(conn, |item| w.items.contains(&item))? else {
        return Ok(None);
    };
    for (id, seq) in &now.items {
        message::event(
            conn,
            None,
            actor,
            names::BACKLOG_HOLD_WOKEN_EVENT,
            &json!({"id": id, "hold": seq}),
        )?;
    }
    Ok(Some(now))
}

/// `backlog hold` (`reason` set) and `backlog unhold` (None) of an open item. A hold whose release is not written yet
/// is exit 7 for hold, and no such hold is exit 7 for unhold (an unhold before the release means no wake). The after: names and the until: time are checked before anything is written
/// ([`queue::hold_reason`]). Returns the item and the rewrites of after: names.
pub fn set_hold(
    conn: &Connection,
    actor: &str,
    id: i64,
    reason: Option<&str>,
) -> Res<(Item, queue::Resolved)> {
    let it = must_open(conn, id)?;
    let on = hold_of(conn, id)?.filter(|h| !h.released);
    let (data, resolved) = match (reason, &on) {
        (Some(_), Some(h)) => {
            return Err(Fail::new(
                Code::Already,
                format!("backlog {} is already on hold ({})", fmt_id(id), h.reason),
                format!(
                    "nothing to do (to change it: {BIN} backlog unhold {} first)",
                    fmt_id(id)
                ),
            ));
        }
        (None, None) => {
            return Err(Fail::new(
                Code::Already,
                format!("backlog {} is not on hold", fmt_id(id)),
                format!("nothing to do (see the holds with {BIN} backlog list)"),
            ));
        }
        (Some(r), None) => {
            // the project of the job that added the item (if any) decides a #<PR> found in two repos
            let project: Option<String> = match &it.source_job {
                Some(j) => conn
                    .query_row("SELECT project FROM jobs WHERE name=?1", params![j], |r| {
                        r.get(0)
                    })
                    .optional()?,
                None => None,
            };
            let (r, resolved) = queue::hold_reason(conn, r, project.as_deref())?;
            (
                json!({"op": names::OP_BACKLOG_HOLD, "id": id, "reason": r}),
                resolved,
            )
        }
        (None, Some(_)) => (
            json!({"op": names::OP_BACKLOG_UNHOLD, "id": id}),
            Vec::new(),
        ),
    };
    message::event(conn, None, actor, names::BACKLOG_EVENT, &data)?;
    Ok((it, resolved))
}

/// The counts of open items (the text and the JSON of status).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub new: i64,
    pub kept: i64,
    /// the checks among the open items
    pub check: i64,
}

impl Counts {
    pub fn open(&self) -> i64 {
        self.new + self.kept
    }

    pub fn json(&self) -> Value {
        json!({"new": self.new, "kept": self.kept, "check": self.check})
    }

    /// The line of the status text (None without open items).
    pub fn line(&self) -> Option<String> {
        (self.open() > 0).then(|| {
            format!(
                "backlog: open: {} (new: {}, kept: {}; checks among them: {}). See {BIN} backlog list",
                self.open(),
                self.new,
                self.kept,
                self.check
            )
        })
    }
}

pub fn counts(conn: &Connection) -> Res<Counts> {
    Ok(conn.query_row(
        &format!(
            "SELECT
               coalesce(sum(state='new'), 0), coalesce(sum(state='kept'), 0), coalesce(sum(kind='check'), 0)
             FROM backlog WHERE {OPEN_SQL}"
        ),
        [],
        |r| {
            Ok(Counts {
                new: r.get(0)?,
                kept: r.get(1)?,
                check: r.get(2)?,
            })
        },
    )?)
}

fn row_line(it: &Item, hold: Option<&Hold>, maybe: &[String]) -> String {
    let mut s = format!(
        "{} {} {} {}",
        fmt_id(it.id),
        it.kind.label(),
        it.state,
        first_line(&it.title, 60)
    );
    if let Some(w) = &it.when_job {
        s.push_str(&format!(" when={w}"));
    }
    if let Some(r) = &it.source_job {
        s.push_str(&format!(" source={r}"));
    }
    if let Some(q) = it.closes_q {
        s.push_str(&format!(" closes=queue {q}"));
    }
    if let Some(r) = &it.reason {
        s.push_str(&format!(" reason={}", first_line(r, 40)));
    }
    if let Some(h) = hold.filter(|h| h.effective()) {
        s.push_str(&format!(" hold={} ({})", h.reason, h.check.note()));
    }
    if !maybe.is_empty() {
        s.push_str(&format!(
            " {}{}",
            names::BACKLOG_MAYBE_DONE_MARK,
            maybe.join(",")
        ));
    }
    if !it.is_open() {
        s.push_str(&format!(
            " {}={}",
            it.state,
            it.note.as_deref().unwrap_or("no reason")
        ));
    }
    s
}

fn item_json(it: &Item, hold: Option<&Hold>, maybe: &[String]) -> Value {
    json!({
        "id": it.id,
        "label": fmt_id(it.id),
        "at": it.at,
        "kind": it.kind,
        "state": it.state,
        "title": it.title,
        "reason": it.reason,
        "body": it.body,
        "source_job": it.source_job,
        "when_job": it.when_job,
        "closes_q": it.closes_q,
        "closed_at": it.closed_at,
        "closed_by": it.closed_by,
        "note": it.note,
        "hold_reason": hold.map(|h| &h.reason),
        "hold_effective": hold.is_some_and(Hold::effective),
        "hold_note": hold.filter(|h| h.effective()).map(|h| h.check.note()),
        "maybe_done_by": maybe,
    })
}

/// An item of list with the hold and the maybe-done jobs ([`maybe_done`], without the checked ones) of an open one.
struct ListRow {
    it: Item,
    hold: Option<Hold>,
    maybe: Vec<String>,
}

/// The items of list with the hold and the maybe-done jobs of each open one.
fn list_holds(conn: &Connection, all: bool) -> Res<Vec<ListRow>> {
    let mut reads = queue::DoneReads::new(conn)?;
    let checked = checked_jobs(conn)?;
    list(conn, all)?
        .into_iter()
        .map(|it| {
            let hold = if it.is_open() {
                hold_of(conn, it.id)?
            } else {
                None
            };
            let mut maybe = maybe_done(conn, &mut reads, &it)?;
            maybe.retain(|j| !checked.contains(&(it.id, j.clone())));
            Ok(ListRow { it, hold, maybe })
        })
        .collect()
}

fn usage() -> String {
    format!(
        "{BIN} backlog add [--check --when <job>] [--reason R] <title> (job text on stdin, optional) | {BIN} backlog list [--all] [--json] | {BIN} backlog keep <B> | {BIN} backlog drop <B> --why W | {BIN} backlog close <B> --why W | {BIN} backlog checked <B> <job>[,<job>…] (you read these maybe-done jobs and the item stays open) | {BIN} backlog hold <B> --reason '{a}<job|{q}<ID>|{p}<PR>|queued title>[,…] {u}<YYYY-MM-DD[THH:MM]> <text>' (after: and/or until: (local time); when every named job finishes (done, success) and the time has come, the watcher wakes the banto once for it) | {BIN} backlog unhold <B>",
        a = names::QUEUE_AFTER_PREFIX,
        q = names::QUEUE_AFTER_QID_PREFIX,
        p = names::QUEUE_AFTER_PR_PREFIX,
        u = names::QUEUE_UNTIL_PREFIX
    )
}

/// A reason with a value (empty counts as none).
fn nonempty(v: Option<&str>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub fn cmd_backlog(rest: &[String], env: &Env) -> Res<()> {
    let usage = usage();
    let Some(sub) = rest.first().map(String::as_str) else {
        return Err(Fail::usage(
            "after backlog: add, list, keep, drop, close, checked, hold or unhold",
            usage,
        ));
    };
    let rest = &rest[1..];
    match sub {
        "add" => {
            let a = Args::parse(rest, &["when", "reason"], &["check"], &usage)?;
            let title = a.pos.join(" ");
            let title = title.trim();
            if title.is_empty() {
                return Err(Fail::usage("no title", usage));
            }
            let when = nonempty(a.val("when"));
            let check = a.has("check");
            if check && when.is_none() {
                return Err(Fail::usage(
                    "--check needs --when <job> (the job that triggers the check)",
                    format!("{BIN} backlog add --check --when <job> '<title>'"),
                ));
            }
            if !check && when.is_some() {
                return Err(Fail::usage(
                    "--when goes with --check",
                    format!("{BIN} backlog add --check --when <job> '<title>'"),
                ));
            }
            let reason = nonempty(a.val("reason"));
            let (mut l, ctx) = open_ctx(env)?;
            let role = ctx.require_role(
                &[
                    crate::context::RoleKind::Banto,
                    crate::context::RoleKind::Lead,
                ],
                &format!("{BIN} backlog add"),
            )?;
            let actor = role.kind().as_str();
            let body = read_body_opt()?;
            let kind = if check {
                BacklogKind::Check
            } else {
                BacklogKind::Cand
            };
            let id = l.write(|tx| {
                add_item(
                    tx,
                    actor,
                    &NewItem {
                        kind,
                        state: BacklogState::Kept,
                        title,
                        reason: reason.as_deref(),
                        body: body.as_deref(),
                        source_job: None,
                        when_job: when.as_deref(),
                    },
                )
            })?;
            println!("Added: backlog {} ({}) {title}", fmt_id(id), kind.label());
            println!(
                "{NEXT}when you start it, link it with {BIN} queue add --{} {} … (closed when that job finishes with done, success)",
                names::QUEUE_CLOSES_FLAG,
                fmt_id(id)
            );
            Ok(())
        }
        "list" => {
            let a = Args::parse(rest, &[], &["all", "json"], &usage)?;
            no_args(&a.pos, &usage)?;
            let all = a.has("all");
            let (mut l, _ctx) = open_ctx(env)?;
            if a.has("json") {
                let v = l.read(|tx| {
                    let mut v = crate::jsonout::head(tx)?;
                    v.insert("all".into(), json!(all));
                    v.insert(
                        "backlog".into(),
                        json!(
                            list_holds(tx, all)?
                                .iter()
                                .map(|r| item_json(&r.it, r.hold.as_ref(), &r.maybe))
                                .collect::<Vec<_>>()
                        ),
                    );
                    Ok(Value::Object(v))
                })?;
                println!("{}", serde_json::to_string(&v)?);
                return Ok(());
            }
            let rows = l.read(|tx| list_holds(tx, all))?;
            for r in &rows {
                println!("{}", row_line(&r.it, r.hold.as_ref(), &r.maybe));
            }
            println!("Backlog: {}", rows.len());
            if rows.iter().any(|r| !r.maybe.is_empty()) {
                println!(
                    "{NEXT}read the jobs after {}; if they did it: {BIN} backlog close <B> --why 'done in <job>'; if not: {BIN} backlog checked <B> <job>[,…]",
                    names::BACKLOG_MAYBE_DONE_MARK
                );
            } else if rows.iter().any(|r| r.it.state == BacklogState::New) {
                println!(
                    "{NEXT}keep the new ones with {BIN} backlog keep <B> or drop them with {BIN} backlog drop <B> --why '<reason>'"
                );
            } else {
                println!("{NEXT}nothing to do");
            }
            Ok(())
        }
        "keep" => {
            let a = Args::parse(rest, &[], &[], &usage)?;
            let [id] = a.pos.as_slice() else {
                return Err(Fail::usage("give one backlog ID to keep", usage));
            };
            let id = parse_id(id)?;
            let (mut l, ctx) = open_ctx(env)?;
            let role = ctx.require_role(
                &[
                    crate::context::RoleKind::Banto,
                    crate::context::RoleKind::Ui,
                ],
                &format!("{BIN} backlog keep"),
            )?;
            let actor = role.kind().as_str();
            let changed = l.write(|tx| keep(tx, actor, id))?;
            if changed {
                println!("Kept: backlog {}", fmt_id(id));
            } else {
                println!("Already kept: backlog {} (nothing done)", fmt_id(id));
            }
            println!("{NEXT}nothing to do");
            Ok(())
        }
        "drop" | "close" => {
            let a = Args::parse(rest, &["why"], &[], &usage)?;
            let [id] = a.pos.as_slice() else {
                return Err(Fail::usage(format!("give one backlog ID to {sub}"), usage));
            };
            let id = parse_id(id)?;
            let why = nonempty(a.val("why")).ok_or_else(|| {
                Fail::usage(
                    "no reason",
                    format!(
                        "{BIN} backlog {sub} {} --why '<reason>' (e.g. --why 'done in PR #3')",
                        fmt_id(id)
                    ),
                )
            })?;
            let (mut l, ctx) = open_ctx(env)?;
            let state = if sub == "close" {
                BacklogState::Closed
            } else {
                BacklogState::Dropped
            };
            // the ui role may drop an item; closing one (the work is done) stays the banto's
            let allowed: &[crate::context::RoleKind] = match state {
                BacklogState::Dropped => &[
                    crate::context::RoleKind::Banto,
                    crate::context::RoleKind::Ui,
                ],
                BacklogState::Closed | BacklogState::New | BacklogState::Kept => {
                    &[crate::context::RoleKind::Banto]
                }
            };
            let role = ctx.require_role(allowed, &format!("{BIN} backlog {sub}"))?;
            let actor = role.kind().as_str();
            let it = l.write(|tx| end(tx, actor, id, state, &why))?;
            println!(
                "Marked {}: backlog {} ({}) reason={why}",
                state,
                fmt_id(id),
                first_line(&it.title, 60)
            );
            println!("{NEXT}nothing to do (it stays in {BIN} backlog list --all)");
            Ok(())
        }
        "checked" => {
            let a = Args::parse(rest, &[], &[], &usage)?;
            let [id, jobs] = a.pos.as_slice() else {
                return Err(Fail::usage(
                    "give one backlog ID and the jobs you read",
                    format!("{BIN} backlog checked <B> <job>[,<job>…]"),
                ));
            };
            let id = parse_id(id)?;
            let jobs: Vec<String> = jobs.split(',').map(|j| j.trim().to_string()).collect();
            let (mut l, ctx) = open_ctx(env)?;
            let role = ctx.require_role(
                &[crate::context::RoleKind::Banto],
                &format!("{BIN} backlog checked"),
            )?;
            let actor = role.kind().as_str();
            let (it, left) = l.write(|tx| set_checked(tx, actor, id, &jobs))?;
            println!(
                "Checked: backlog {} ({}) stays {}; no longer marked with {}",
                fmt_id(id),
                first_line(&it.title, 60),
                it.state,
                jobs.join(",")
            );
            if left.is_empty() {
                println!("{NEXT}nothing to do");
            } else {
                println!("{NEXT}read the jobs that still mark it: {}", left.join(","));
            }
            Ok(())
        }
        "hold" | "unhold" => {
            let on = sub == "hold";
            let a = Args::parse(rest, &["reason"], &[], &usage)?;
            let [id] = a.pos.as_slice() else {
                return Err(Fail::usage(format!("give one backlog ID to {sub}"), usage));
            };
            let id = parse_id(id)?;
            let reason = nonempty(a.val("reason"));
            let form = format!(
                "{BIN} backlog hold {} --reason '{}<job|{}<ID>|{}<PR>> {}<YYYY-MM-DD[THH:MM]> <text>' (after:, until: or both)",
                fmt_id(id),
                names::QUEUE_AFTER_PREFIX,
                names::QUEUE_AFTER_QID_PREFIX,
                names::QUEUE_AFTER_PR_PREFIX,
                names::QUEUE_UNTIL_PREFIX
            );
            match (on, reason.as_deref()) {
                (false, Some(_)) => {
                    return Err(Fail::usage("unhold does not take --reason", usage));
                }
                (true, None) => return Err(Fail::usage("no reason", form)),
                // a backlog hold only exists to wait: an ordinary reason is refused
                (true, Some(r)) if queue::parse_hold(r).is_none() => {
                    return Err(Fail::usage(
                        format!(
                            "the reason does not start with {} or {} (not held)",
                            names::QUEUE_AFTER_PREFIX,
                            names::QUEUE_UNTIL_PREFIX
                        ),
                        form,
                    ));
                }
                // HoldCheck::released is never true with another condition: such a hold would never wake the banto
                (true, Some(r)) if queue::parse_hold(r).is_some_and(|h| h.other.is_some()) => {
                    return Err(Fail::usage(
                        format!(
                            "a hold with another condition after {} is never released (not held)",
                            names::QUEUE_AFTER_OTHER_SEP
                        ),
                        form,
                    ));
                }
                _ => {}
            }
            let (mut l, ctx) = open_ctx(env)?;
            let role = ctx.require_role(
                &[
                    crate::context::RoleKind::Banto,
                    crate::context::RoleKind::Lead,
                    crate::context::RoleKind::Ui,
                ],
                &format!("{BIN} backlog {sub}"),
            )?;
            let actor = role.kind().as_str();
            let (it, resolved) = l.write(|tx| set_hold(tx, actor, id, reason.as_deref()))?;
            let title = first_line(&it.title, 60);
            if on {
                println!("On hold: backlog {} ({title})", fmt_id(id));
                for r in &resolved {
                    println!("{}", r.line(names::QUEUE_AFTER_PREFIX));
                }
                println!(
                    "{NEXT}nothing to do (the watcher wakes the banto once when the hold is over; to undo: {BIN} backlog unhold {})",
                    fmt_id(id)
                );
            } else {
                println!("Hold removed: backlog {} ({title})", fmt_id(id));
                println!("{NEXT}nothing to do");
            }
            Ok(())
        }
        other => Err(Fail::usage(
            format!("unknown backlog command: {other}"),
            usage,
        )),
    }
}

/// One item of the "## Next candidates" section of the final body ([`parse_cands`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cand {
    pub title: String,
    pub reason: String,
    pub body: String,
}

/// The indented fields under the title of an item of the next candidates section (reason, job text), in Japanese.
const CAND_REASON_JA: &str = "理由";
const CAND_BODY_JA: &str = "依頼文";
/// How to say that there are no candidates (`- なし`), in Japanese.
const CAND_NONE_JA: &str = "なし";
/// The fields and "none" (`  - Why:`, `  - Job:`, `- none`).
const CAND_REASON: &str = "Why";
const CAND_BODY: &str = "Job";
const CAND_NONE: &str = "none";

/// Whether a line (without surrounding spaces) is the heading of the next candidates section
/// ([`names::NEXT_CANDS_HEAD`] or the Japanese [`names::NEXT_CANDS_HEAD_JA`]).
pub fn is_cands_head(t: &str) -> bool {
    t == names::NEXT_CANDS_HEAD_JA || t == names::NEXT_CANDS_HEAD
}

/// Whether the item says there are no candidates (`- none`, `- なし`).
fn is_cand_none(title: &str) -> bool {
    title == CAND_NONE_JA || title.eq_ignore_ascii_case(CAND_NONE)
}

/// The fix for the format of the next candidates (the source of the format; `bnt post final` prints it when it refuses).
pub fn cands_fix() -> String {
    format!(
        "Format: after the decisions and before \"{}\", put a \"{}\" section; under each \"- <title>\" write indented \"  - {CAND_REASON}: …\" and \"  - {CAND_BODY}: …\" (up to {}; \"- {CAND_NONE}\" if there are none; the section is optional)",
        crate::decisions::HISTORY_HEAD,
        names::NEXT_CANDS_HEAD,
        names::NEXT_CANDS_MAX
    )
}

fn split_colon(s: &str) -> Option<(&str, &str)> {
    let i = s.find([':', '：'])?;
    let c = s[i..].chars().next()?;
    Some((&s[..i], &s[i + c.len_utf8()..]))
}

/// Reads the "## Next candidates" of the final body (empty without the section or with `- none`). Only the part before
/// "## History" is read. A missing reason or job text, items past the limit and unknown lines in the section are Err
/// (with the line number).
pub fn parse_cands(body: &str) -> Result<Vec<Cand>, String> {
    struct Draft {
        at: usize,
        title: String,
        reason: Option<String>,
        body: Option<String>,
    }
    let head = names::NEXT_CANDS_HEAD;
    let mut items: Vec<Draft> = Vec::new();
    let mut inside = false;
    let mut seen = false;
    for (i, line) in body.lines().enumerate() {
        let at = i + 1;
        let t = line.trim();
        if crate::decisions::is_history_head(t) {
            break;
        }
        if is_cands_head(t) {
            if seen {
                return Err(format!("line {at}: two \"{head}\" sections"));
            }
            seen = true;
            inside = true;
            continue;
        }
        if line.starts_with("## ") {
            inside = false;
            continue;
        }
        if !inside || t.is_empty() {
            continue;
        }
        let indented = line.starts_with([' ', '\t']);
        let item = t.strip_prefix("- ").or((t == "-").then_some(""));
        match (indented, item) {
            (false, Some(title)) => {
                let title = title.trim();
                if title.is_empty() {
                    return Err(format!("line {at}: empty candidate title"));
                }
                items.push(Draft {
                    at,
                    title: title.to_string(),
                    reason: None,
                    body: None,
                });
            }
            (true, Some(field)) => {
                let Some(d) = items.last_mut() else {
                    return Err(format!(
                        "line {at}: a field before the candidate title \"- <title>\""
                    ));
                };
                let Some((key, val)) = split_colon(field) else {
                    return Err(format!(
                        "line {at}: unknown line in the candidates: \"{t}\""
                    ));
                };
                let k = key.trim();
                let slot = if k == CAND_REASON_JA || k.eq_ignore_ascii_case(CAND_REASON) {
                    &mut d.reason
                } else if k == CAND_BODY_JA || k.eq_ignore_ascii_case(CAND_BODY) {
                    &mut d.body
                } else {
                    return Err(format!(
                        "line {at}: unknown line in the candidates: \"{t}\""
                    ));
                };
                if slot.is_some() {
                    return Err(format!(
                        "line {at}: candidate \"{}\" has two \"- {}:\" lines",
                        d.title,
                        key.trim()
                    ));
                }
                *slot = Some(val.trim().to_string());
            }
            _ => {
                return Err(format!(
                    "line {at}: unknown line in the candidates: \"{t}\""
                ));
            }
        }
    }
    if let [only] = items.as_slice()
        && is_cand_none(&only.title)
        && only.reason.is_none()
        && only.body.is_none()
    {
        return Ok(Vec::new());
    }
    if let Some(d) = items.iter().find(|d| is_cand_none(&d.title)) {
        return Err(format!(
            "line {}: \"- {CAND_NONE}\" is only for no candidates at all (do not mix it with other items)",
            d.at
        ));
    }
    if items.len() > names::NEXT_CANDS_MAX {
        return Err(format!(
            "{} candidates (up to {})",
            items.len(),
            names::NEXT_CANDS_MAX
        ));
    }
    items
        .into_iter()
        .map(|d| {
            let need = |v: Option<String>, k: &str| {
                v.filter(|s| !s.is_empty()).ok_or_else(|| {
                    format!(
                        "line {}: candidate \"{}\" has no \"- {k}:\" or it is empty",
                        d.at, d.title
                    )
                })
            };
            Ok(Cand {
                reason: need(d.reason.clone(), CAND_REASON)?,
                body: need(d.body.clone(), CAND_BODY)?,
                title: d.title,
            })
        })
        .collect()
}

/// Puts the next candidates of a passed final, or of the body of finish done, into the backlog as unseen (new) candidates
/// (inside the write transaction of the command). A title already added from the same job is not added again (a final posted again does not repeat
/// them). Returns the added IDs.
pub fn import_cands(conn: &Connection, actor: &str, job: &str, cands: &[Cand]) -> Res<Vec<i64>> {
    let mut added = Vec::new();
    for c in cands {
        let have: Option<i64> = conn
            .query_row(
                "SELECT id FROM backlog WHERE kind=?1 AND source_job=?2 AND title=?3 LIMIT 1",
                params![BacklogKind::Cand, job, c.title],
                |r| r.get(0),
            )
            .optional()?;
        if have.is_some() {
            continue;
        }
        added.push(add_item(
            conn,
            actor,
            &NewItem {
                kind: BacklogKind::Cand,
                state: BacklogState::New,
                title: &c.title,
                reason: Some(&c.reason),
                body: Some(&c.body),
                source_job: Some(job),
                when_job: None,
            },
        )?);
    }
    Ok(added)
}

/// The line of the items that [`import_cands`] added.
pub fn added_line(added: &[i64]) -> String {
    let ids: Vec<String> = added.iter().map(|i| fmt_id(*i)).collect();
    format!("Added to the backlog: {}", ids.join(", "))
}

/// The open checks triggered by this job (when_job), oldest first.
pub fn checks_for(conn: &Connection, job: &str) -> Res<Vec<Item>> {
    let mut st = conn.prepare(&format!(
        "SELECT {COLS} FROM backlog WHERE kind=?1 AND when_job=?2 AND {OPEN_SQL} ORDER BY id"
    ))?;
    let rows = st
        .query_map(params![BacklogKind::Check, job], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The check lines of next in the final-ready and awaiting-final phases.
pub fn check_lines(conn: &Connection, job: &str) -> Res<Vec<String>> {
    Ok(checks_for(conn, job)?
        .iter()
        .map(|it| {
            format!(
                "Check: {} {}. Write the result in the final (a decision or the history), or in the body of finish done when no final is needed",
                fmt_id(it.id),
                first_line(&it.title, 80)
            )
        })
        .collect())
}

/// The line of unseen candidates in the banto's inbox (None when none).
pub fn unseen_line(conn: &Connection) -> Res<Option<String>> {
    let n = counts(conn)?.new;
    Ok((n > 0).then(|| {
        format!(
            "backlog: new candidates: {n}. See {BIN} backlog list; keep with {BIN} backlog keep <B>, drop with {BIN} backlog drop <B> --why '<reason>'"
        )
    }))
}
