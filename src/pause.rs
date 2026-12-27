//! Pausing new starts (`bnt pause [--reason R]`, `bnt resume`).
//!
//! - The state is the ledger table `pause` (one row means paused). Only the banto and the UI (ui) may run them.
//! - While paused, only `bnt start` (with `--from-queue` too) is refused (exit 12). Running jobs, workers, messages,
//!   `queue add` and `reopen` go on.
//! - Pause and resume write events `ev=pause` (data `op` is `pause` or `resume`).

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::ctx::{Args, no_args, open_ctx};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::message;
use crate::names::{BIN, NEXT_MARK};
use crate::records;
use crate::timefmt;

pub const EV: &str = "pause";

/// The pause mark (the one row of table pause).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paused {
    /// epoch ms
    pub since: i64,
    pub reason: Option<String>,
    /// the role that paused (banto | ui)
    pub by: String,
}

impl Paused {
    /// The form for the UI (`paused` of `status --json`).
    pub fn json(&self) -> Value {
        json!({"since": self.since, "reason": self.reason, "by": self.by})
    }

    /// "Paused for new starts (<reason>, <elapsed>)".
    pub fn label(&self, now: i64) -> String {
        format!(
            "paused ({}, {})",
            self.reason.as_deref().unwrap_or("no reason"),
            elapsed(self.since, now)
        )
    }
}

/// The elapsed time ("N min", "N h M min", rounded down).
pub fn elapsed(since: i64, now: i64) -> String {
    let m = timefmt::minutes_since(since, now);
    if m < 60 {
        format!("{m}m")
    } else {
        format!("{}h{}m", m / 60, m % 60)
    }
}

pub fn get(conn: &Connection) -> Res<Option<Paused>> {
    Ok(conn
        .query_row(
            "SELECT since, reason, actor FROM pause WHERE id=1",
            [],
            |r| {
                Ok(Paused {
                    since: r.get(0)?,
                    reason: r.get(1)?,
                    by: r.get(2)?,
                })
            },
        )
        .optional()?)
}

/// Refuses start while paused (exit 12). Call it before any terminal, worktree or job is made.
pub fn refuse_start(conn: &Connection) -> Res<()> {
    match get(conn)? {
        None => Ok(()),
        Some(p) => Err(Fail::new(
            Code::Gate,
            format!("{}. Resume with {BIN} resume", p.label(timefmt::now_ms())),
            format!(
                "queue new jobs with {BIN} queue add. Resume only on the user's word or from the UI ({BIN} resume)"
            ),
        )),
    }
}

/// The line for queue next and next (banto); None when not paused.
pub fn notice(conn: &Connection, now: i64) -> Res<Option<String>> {
    Ok(get(conn)?.map(|p| format!("{}. start after {BIN} resume", p.label(now))))
}

/// Pauses. When already paused, the reason is not overwritten and it returns Ok(Some(the current pause)).
fn pause(conn: &Connection, reason: Option<&str>, by: &str) -> Res<Option<Paused>> {
    if let Some(p) = get(conn)? {
        return Ok(Some(p));
    }
    conn.execute(
        "INSERT INTO pause(id, since, reason, actor) VALUES (1, ?1, ?2, ?3)",
        params![timefmt::now_ms(), reason, by],
    )?;
    message::event(
        conn,
        None,
        by,
        EV,
        &json!({"op": "pause", "reason": reason}),
    )?;
    Ok(None)
}

/// Resumes; false when not paused.
fn resume(conn: &Connection, by: &str) -> Res<bool> {
    if conn.execute("DELETE FROM pause WHERE id=1", [])? == 0 {
        return Ok(false);
    }
    message::event(conn, None, by, EV, &json!({"op": "resume"}))?;
    Ok(true)
}

/// The `--reason` of `bnt pause` and `bnt go off` (None when absent or empty; too long is exit 8).
pub(crate) fn reason_of(a: &Args) -> Res<Option<String>> {
    let reason = a
        .val("reason")
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_string);
    if let Some(r) = &reason
        && r.len() > records::NOTE_MAX
    {
        return Err(Fail::new(
            Code::TooLarge,
            format!(
                "--reason is {} bytes, over the limit of {}",
                r.len(),
                records::NOTE_MAX
            ),
            "shorten the reason",
        ));
    }
    Ok(reason)
}

pub fn cmd_pause(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!("{BIN} pause [--reason R] (banto, UI)");
    let a = Args::parse(rest, &["reason"], &[], &usage)?;
    no_args(&a.pos, &usage)?;
    let reason = reason_of(&a)?;
    let (mut l, ctx) = open_ctx(env)?;
    let prev = l.write(|tx| {
        let role = ctx.require_role(
            &[
                crate::context::RoleKind::Banto,
                crate::context::RoleKind::Ui,
            ],
            &format!("{BIN} pause"),
        )?;
        pause(tx, reason.as_deref(), &role.addr())
    })?;
    let now = timefmt::now_ms();
    match prev {
        Some(p) => {
            println!("Already paused: {} (reason unchanged)", p.label(now));
            println!("{NEXT_MARK}nothing to do (resume with {BIN} resume)");
        }
        None => {
            println!(
                "Paused ({}). {BIN} start is refused until resume",
                reason.as_deref().unwrap_or("no reason")
            );
            println!("{NEXT_MARK}nothing to do (active jobs go on. Resume with {BIN} resume)");
        }
    }
    Ok(())
}

pub fn cmd_resume(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!("{BIN} resume (banto, UI)");
    no_args(rest, &usage)?;
    let (mut l, ctx) = open_ctx(env)?;
    let done = l.write(|tx| {
        let role = ctx.require_role(
            &[
                crate::context::RoleKind::Banto,
                crate::context::RoleKind::Ui,
            ],
            &format!("{BIN} resume"),
        )?;
        resume(tx, &role.addr())
    })?;
    if done {
        println!("Resumed");
        println!("{NEXT_MARK}{BIN} queue next if jobs are queued");
    } else {
        println!("Not paused");
        println!("{NEXT_MARK}nothing to do");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_is_minutes_or_hours() {
        assert_eq!(elapsed(0, 59_999), "0m");
        assert_eq!(elapsed(0, 5 * 60_000), "5m");
        assert_eq!(elapsed(0, 60 * 60_000), "1h0m");
        assert_eq!(elapsed(0, 125 * 60_000), "2h5m");
        assert_eq!(elapsed(10, 0), "0m");
    }
}
