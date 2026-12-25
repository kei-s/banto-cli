//! The notice to the banto that an agent waits on a permission prompt: one waking info from the role that waits.
//!
//! - A prompt that the user can answer on the screen (a row of [`crate::perm`]) is told once, by whoever sees first that
//!   nobody answers it: its hook ([`due`], [`tell`]; src/hook/permission.rs), or [`sweep`] when the hook was killed before
//!   it told. The mark is `told_at` of the row, set in the write that posts
//! - A prompt without a waiting hook is told by the Notification hook (src/hook/prompt.rs). Its mark is the meta
//!   `<AGENT_PROMPT_META>:<role addr>:<job>`, which goes when the agent moves on
//! - [`post`] is the one place that posts, and it sets the meta mark; a notice of a row sets it too, so the Notification
//!   hook does not tell of the same prompt again

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::Connection;
use serde_json::json;

use crate::context::{self, Role};
use crate::env::Env;
use crate::error::Res;
use crate::ledger::{self, Ledger};
use crate::message::{self, MessageKind, NewMessage};
use crate::names::{self, BIN};
use crate::perm::{self, Perm, ToldWhy};
use crate::{alarm, deliver, hc, limits, timefmt};

/// The key of the meta mark of a role's prompt.
pub fn mark_key(role: &str, job: &str) -> String {
    format!("{}:{role}:{job}", names::AGENT_PROMPT_META)
}

/// Posts the notice from `role`, with the meta mark when the prompt is one of the main conversation (`main`): the
/// Notification hook is about those. Returns the message ID.
pub fn post(conn: &Connection, job: &str, role: &str, body: &str, main: bool) -> Res<i64> {
    let now = timefmt::now_ms();
    let id = message::insert_message(
        conn,
        &NewMessage {
            job,
            kind: MessageKind::Info,
            sender: role,
            recipient: &Role::Banto.addr(),
            ref_: None,
            body,
            decisions: None,
            approve: None,
            wait_ok: false,
            dedup: true,
        },
        now,
    )?
    .id();
    message::put_mark(conn, job, role, id, message::Mark::Wake)?;
    if main {
        let mark = json!({"at": now, "role": role, "job": job, "message": id});
        ledger::meta_put(conn, &mark_key(role, job), &mark.to_string())?;
    }
    Ok(id)
}

/// The fixed body of the notice of a row. It holds nothing that an agent or a person wrote.
fn body(p: &Perm, why: ToldWhy) -> String {
    let (role, job, term, label) = (&p.role, &p.job, &p.term, p.label());
    let how = match why {
        ToldWhy::Unseen | ToldWhy::Unanswered | ToldWhy::Countdown => {
            format!(
                "ask the user to answer card {label} on the screen, or the prompt in terminal {term}"
            )
        }
        ToldWhy::Ended | ToldWhy::Killed | ToldWhy::Notified => format!(
            "ask the user to answer it in terminal {term} (card {label} takes no answer any more)"
        ),
    };
    let soon = match why {
        ToldWhy::Countdown => {
            " It has a countdown: without an answer the agent denies by itself soon."
        }
        ToldWhy::Unseen
        | ToldWhy::Unanswered
        | ToldWhy::Ended
        | ToldWhy::Killed
        | ToldWhy::Notified => "",
    };
    let child = match p.agent_id {
        Some(_) => " A subagent asks, so the terminal may not show the prompt.",
        None => "",
    };
    format!(
        "{role} of job {job} waits on a permission prompt ({label}, terminal {term}).{soon}{child}\n\
         Only the user answers it: {how}.\n\
         See `{BIN} show {job}`."
    )
}

/// Tells the banto of the prompt, once ([`perm::mark_told`]). The caller passes the message to [`deliver`] after the
/// commit.
pub fn tell(conn: &Connection, id: i64, why: ToldWhy) -> Res<Option<i64>> {
    let Some(p) = perm::mark_told(conn, id, why, timefmt::now_ms())? else {
        return Ok(None);
    };
    post(conn, &p.job, &p.role, &body(&p, why), p.agent_id.is_none()).map(Some)
}

/// Why the banto should be told now of an open prompt whose hook waits. None: not yet, or it was told.
pub fn due(root: &Path, p: &Perm, now: i64) -> Option<ToldWhy> {
    if p.told_at.is_some() {
        return None;
    }
    let age = now - p.at;
    if p.deadline_at.is_some() && age >= limits::PERM_LATE_COUNTDOWN_MS {
        return Some(ToldWhy::Countdown);
    }
    if age >= limits::PERM_LATE_MS {
        return Some(ToldWhy::Unanswered);
    }
    let away = || alarm::ui_seen(root).is_none_or(|at| now - at > limits::PERM_AWAY_MS);
    (age >= limits::PERM_YOUNG_MS && away()).then_some(ToldWhy::Unseen)
}

/// Passes a posted notice on from a waiting hook. An Agent SDK host may take seconds to take it, and the hook has an
/// answer to give, so a child does that.
pub fn deliver(l: &mut Ledger, env: &Env, id: i64) -> Res<()> {
    if l.read(|tx| crate::ask::banto_is_sdk(tx))? {
        deliver::spawn_redeliver(env, &[id], 0)
    } else {
        deliver::deliver_posted(l, env, id).map(|_| ())
    }
}

/// The 60-second look of the terminal banto's watcher and of the Agent SDK banto's tick: runs the cleaner, then tells of
/// each prompt whose hook went before it told ([`perm::untold_lost`]) while hc says that its terminal waits for a
/// permission. Returns whether it told.
pub fn sweep(l: &mut Ledger, env: &Env, hc_path: Option<&Path>) -> Res<bool> {
    perm::clean(l)?;
    let Some(hc_path) = hc_path else {
        return Ok(false);
    };
    let mut waits: BTreeMap<String, bool> = BTreeMap::new();
    let mut told = false;
    for p in l.read(|tx| perm::untold_lost(tx))? {
        let still = match waits.get(&p.term) {
            Some(w) => *w,
            None => {
                let agent = l.read(|tx| context::term_pid(tx, &p.term))?;
                let w = hc::waits_for_permission(hc_path, &p.term, agent);
                waits.insert(p.term.clone(), w);
                w
            }
        };
        if still && let Some(id) = l.write_quiet(|tx| tell(tx, p.id, ToldWhy::Killed))? {
            told = true;
            deliver::deliver_posted(l, env, id)?;
        }
    }
    Ok(told)
}
