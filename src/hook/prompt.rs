//! The permission prompt notice of a role's agent.
//!
//! Claude Code runs Notification with `notification_type` `permission_prompt` when its agent has waited on a permission
//! prompt for a while. `bnt hook notification` ([`record`]) tells the banto once per prompt of a bound lead, worker or
//! reviewer: one waking info from that role, kept from a second one by the meta mark
//! `<AGENT_PROMPT_META>:<role addr>:<job>`. The next tool call, Stop or UserPromptSubmit of the same role ([`clear`])
//! removes the mark. For an agent that does not report its status to hc, it also writes blocked (kind permission) into
//! the agent's pty ([`super::hcstatus::permission_prompt`]). bnt never answers the prompt: only the user does, in that terminal.

use std::time::Instant;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::context::{self, Binding, Role};
use crate::deliver;
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::ledger::{self, Ledger};
use crate::message::{self, MessageKind, NewMessage};
use crate::names::{self, BIN};
use crate::timefmt;

/// The `notification_type` of a permission prompt (Claude Code's value; also the matcher in the plugin's hooks.json).
const PERMISSION_PROMPT: &str = "permission_prompt";
/// The words of the prompt when the input has none.
const NO_MESSAGE: &str = "no message";
/// The terminal when the binding has none.
const NO_TERM: &str = "unknown";

/// The fields of the Notification input that bnt reads.
#[derive(Deserialize)]
struct Notification {
    session_id: Option<String>,
    notification_type: Option<String>,
    message: Option<String>,
}

/// The bound role a mark belongs to.
struct Who {
    role: Role,
    job: String,
    term: Option<String>,
}

impl Who {
    fn key(&self) -> String {
        format!(
            "{}:{}:{}",
            names::AGENT_PROMPT_META,
            self.role.addr(),
            self.job
        )
    }

    /// The fixed body of the notice.
    fn body(&self, prompt: &str) -> String {
        format!(
            "{role} of job {job} waits on a permission prompt of Claude Code in terminal {term}: {prompt}\n\
             Only the user answers it: ask the user to answer it in that terminal.\n\
             See `{BIN} show {job}`.",
            role = self.role.addr(),
            job = self.job,
            term = self.term.as_deref().unwrap_or(NO_TERM),
        )
    }
}

/// Notification: a permission prompt of a bound lead, worker or reviewer posts one waking info to the banto, unless the
/// mark says the banto was told of this prompt already. Other notifications and other sessions write nothing.
pub fn record(env: &Env, input: &Value, deadline: Instant) -> Res<()> {
    let Ok(input) = Notification::deserialize(input) else {
        return Ok(());
    };
    if input.notification_type.as_deref() != Some(PERMISSION_PROMPT) {
        return Ok(());
    }
    // An agent that does not report its status to hc: write blocked (kind permission) first (best-effort)
    super::hcstatus::permission_prompt(env, deadline);
    let Some((mut l, who)) = open(env, input.session_id.as_deref(), deadline)? else {
        return Ok(());
    };
    let key = who.key();
    if l.read(|tx| ledger::meta_get(tx, &key))?.is_some() {
        return Ok(());
    }
    let prompt = input
        .message
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| NO_MESSAGE.to_string());
    let body = who.body(&prompt);
    let sender = who.role.addr();
    let posted = l.write(|tx| {
        if ledger::meta_get(tx, &key)?.is_some() {
            return Ok(None);
        }
        let posted = message::insert_message(
            tx,
            &NewMessage {
                job: &who.job,
                kind: MessageKind::Info,
                sender: &sender,
                recipient: &Role::Banto.addr(),
                ref_: None,
                body: &body,
                decisions: None,
                approve: None,
                wait_ok: false,
                dedup: true,
            },
            timefmt::now_ms(),
        )?;
        message::put_mark(tx, &who.job, &sender, posted.id(), message::Mark::Wake)?;
        let mark = json!({
            "at": timefmt::now_ms(),
            "role": sender,
            "job": who.job,
            "message": posted.id(),
        });
        ledger::meta_put(tx, &key, &mark.to_string())?;
        Ok(Some(posted.id()))
    })?;
    if let Some(id) = posted {
        deliver::deliver_posted(&mut l, env, id)?;
    }
    Ok(())
}

/// A tool call, Stop or UserPromptSubmit: the agent moved on, so the mark of this agent's role goes if there is one
/// (read first; most calls do not write).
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

/// The ledger and the bound lead, worker or reviewer of the hook's agent (the same lookup as `limited::open`, without
/// the banto). None without a ledger, a role or a binding.
fn open(env: &Env, session_id: Option<&str>, deadline: Instant) -> Res<Option<(Ledger, Who)>> {
    if env.banto("ROLE").is_none() {
        return Ok(None);
    }
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(None);
    };
    l.wait_until(deadline).map_err(Fail::from)?;
    let env = super::with_session(env, session_id);
    let Ok(ctx) = l.read(|tx| context::resolve(tx, &env)) else {
        return Ok(None);
    };
    Ok(match (ctx.role, ctx.job, ctx.binding) {
        (
            Some(role @ (Role::Lead | Role::Worker(_) | Role::Reviewer(_))),
            Some(job),
            Binding::Bound,
        ) => Some((
            l,
            Who {
                role,
                job,
                term: ctx.term,
            },
        )),
        (Some(Role::Banto | Role::Ui) | None, _, _)
        | (Some(_), None, _)
        | (Some(_), Some(_), Binding::Unbound(_)) => None,
    })
}
