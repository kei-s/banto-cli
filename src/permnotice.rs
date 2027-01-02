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

/// What a notice is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum About {
    /// a prompt of a subagent
    Subagent,
    /// a prompt of the main conversation whose hook waits, or just stopped waiting
    Main,
    /// what the terminal asks, with no hook that waits for it
    Terminal,
}

/// Posts the notice from `role`. The meta mark is set except for a subagent: the Notification hook is about the prompts of
/// the main conversation. [`About::Terminal`] covers every prompt of the role whose hook went ([`perm::untold_lost`]): the
/// user is sent to the terminal, so many refused prompts give one message. Returns the message ID.
pub fn post(conn: &Connection, job: &str, role: &str, body: &str, about: About) -> Res<i64> {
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
            head: None,
        },
        now,
    )?
    .id();
    message::put_mark(conn, job, role, id, message::Mark::Wake)?;
    if about == About::Terminal {
        for p in perm::untold_lost(conn)? {
            if p.job == job && p.role == role {
                perm::mark_covered(conn, p.id, now)?;
            }
        }
    }
    if about != About::Subagent {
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
            "ask the user to answer in terminal {term} (card {label} takes no answer any more)"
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
    let about = match why {
        ToldWhy::Killed | ToldWhy::Notified => About::Terminal,
        ToldWhy::Unseen | ToldWhy::Unanswered | ToldWhy::Countdown | ToldWhy::Ended => {
            match p.agent_id {
                Some(_) => About::Subagent,
                None => About::Main,
            }
        }
    };
    post(conn, &p.job, &p.role, &body(&p, why), about).map(Some)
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

/// How many notices one [`sweep`] may send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Most {
    /// one for each terminal
    PerTerminal,
    /// one in all; the other terminals get theirs in later looks
    One,
}

/// The 60-second look of the terminal banto's watcher and of the Agent SDK banto's tick: runs the cleaner, then tells of the
/// prompts whose hook went before it told ([`perm::untold_lost`]) while hc says that their terminal waits for a
/// permission. A terminal gets one notice, of its newest such prompt; it covers the others ([`post`]), most of which the
/// user refused in the terminal. Returns whether it told.
pub fn sweep(l: &mut Ledger, env: &Env, hc_path: Option<&Path>, most: Most) -> Res<bool> {
    perm::clean(l)?;
    let Some(hc_path) = hc_path else {
        return Ok(false);
    };
    // oldest first, so the last one of a terminal stays
    let newest: BTreeMap<String, i64> = l
        .read(|tx| perm::untold_lost(tx))?
        .into_iter()
        .map(|p| (p.term, p.id))
        .collect();
    let mut told = false;
    for (term, id) in newest {
        let agent = l.read(|tx| context::term_pid(tx, &term))?;
        if !hc::waits_for_permission(hc_path, &term, agent) {
            continue;
        }
        if let Some(m) = l.write_quiet(|tx| tell(tx, id, ToldWhy::Killed))? {
            told = true;
            deliver::deliver_posted(l, env, m)?;
            if most == Most::One {
                break;
            }
        }
    }
    Ok(told)
}
