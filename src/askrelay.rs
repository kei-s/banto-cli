//! The banto's Stop check for answered asks that were not relayed.
//!
//! An ask (table asks, `bnt ask --ref`) that the user answered on the UI is "unrelayed" while its ref message
//! is still open: no `bnt post answer` refers to the message, the message is not done or superseded, and the
//! message's job is not done. The ask must be the last ask on that message (a newer ask means the banto
//! already read the answer and asked again). The rule is [`ask::Relayed`], shared with `bnt inbox` and the
//! wake notice. The check does not look at `seen_at` (an `inbox` whose output was cut sets it without the banto
//! reading the lines).
//!
//! - A normal Stop blocks while any unrelayed ask is left, and names each one
//! - A `stop_hook_active` continuation blocks only for an ask newer than the largest one given in the
//!   previous block (meta [`names::ASK_RELAY_STOP_META`])
//! - A ledger that cannot be opened or a busy lock lets the Stop through
//!
//! The idle banto is woken again for the same asks ([`rewake`], the reason `wake::WakeReason::Rewake`): an SDK
//! banto by `bnt sdk tick`, a terminal banto by the watcher's timed re-read (`wake::due`). First
//! [`REWAKE_FIRST_MS`] after the answer, then every [`REWAKE_EVERY_MS`], at most [`REWAKE_MAX`] times per ask. The
//! count and the last time are in meta ([`names::ASK_REWAKE_META`]).

use std::time::Instant;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::ask;
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::handoff;
use crate::ledger::{self, Ledger};
use crate::names::{self, BIN};

/// The first rewake: this long after `asks.answered_at` (a normal relay happens in the same banto turn, and one
/// tick is 60 s)
pub const REWAKE_FIRST_MS: i64 = 3 * 60_000;
/// The next rewakes: this long after the previous one
pub const REWAKE_EVERY_MS: i64 = 10 * 60_000;
/// At most this many rewakes per ask, then it stops (the Stop check still names the ask at every turn end)
pub const REWAKE_MAX: i64 = 3;

/// An answered ask whose ref message is still unanswered
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unrelayed {
    pub ask: i64,
    pub message: i64,
    pub job: String,
    /// The ref message's kind (a final needs `<--wait-ok|--no-wait>` in the line)
    pub kind: crate::message::MessageKind,
    /// When the user answered (`asks.answered_at`; the first rewake counts from it)
    pub answered_at: Option<i64>,
}

/// Answered asks of the banto that are not relayed ([`ask::Relayed`]) and whose ref message and its job are in the
/// ledger (oldest first)
pub fn unrelayed(conn: &Connection) -> Res<Vec<Unrelayed>> {
    let mut out = Vec::new();
    for (a, relayed) in ask::answered(conn)? {
        let Some(m) = a.ref_.filter(|_| relayed.is_none()) else {
            continue;
        };
        let ref_msg: Option<(String, crate::message::MessageKind)> = conn
            .query_row(
                "SELECT m.job, m.kind FROM messages m JOIN jobs r ON r.name = m.job WHERE m.id=?1",
                params![m],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((job, kind)) = ref_msg {
            out.push(Unrelayed {
                ask: a.id,
                message: m,
                job,
                kind,
                answered_at: a.answered_at,
            });
        }
    }
    Ok(out)
}

fn rewake_key(ask: i64) -> String {
    format!("{}{ask}", names::ASK_REWAKE_META)
}

/// The rewakes of `ask` so far and the time of the last one (meta `<count>:<ms>`; (0, 0) when none or unreadable)
fn rewake_mark(conn: &Connection, ask: i64) -> (i64, i64) {
    ledger::meta_get(conn, &rewake_key(ask))
        .ok()
        .flatten()
        .as_deref()
        .and_then(|v| v.split_once(':'))
        .and_then(|(c, t)| Some((c.parse::<i64>().ok()?, t.parse::<i64>().ok()?)))
        .unwrap_or((0, 0))
}

/// Of `list` (the unrelayed asks), the ones due for a rewake at `now` (ms): never rewoken and answered at least
/// [`REWAKE_FIRST_MS`] ago, or rewoken fewer than [`REWAKE_MAX`] times and the last one at least [`REWAKE_EVERY_MS`] ago
fn rewake_due(conn: &Connection, list: &[Unrelayed], now: i64) -> Vec<i64> {
    list.iter()
        .filter(|u| {
            let (count, last) = rewake_mark(conn, u.ask);
            if count == 0 {
                u.answered_at.is_some_and(|a| now - a >= REWAKE_FIRST_MS)
            } else {
                count < REWAKE_MAX && now - last >= REWAKE_EVERY_MS
            }
        })
        .map(|u| u.ask)
        .collect()
}

/// A rewake that is due: the asks due for it (counted) and the text to give the banto
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewake {
    pub asks: Vec<i64>,
    pub text: String,
}

/// The rewake due at `now`, or None. Some ask must be due ([`rewake_due`]); the text ([`reason`]) names every unrelayed
/// ask, also the ones not due, so one rewake shows the banto all it has to relay. The judgment of both paths
/// (`wake::due`); both count only the due asks with [`mark_rewoken`] (`wake::mark`), and only after the wake was given.
/// The meta is per ask, so the count and the interval hold across a change of the banto's kind
pub fn rewake(conn: &Connection, now: i64) -> Res<Option<Rewake>> {
    let all = unrelayed(conn)?;
    let due = rewake_due(conn, &all, now);
    if due.is_empty() {
        return Ok(None);
    }
    Ok(Some(Rewake {
        asks: due,
        text: reason(&all),
    }))
}

/// Count one rewake of each ask at `now` (only after the text was passed)
pub fn mark_rewoken(conn: &Connection, asks: &[i64], now: i64) -> Res<()> {
    for &a in asks {
        let (count, _) = rewake_mark(conn, a);
        ledger::meta_put(conn, &rewake_key(a), &format!("{}:{now}", count + 1))?;
    }
    Ok(())
}

/// The block reason (one line per ask)
pub fn reason(list: &[Unrelayed]) -> String {
    let mut out = vec![format!(
        "The user answered these asks, but the answers were not relayed to the lead. Read them with {BIN} show <ask> and relay each one:"
    )];
    for u in list {
        out.push(format!(
            "- {} (job {}, message {}) was answered by the user but not relayed. Run {BIN} post answer {} ...{}",
            ask::fmt_id(u.ask),
            u.job,
            u.message,
            u.message,
            crate::message::wait_choice_hint(u.kind)
        ));
    }
    out.join("\n")
}

/// The banto's Stop check. Returns the block reason if it blocks
pub fn stop(env: &Env, input: &Value, deadline: Instant) -> Res<Option<String>> {
    let Some(sid) = input
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(None);
    };
    l.space_guard = false;
    l.wait_until(deadline).map_err(Fail::from)?;
    let Ok(Some((list, last))) = l.read(|tx| {
        if !handoff::is_banto_session(tx, sid)? {
            return Ok(None);
        }
        let last: i64 = ledger::meta_get(tx, names::ASK_RELAY_STOP_META)
            .ok()
            .flatten()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        Ok(Some((unrelayed(tx)?, last)))
    }) else {
        return Ok(None);
    };
    let Some(max) = list.iter().map(|u| u.ask).max() else {
        return Ok(None);
    };
    let active = input
        .get("stop_hook_active")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if active && max <= last {
        return Ok(None);
    }
    // The mark is best-effort: if it cannot be written, a continuation turn gives the same asks once more
    let _ = l.write_quiet(|tx| ledger::meta_put(tx, names::ASK_RELAY_STOP_META, &max.to_string()));
    Ok(Some(reason(&list)))
}
