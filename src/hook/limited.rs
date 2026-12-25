//! The mark of a role's agent whose turn failed.
//!
//! Claude Code runs StopFailure instead of Stop when a turn ends on an API error (a usage limit, an overload, a lost
//! login, ...); its input has `error` (the error type). `bnt hook stop-failure` ([`record`]) writes the mark meta
//! `<AGENT_LIMITED_META>:<role addr>[:<job>]` for the banto (by session ID) or the bound lead, worker or reviewer. The
//! next normal turn of the same role, its Stop or its UserPromptSubmit ([`clear`]), removes it. `alarm::collect` shows
//! `agent-limited` while it is there. Only the mark of a usage limit holds the messages to that role
//! ([`crate::alarm::is_limited`]); after another error a message reaches it and is the retry.
//!
//! The write of the mark also keeps what the input held ([`inputlog`]). A `quota_auto_resume_*` Notification of the same
//! roles keeps only that row ([`keep_notification`]); it leaves the mark as it is.

use std::time::Instant;

use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::alarm;
use crate::context::{self, Binding, Role};
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::ledger::{self, Ledger};
use crate::names;
use crate::timefmt;

use super::inputlog;

/// The error type when the input has none.
const UNKNOWN_ERROR: &str = "unknown";

/// The fields of the StopFailure input that bnt reads.
#[derive(Deserialize)]
struct StopFailure {
    session_id: Option<String>,
    error: Option<String>,
}

/// The role a mark belongs to.
struct Who {
    role: Role,
    /// None for the banto.
    job: Option<String>,
}

impl Who {
    fn key(&self) -> String {
        alarm::limited_key(&self.role, self.job.as_deref())
    }

    /// Keeps what the input of `bnt hook <hook>` held.
    fn keep(&self, conn: &Connection, hook: &str, input: &Value) -> Res<()> {
        inputlog::put(conn, self.job.as_deref(), &self.role.addr(), hook, input)
    }
}

/// StopFailure: marks the role of this agent as stopped on `error` and keeps the input, in one write (nothing for an
/// agent with no role). When the error does not hold the agent ([`alarm::holds`]), its turn ended like at a Stop that
/// does not block ([`super::turn_ended`]), so that delivery and a lead's wait see it stopped also when hc has no status
/// of its own for it.
pub fn record(env: &Env, input: &Value, deadline: Instant) -> Res<()> {
    let raw = input;
    let input = StopFailure::deserialize(raw).unwrap_or(StopFailure {
        session_id: None,
        error: None,
    });
    let Some((mut l, who)) = open(env, input.session_id.as_deref(), deadline)? else {
        return Ok(());
    };
    let error = input
        .error
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| UNKNOWN_ERROR.to_string());
    let value = json!({
        "at": timefmt::now_ms(),
        "role": who.role.addr(),
        "job": who.job,
        "error": error,
    })
    .to_string();
    l.write_quiet(|tx| {
        ledger::meta_put(tx, &who.key(), &value)?;
        who.keep(tx, names::HOOK_STOP_FAILURE, raw)
    })?;
    if let Some(bind) = env.banto("BIND").filter(|_| !alarm::holds(&error)) {
        super::turn_ended(env, &mut l, &who.role, bind);
    }
    Ok(())
}

/// A `quota_auto_resume_*` Notification: keeps the input and does nothing else (nothing for an agent with no role).
pub fn keep_notification(env: &Env, input: &Value, deadline: Instant) -> Res<()> {
    let Some((mut l, who)) = open(env, super::input_str(input, "session_id"), deadline)? else {
        return Ok(());
    };
    l.write_quiet(|tx| who.keep(tx, names::HOOK_NOTIFICATION, input))
}

/// A normal turn (Stop, UserPromptSubmit): removes the mark of this agent's role if there is one (read first; most
/// turns do not write).
pub fn clear(env: &Env, session_id: Option<&str>, deadline: Instant) -> Res<()> {
    let Some((mut l, who)) = open(env, session_id, deadline)? else {
        return Ok(());
    };
    let key = who.key();
    if l.read(|tx| ledger::meta_get(tx, &key))?.is_some() {
        l.write_quiet(|tx| ledger::meta_del(tx, &key).map(|_| ()))?;
    }
    Ok(())
}

/// The ledger and the role of the hook's agent: the registered banto by its session ID, else the bound lead, worker or
/// reviewer. None without a ledger or a role.
fn open(env: &Env, session_id: Option<&str>, deadline: Instant) -> Res<Option<(Ledger, Who)>> {
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(None);
    };
    l.wait_until(deadline).map_err(Fail::from)?;
    if env.banto("ROLE").is_none() {
        let banto = match session_id {
            Some(sid) => l.read(|tx| context::is_banto(tx, Some(sid), None))?,
            None => false,
        };
        return Ok(banto.then_some((
            l,
            Who {
                role: Role::Banto,
                job: None,
            },
        )));
    }
    let env = super::with_session(env, session_id);
    let Ok(ctx) = l.read(|tx| context::resolve(tx, &env)) else {
        return Ok(None);
    };
    Ok(match (ctx.role, ctx.job, ctx.binding) {
        (Some(role), Some(job), Binding::Bound) => Some((
            l,
            Who {
                role,
                job: Some(job),
            },
        )),
        _ => None,
    })
}
