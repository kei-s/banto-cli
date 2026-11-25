//! `bnt events --since <seq> --json`: the events table in seq order as JSON Lines, only rows after `--since`.
//!
//! Each query closes its read transaction ([`Ledger::read`]); one left open would stop the WAL checkpoint.

use std::io::Write as _;

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::ctx::{Args, no_args, open};
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::names::BIN;

/// Whether job `job` has a row of events `ev`.
pub fn has(conn: &Connection, job: &str, ev: &str) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev=?2)",
        params![job, ev],
        |r| r.get(0),
    )?)
}

/// Whether job `job` has a note `op` (events ev=note) for task `task`.
pub fn has_task_note(conn: &Connection, job: &str, op: &str, task: &str) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev='note'
           AND json_extract(data, '$.op')=?2 AND json_extract(data, '$.task')=?3)",
        params![job, op, task],
        |r| r.get(0),
    )?)
}

/// Rows per query (it queries again until all rows are read).
pub const BATCH: i64 = 500;

/// One row of `SELECT seq, at, job, actor, ev, data` as JSON (the events of `show <job> --json` have the same form).
pub fn row_json(r: &rusqlite::Row) -> rusqlite::Result<(i64, Value)> {
    let seq: i64 = r.get(0)?;
    let data: String = r.get(5)?;
    // data is a JSON string; when it cannot be read it is passed as a string, so no row is dropped.
    let data = serde_json::from_str::<Value>(&data).unwrap_or(Value::String(data));
    Ok((
        seq,
        json!({
            "seq": seq,
            "at": r.get::<_, i64>(1)?,
            "job": r.get::<_, Option<String>>(2)?,
            "actor": r.get::<_, String>(3)?,
            "ev": r.get::<_, String>(4)?,
            "data": data,
        }),
    ))
}

pub fn fetch(conn: &Connection, since: i64, limit: i64) -> Res<Vec<(i64, Value)>> {
    let mut st = conn.prepare(
        "SELECT seq, at, job, actor, ev, data FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
    )?;
    let rows = st
        .query_map(params![since, limit], row_json)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn cmd_events(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!("{BIN} events [--since <seq>] --json");
    let a = Args::parse(rest, &["since"], &["json"], &usage)?;
    no_args(&a.pos, &usage)?;
    if !a.has("json") {
        return Err(Fail::usage(
            "events needs --json (it prints JSON Lines)",
            usage,
        ));
    }
    let since = match a.val("since") {
        None => 0,
        Some(v) => v.parse::<i64>().ok().filter(|n| *n >= 0).ok_or_else(|| {
            Fail::usage(
                format!("--since takes a seq of 0 or more: {v}"),
                usage.clone(),
            )
        })?,
    };
    let mut l = open(env)?;
    let mut cur = since;
    let stdout = std::io::stdout();
    loop {
        let rows = l.read(|tx| fetch(tx, cur, BATCH))?;
        let n = crate::num::count_i64(rows.len());
        {
            let mut out = stdout.lock();
            for (seq, v) in rows {
                // the reader closed (a broken pipe): end quietly
                if writeln!(out, "{v}").is_err() {
                    return Ok(());
                }
                cur = seq;
            }
            if out.flush().is_err() {
                return Ok(());
            }
        }
        if n < BATCH {
            return Ok(());
        }
    }
}
