//! Steps (ledger table steps): the keys of a lead's worker, verify, merge and cleanup.
//!
//! A step is unique by its key (`job/task/kind/attempt/head`). There is one row per key, and only the one who takes the
//! `todo` row with `UPDATE … WHERE key=? AND state='todo'` runs it (no changed row means someone else has it). A verify
//! after a rework has another attempt or head, so it is another row.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use crate::error::{Code, Fail, Res};
use crate::ledger::Ledger;
use crate::names::{self, BIN};
use crate::timefmt;

crate::word::word_enum! {
    /// `steps.state`.
    pub enum StepState {
        /// queued, nobody has taken it yet
        Todo => "todo",
        /// taken (owner_pid runs it)
        Running => "running",
        /// ended with success (exit 0 and so on)
        Done => "done",
        /// failed (a nonzero exit)
        Failed => "failed",
        /// the owner died while running ([`recover`]; a retake runs it again). Each state moves only by a [`Move`]
        Lost => "lost",
    }
}

crate::word::word_enum! {
    /// `steps.kind`.
    pub enum StepKind {
        /// start a worker (`bnt worker`)
        Worker => "worker",
        Verify => "verify",
        Merge => "merge",
        Cleanup => "cleanup",
        Integration => "integration",
    }
}

/// The key of a step (`job/task/kind/attempt/head`); `-` for a step without a head (worker, cleanup, wake, …).
pub fn key(job: &str, task: &str, kind: StepKind, attempt: u32, head: Option<&str>) -> String {
    format!("{job}/{task}/{kind}/{attempt}/{}", head.unwrap_or("-"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRow {
    pub id: i64,
    pub job: String,
    pub task: String,
    pub kind: StepKind,
    pub key: String,
    pub state: StepState,
    pub owner_pid: Option<i64>,
    pub attempt: u32,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub exit: Option<i64>,
}

const COLS: &str =
    "id, job, task, kind, key, state, owner_pid, attempt, started_at, ended_at, exit";

fn row(r: &rusqlite::Row) -> rusqlite::Result<StepRow> {
    Ok(StepRow {
        id: r.get(0)?,
        job: r.get(1)?,
        task: r.get(2)?,
        kind: r.get(3)?,
        key: r.get(4)?,
        state: r.get(5)?,
        owner_pid: r.get(6)?,
        attempt: r.get(7)?,
        started_at: r.get(8)?,
        ended_at: r.get(9)?,
        exit: r.get(10)?,
    })
}

/// Inserts a todo row (nothing when the key exists). True when inserted.
pub fn insert_todo(
    conn: &Connection,
    job: &str,
    task: &str,
    kind: StepKind,
    attempt: u32,
    head: Option<&str>,
) -> Res<bool> {
    let k = key(job, task, kind, attempt, head);
    let n = conn.execute(
        "INSERT INTO steps(job, task, kind, key, state, attempt) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(key) DO NOTHING",
        params![job, task, kind, k, StepState::Todo, attempt],
    )?;
    Ok(n > 0)
}

/// A move of a step row (transitions 108 to 112 of stage 20a; 107, none -> todo, is [`insert_todo`]). [`Move::from`] is
/// the guard and [`Move::to`] the state after it; [`apply`] is the one write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move<'a> {
    /// todo -> running, owned by `pid` (taken)
    Claim { pid: u32 },
    /// running -> done for exit 0, else failed
    End { exit: i64, out: Option<&'a str> },
    /// running -> todo, with no owner: refused to run later (a busy slot, the load gate, free space)
    Release,
    /// done, failed or lost -> running, owned by `pid` (run again from the command line; still one row per key)
    Retake { pid: u32 },
    /// running -> lost: the owner process is gone ([`recover`])
    Lose,
}

impl Move<'_> {
    /// The states the move starts from.
    pub fn from(self) -> &'static [StepState] {
        match self {
            Move::Claim { .. } => &[StepState::Todo],
            Move::End { .. } | Move::Release | Move::Lose => &[StepState::Running],
            Move::Retake { .. } => &[StepState::Done, StepState::Failed, StepState::Lost],
        }
    }

    /// The state after the move.
    pub fn to(self) -> StepState {
        match self {
            Move::Claim { .. } | Move::Retake { .. } => StepState::Running,
            Move::End { exit: 0, .. } => StepState::Done,
            Move::End { .. } => StepState::Failed,
            Move::Release => StepState::Todo,
            Move::Lose => StepState::Lost,
        }
    }
}

/// Moves the row of `key` when its state is one of [`Move::from`]. True when moved (no changed row: another process
/// moved it first, or it is in another state).
pub fn apply(conn: &Connection, key: &str, m: Move) -> Res<bool> {
    let from = m
        .from()
        .iter()
        .map(|s| format!("'{s}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql =
        |set: &str| format!("UPDATE steps SET state=?1, {set} WHERE key=?2 AND state IN ({from})");
    let to = m.to();
    let now = timefmt::now_ms();
    let n = match m {
        Move::Claim { pid } => conn.execute(
            &sql("owner_pid=?3, started_at=?4"),
            params![to, key, pid, now],
        )?,
        Move::End { exit, out } => conn.execute(
            &sql("exit=?3, out_path=?4, ended_at=?5"),
            params![to, key, exit, out, now],
        )?,
        Move::Release => conn.execute(&sql("owner_pid=NULL, started_at=NULL"), params![to, key])?,
        Move::Retake { pid } => conn.execute(
            &sql("owner_pid=?3, started_at=?4, ended_at=NULL, exit=NULL"),
            params![to, key, pid, now],
        )?,
        Move::Lose => conn.execute(&sql("ended_at=?3"), params![to, key, now])?,
    };
    Ok(n > 0)
}

pub fn get(conn: &Connection, key: &str) -> Res<Option<StepRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLS} FROM steps WHERE key=?1"),
            params![key],
            row,
        )
        .optional()?)
}

/// The name of a step (what its key is made of).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub job: String,
    pub task: String,
    pub kind: StepKind,
    pub attempt: u32,
    pub head: Option<String>,
}

impl Spec {
    pub fn new(job: &str, task: &str, kind: StepKind, attempt: u32, head: Option<&str>) -> Spec {
        Spec {
            job: job.into(),
            task: task.into(),
            kind,
            attempt,
            head: head.map(str::to_string),
        }
    }

    pub fn key(&self) -> String {
        key(
            &self.job,
            &self.task,
            self.kind,
            self.attempt,
            self.head.as_deref(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Take {
    /// taken (now running, owned by this process)
    Took,
    /// someone else has it (running)
    Busy,
    /// already ended (done, failed or lost: the state). Take it with `retake` to run it again
    Ended(StepState),
}

/// Takes a step: inserts the todo row (nothing when the key exists) and takes it when todo. A running row whose owner is
/// gone is lost first ([`recover`]). With `retake`, an ended row (done, failed, lost) is put back to running and taken
/// too (a lead or the banto running it again from the command line; still one row per key).
pub fn take(conn: &Connection, s: &Spec, actor: &str, owner_pid: u32, retake: bool) -> Res<Take> {
    insert_todo(conn, &s.job, &s.task, s.kind, s.attempt, s.head.as_deref())?;
    recover(conn, s, actor)?;
    let k = s.key();
    if apply(conn, &k, Move::Claim { pid: owner_pid })? {
        return Ok(Take::Took);
    }
    let st = get(conn, &k)?.map(|r| r.state).unwrap_or(StepState::Todo);
    if st == StepState::Running {
        return Ok(Take::Busy);
    }
    if retake && apply(conn, &k, Move::Retake { pid: owner_pid })? {
        return Ok(Take::Took);
    }
    Ok(Take::Ended(st))
}

/// A running row whose owner process is gone (it died, or ended without writing the end): marks it lost and writes
/// events op=recover with the dead pid. True when marked. A row whose owner is alive stays running.
pub fn recover(conn: &Connection, s: &Spec, actor: &str) -> Res<bool> {
    let k = s.key();
    let Some(r) = get(conn, &k)? else {
        return Ok(false);
    };
    if r.state != StepState::Running || r.owner_pid.is_some_and(crate::sys::pid_alive) {
        return Ok(false);
    }
    let lost = apply(conn, &k, Move::Lose)?;
    if lost {
        event(conn, s, actor, "recover", json!({"pid": r.owner_pid}))?;
    }
    Ok(lost)
}

/// Changes the owner of a running row (a verify runs in a child, which ends it).
pub fn set_owner(conn: &Connection, key: &str, owner_pid: u32) -> Res<()> {
    conn.execute(
        "UPDATE steps SET owner_pid=?1 WHERE key=?2 AND state=?3",
        params![owner_pid, key, StepState::Running],
    )?;
    Ok(())
}

/// The events ev='step' (start and end of steps; `op` is start, end, release or recover).
pub fn event(
    conn: &Connection,
    s: &Spec,
    actor: &str,
    op: &str,
    extra: serde_json::Value,
) -> Res<()> {
    let mut d = json!({"op": op, "key": s.key(), "kind": s.kind, "task": s.task});
    if let (Some(m), serde_json::Value::Object(x)) = (d.as_object_mut(), extra) {
        m.extend(x);
    }
    crate::message::event(conn, Some(&s.job), actor, names::STEP_EVENT, &d)?;
    Ok(())
}

/// Ends a taken step (done for exit 0, else failed) and writes events op=end.
pub fn end(conn: &Connection, s: &Spec, actor: &str, exit: i64, out: Option<&str>) -> Res<()> {
    if apply(conn, &s.key(), Move::End { exit, out })? {
        event(conn, s, actor, "end", json!({"exit": exit}))?;
    }
    Ok(())
}

/// A refusal to run later (busy slot, load, free space): the step goes back to todo.
pub fn is_later(f: &Fail) -> bool {
    matches!(f.code, Code::Later | Code::Gate | Code::Full)
}

#[derive(Debug)]
pub enum Guarded<T> {
    Ran(T),
    /// someone else runs it (running)
    Busy,
    /// already ended
    Ended,
}

/// Guards step `f` by its key: when taken, writes events op=start, runs it and writes the end (exit 0 or the code of the
/// Fail). A refusal to run later ([`is_later`]) goes back to todo. When it cannot be taken, it does not run.
pub fn guarded<T>(
    l: &mut Ledger,
    actor: &str,
    s: &Spec,
    retake: bool,
    f: impl FnOnce(&mut Ledger) -> Res<T>,
) -> Res<Guarded<T>> {
    let pid = std::process::id();
    let t = l.write(|tx| {
        let t = take(tx, s, actor, pid, retake)?;
        if t == Take::Took {
            event(tx, s, actor, "start", json!({"pid": pid}))?;
        }
        Ok(t)
    })?;
    match t {
        Take::Busy => return Ok(Guarded::Busy),
        Take::Ended(_) => return Ok(Guarded::Ended),
        Take::Took => {}
    }
    let out = f(l);
    let k = s.key();
    let wrote = l.write_quiet(|tx| match &out {
        Ok(_) => end(tx, s, actor, 0, None),
        Err(e) if is_later(e) => {
            if apply(tx, &k, Move::Release)? {
                event(tx, s, actor, "release", json!({"exit": e.code.exit()}))?;
            }
            Ok(())
        }
        Err(e) => end(tx, s, actor, i64::from(e.code.exit()), None),
    });
    ended(out, wrote).map(Guarded::Ran)
}

/// The result of a step after writing its end (`wrote`). When the end could not be written, the row stays running with
/// this pid and the next take after this process ends finds the owner gone ([`recover`]): a failure says so in its
/// message, and a success becomes the write failure.
pub fn ended<T>(out: Res<T>, wrote: Res<()>) -> Res<T> {
    match (out, wrote) {
        (out, Ok(())) => out,
        (Ok(_), Err(w)) => Err(w),
        (Err(mut e), Err(w)) => {
            e.msg = format!(
                "{} (the step end was not written: {}; the step is taken again after this process ends)",
                e.msg, w.msg
            );
            Err(e)
        }
    }
}

/// The guard for the command line (a lead runs it): exit 7 when someone else runs it.
pub fn cli_guarded<T>(
    l: &mut Ledger,
    actor: &str,
    s: &Spec,
    what: &str,
    f: impl FnOnce(&mut Ledger) -> Res<T>,
) -> Res<T> {
    match guarded(l, actor, s, true, f)? {
        Guarded::Ran(v) => Ok(v),
        Guarded::Busy | Guarded::Ended => Err(busy_fail(what, s)),
    }
}

/// The refusal when someone else runs the same step (exit 7).
pub fn busy_fail(what: &str, s: &Spec) -> Fail {
    Fail::new(
        Code::Already,
        format!("{what} is already running elsewhere (step {})", s.key()),
        format!("wait for it to end, then see the next step with {BIN} next"),
    )
}
