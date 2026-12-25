//! The permission prompts that the user may answer on the screen (the `ui` role; config `[permission] ui`).
//!
//! Claude Code runs `bnt hook permission` ([`wait`]) on PermissionRequest and shows its own prompt in the terminal at the
//! same time. The hook makes a row ([`crate::perm`]) and waits; what it prints is the user's answer.
//!
//! - Nothing printed leaves the prompt to the terminal. That is what happens with the key off (the default), for a caller
//!   that is not a role of an open job in a terminal, and on every failure: a failure is never a deny or an allow
//! - The checks of PreToolUse ([`crate::pretool::deny_reason`]) run before the row is made and again before an allow is
//!   given. Their deny wins over the user's allow. Running them more than once for a call is harmless: they write only the
//!   mark of a CLI used in place of an MCP server, whose readers look at whether it is there
//! - The prompt of the main conversation also ends when the terminal was seen blocked and then is not (hc), and when its
//!   turn ends ([`turn_ended`]). The prompt of a subagent (`agent_id`) does not: it may show neither in the terminal nor in
//!   hc, and the turn of the main conversation ends while the subagent still waits
//! - While it waits it tells the banto once when nobody looks or answers, and when it stops waiting while the terminal
//!   still does ([`permnotice`])
//! - `bnt hook tool-done` ([`tool_done`]) settles the prompt of a tool that ran. A PreToolUse closes nothing: calls in
//!   parallel would close each other's prompts

use std::io::{IsTerminal as _, Write as _};
use std::path::PathBuf;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent::{self, AgentKind};
use crate::config::Config;
use crate::context::{self, Binding, Role};
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::hc::{self, EventLine, Heard, Peer};
use crate::ledger::Ledger;
use crate::perm::{self, ClosedWhy, Decision, Perm, PermState, ToldWhy};
use crate::{limits, names, permnotice, pretool, sys, timefmt};

use super::{WATCH_MAX_MS, env_ms, hcstatus};

/// How long the hook listens to hc between two looks at the row.
const TICK: Duration = Duration::from_millis(250);
/// How long the last look at the terminal may take before an answer is given (the answer is given within 1 second).
const STATUS_WAIT: Duration = Duration::from_millis(600);
/// When the terminal shows the prompt (the hook starts a little before it).
const SCREEN_AFTER: Duration = Duration::from_millis(1500);
/// How often a countdown on the screen is read again (a key in the terminal stops it).
const SCREEN_AGAIN_MS: u64 = 15_000;
/// What the agent is told when the user denied without a reason.
const DENIED: &str = "The user denied this permission request.";

/// The fields that bnt reads of the input of PermissionRequest, PostToolUse and PostToolUseFailure.
#[derive(Deserialize)]
struct Call {
    session_id: String,
    agent_id: Option<String>,
    tool_name: String,
    tool_input: Value,
    #[serde(default)]
    cwd: String,
}

/// Whether the permission prompts of this agent may be answered on the screen.
fn enabled(env: &Env) -> bool {
    let reads_answer = match agent::running(env) {
        AgentKind::Claude => true,
        AgentKind::Codex => false,
    };
    reads_answer
        && env.banto("ROLE").is_some()
        && env.banto(names::SURFACE) != Some(limits::SURFACE_SDK)
        && Config::load(env).permission_ui(env)
}

/// The role, job and terminal of the caller when it is a bound lead, worker or reviewer of a job that takes answers.
fn caller(l: &mut Ledger, env: &Env, session_id: &str) -> Res<Option<(Role, String, String)>> {
    let env = super::with_session(env, Some(session_id));
    l.read(|tx| {
        let Ok(ctx) = context::resolve(tx, &env) else {
            return Ok(None);
        };
        Ok(match (ctx.role, ctx.job, ctx.term, ctx.binding) {
            (
                Some(role @ (Role::Lead | Role::Worker(_) | Role::Reviewer(_))),
                Some(job),
                Some(term),
                Binding::Bound,
            ) if perm::job_refusal(tx, &job)?.is_none() => Some((role, job, term)),
            _ => None,
        })
    })
}

/// What the hook tells the agent.
enum Reply {
    Allow,
    Deny(String),
}

/// Prints the reply (the flush says whether the agent still reads it).
fn say(reply: &Reply) -> std::io::Result<()> {
    let decision = match reply {
        Reply::Allow => json!({"behavior": "allow"}),
        Reply::Deny(message) => json!({"behavior": "deny", "message": message}),
    };
    let v = json!({
        "hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}
    });
    let mut out = std::io::stdout().lock();
    writeln!(out, "{v}")?;
    out.flush()
}

/// PermissionRequest: opens a row for the prompt, waits for the user's answer and prints it.
pub fn wait(env: &Env, input: &Value) -> Res<()> {
    if !enabled(env) {
        return Ok(());
    }
    let Ok(call) = Call::deserialize(input) else {
        return Ok(());
    };
    let kind = agent::running(env);
    if agent::profile(kind)
        .question_tools
        .contains(&call.tool_name.as_str())
    {
        return Ok(());
    }
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(());
    };
    let Some((role, job, term)) = caller(&mut l, env, &call.session_id)? else {
        return Ok(());
    };
    if let Some(reason) = pretool::deny_reason(env, input)? {
        return Ok(say(&Reply::Deny(reason))?);
    }
    let agent_pid = hcstatus::own_pid(env)
        .ok_or_else(|| Fail::internal("cannot tell which agent asks for the permission"))?;
    let agent_started = sys::proc_started(i64::from(agent_pid))
        .ok_or_else(|| Fail::internal(format!("the agent (pid {agent_pid}) does not run")))?;
    // from here the agent's stop of this hook closes the row
    sys::catch_stop_signals();
    // the rows that a killed hook left (best-effort)
    let _ = perm::clean(&mut l);
    let max = i64::try_from(env_ms(env, names::PERM_MAX_MS, WATCH_MAX_MS)).unwrap_or(i64::MAX);
    let root = l.root.clone();
    let id = l.write_quiet(|tx| {
        let now = timefmt::now_ms();
        let new = perm::New {
            expires_at: now.saturating_add(max),
            job: &job,
            role: &role,
            term: &term,
            cwd: &call.cwd,
            session_id: &call.session_id,
            agent_id: call.agent_id.as_deref(),
            agent_pid: Some(agent_pid),
            hook_pid: std::process::id(),
            tool: &call.tool_name,
            input: &call.tool_input,
        };
        perm::open(tx, &root, &new, now)
    })?;
    // the prompt of a subagent may not show in its terminal, so neither hc's status nor the screen is about it
    let hc_path = match call.agent_id {
        Some(_) => None,
        None => hc::hc_path(env).ok(),
    };
    let mut w = Wait {
        env,
        input,
        l,
        id,
        agent: (i64::from(agent_pid), agent_started),
        watched: Watched {
            stream: hc::EventStream::new(hc_path.clone(), None),
            hc_path: hc_path.clone(),
            term: term.clone(),
            blocked: false,
            left: false,
        },
        screen: hc_path.map(|hc_path| Screen {
            kind,
            hc_path,
            term,
            due: Some(Instant::now() + SCREEN_AFTER),
            again: Duration::from_millis(env_ms(env, names::PERM_SCREEN_MS, SCREEN_AGAIN_MS)),
            reading: None,
            countdown: false,
        }),
    };
    let r = w.run();
    if r.is_err() {
        let _ = w.stop(ClosedWhy::HookGone);
    }
    // the row is settled now; what is left here the cleaner removes
    let _ = perm::remove_files(&root, id);
    r
}

/// One waiting prompt.
struct Wait<'a> {
    env: &'a Env,
    input: &'a Value,
    l: Ledger,
    id: i64,
    /// the pid of the agent and when it started ([`sys::proc_started`])
    agent: (i64, i64),
    watched: Watched,
    /// None for the prompt of a subagent, and without hc
    screen: Option<Screen>,
}

impl Wait<'_> {
    /// Returns when the answer was given or the row closed. No transaction is open between two looks.
    fn run(&mut self) -> Res<()> {
        loop {
            if sys::stop_requested() {
                self.stop(ClosedWhy::HookGone)?;
                return Ok(());
            }
            let now = timefmt::now_ms();
            let id = self.id;
            let Some((p, stale)) = self.l.read(|tx| {
                let Some(p) = perm::get(tx, id)? else {
                    return Ok(None);
                };
                let stale = perm::stale(tx, &p, now)?;
                Ok(Some((p, stale)))
            })?
            else {
                return Ok(());
            };
            if p.state != PermState::Closed && sys::proc_started(self.agent.0) != Some(self.agent.1)
            {
                self.stop(ClosedWhy::AgentGone)?;
                return Ok(());
            }
            match p.state {
                PermState::Closed => {
                    // another command may close it at the time limit first
                    return self.tell(ToldWhy::Ended);
                }
                PermState::Allowed => return self.give(&p, Decision::Allow),
                PermState::Denied => return self.give(&p, Decision::Deny),
                PermState::Open => {}
            }
            if let Some(why) = stale.or_else(|| self.over(&p, now))
                && self.stop(why)?
            {
                return Ok(());
            }
            if let Some(why) = permnotice::due(&self.l.root, &p, now) {
                // best-effort: the next look tries again
                let _ = self.tell(why);
            }
            if let Some(s) = &mut self.screen {
                s.look(&mut self.l, id)?;
            }
            self.watched.listen(TICK);
        }
    }

    /// Why an open row that the ledger says still waits does not.
    fn over(&self, p: &Perm, now: i64) -> Option<ClosedWhy> {
        if !Config::load(self.env).permission_ui(self.env) {
            return Some(ClosedWhy::SwitchedOff);
        }
        self.watched.left.then(|| left_why(p, now))
    }

    /// Closes the row (false when it was answered or closed in the meantime; [`perm::stop_waiting`]). The banto is told when
    /// the terminal still waits ([`ToldWhy::Ended`] holds only then).
    fn stop(&mut self, why: ClosedWhy) -> Res<bool> {
        let id = self.id;
        let (stopped, told) = self.l.write_quiet(|tx| {
            if !perm::stop_waiting(tx, id, why, timefmt::now_ms())? {
                return Ok((false, None));
            }
            Ok((true, permnotice::tell(tx, id, ToldWhy::Ended)?))
        })?;
        self.pass_on(told);
        Ok(stopped)
    }

    /// Tells the banto of the prompt, unless it was told or `why` does not hold any more.
    fn tell(&mut self, why: ToldWhy) -> Res<()> {
        let id = self.id;
        let told = self.l.write_quiet(|tx| permnotice::tell(tx, id, why))?;
        self.pass_on(told);
        Ok(())
    }

    /// Best-effort: the message is in the ledger, and the banto gets it at its next idle too.
    fn pass_on(&mut self, told: Option<i64>) {
        if let Some(id) = told {
            let _ = permnotice::deliver(&mut self.l, self.env, id);
        }
    }

    /// Gives the user's answer to the agent, unless the prompt is gone or a check of bnt stops the call.
    fn give(&mut self, p: &Perm, answer: Decision) -> Res<()> {
        let id = self.id;
        if self.watched.has_left() {
            let now = timefmt::now_ms();
            self.l
                .write_quiet(|tx| perm::close(tx, id, left_why(p, now), now))?;
            return Ok(());
        }
        let gate = match answer {
            Decision::Allow => pretool::deny_reason(self.env, self.input)?,
            Decision::Deny => None,
        };
        let gated = gate.is_some();
        let reply = match (answer, gate) {
            (_, Some(reason)) => Reply::Deny(reason),
            (Decision::Allow, None) => Reply::Allow,
            (Decision::Deny, None) => Reply::Deny(
                perm::read_reason(&self.l.root, id)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| DENIED.to_string()),
            ),
        };
        if sys::stop_requested() || say(&reply).is_err() {
            self.stop(ClosedWhy::HookGone)?;
            return Ok(());
        }
        self.l.write_quiet(|tx| {
            let now = timefmt::now_ms();
            if gated {
                perm::close(tx, id, ClosedWhy::Gate, now)
            } else {
                perm::mark_delivered(tx, id, now)
            }
        })?;
        Ok(())
    }
}

/// Why the prompt left the terminal: the agent denied by itself when the countdown is over, else the user answered there.
fn left_why(p: &Perm, now: i64) -> ClosedWhy {
    if p.deadline_at.is_some_and(|d| now >= d) {
        ClosedWhy::AutoDenied
    } else {
        ClosedWhy::Terminal
    }
}

/// What hc says about the terminal of the prompt while the row is open.
struct Watched {
    stream: hc::EventStream,
    hc_path: Option<PathBuf>,
    term: String,
    /// the terminal was seen blocked
    blocked: bool,
    /// and then not blocked
    left: bool,
}

impl Watched {
    fn saw(&mut self, peer: Peer) {
        match peer {
            Peer::Blocked => self.blocked = true,
            Peer::Idle | Peer::Working | Peer::Done => self.left |= self.blocked,
            // no status word, or the agent is not there: says nothing about the prompt
            Peer::Gone | Peer::Other | Peer::Dead => {}
        }
    }

    /// Listens to hc for `max`, or until the prompt left. Without hc it only sleeps.
    fn listen(&mut self, max: Duration) {
        let end = Instant::now() + max;
        while !self.left {
            let rest = end.saturating_duration_since(Instant::now());
            if rest.is_zero() {
                return;
            }
            match self.stream.next(rest) {
                Heard::Line(EventLine::Snapshot(ts) | EventLine::Change(ts)) => {
                    for t in ts {
                        if (t.name.as_ref() == Some(&self.term)
                            || t.address.as_ref() == Some(&self.term))
                            && let Some((peer, _)) = t.seen(None)
                        {
                            self.saw(peer);
                        }
                    }
                }
                Heard::Line(EventLine::Heartbeat | EventLine::Unreadable)
                | Heard::Lost
                | Heard::Quiet => {}
            }
        }
    }

    /// Asks hc once more whether the prompt left. False when hc cannot be read or the terminal was never seen blocked.
    fn has_left(&mut self) -> bool {
        if self.blocked
            && !self.left
            && let Some(hc) = &self.hc_path
            && let Some(peer) = hc::get_peer_within(hc, &self.term, None, STATUS_WAIT)
        {
            self.saw(peer);
        }
        self.left
    }
}

/// The reads of the terminal screen: one after the prompt shows, and more while it has a countdown. They are only hints
/// for the user. Each runs on a thread, so that a slow hc does not hold an answer.
struct Screen {
    kind: AgentKind,
    hc_path: PathBuf,
    term: String,
    due: Option<Instant>,
    again: Duration,
    /// when the read was asked (epoch ms), and the screen
    reading: Option<JoinHandle<(i64, Option<String>)>>,
    countdown: bool,
}

impl Screen {
    fn look(&mut self, l: &mut Ledger, id: i64) -> Res<()> {
        if let Some(read) = self.reading.take_if(|r| r.is_finished()) {
            if let Ok((asked, Some(text))) = read.join() {
                let seen = agent::permission_screen(self.kind, &text);
                if !self.countdown
                    && let Some(reason) = &seen.reason
                {
                    // fails when the row closed in the meantime
                    let _ = perm::set_screen(&l.root, id, reason);
                }
                let deadline = seen
                    .left
                    .and_then(|d| i64::try_from(d.as_millis()).ok())
                    .map(|ms| asked + ms);
                if self.countdown || deadline.is_some() {
                    l.write_quiet(|tx| perm::set_deadline(tx, id, deadline))?;
                }
                self.countdown = deadline.is_some();
            }
            self.due = self.countdown.then(|| Instant::now() + self.again);
        }
        if self.due.is_some_and(|t| Instant::now() >= t) {
            self.due = None;
            let (hc, term) = (self.hc_path.clone(), self.term.clone());
            self.reading = Some(std::thread::spawn(move || {
                (timefmt::now_ms(), hc::read_screen(&hc, &term))
            }));
        }
        Ok(())
    }
}

/// PostToolUse and PostToolUseFailure: the tool ran, so its prompt is settled ([`perm::tool_done`]). It runs after every
/// tool call, beside the agent: it reads the ledger first and most calls do not write.
pub fn tool_done(env: &Env) -> Res<()> {
    if !enabled(env) {
        return Ok(());
    }
    // without the limit of the other hooks: the output of the tool is in the input too, and only the fields of Call are
    // kept
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Ok(());
    }
    let Ok(call) = serde_json::from_reader::<_, Call>(stdin.lock()) else {
        return Ok(());
    };
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(());
    };
    let root = l.root.clone();
    let ran = perm::Ran {
        session_id: &call.session_id,
        agent_id: call.agent_id.as_deref(),
        tool: &call.tool_name,
        input: &call.tool_input,
    };
    if l.read(|tx| perm::of_call(tx, &root, &ran))?.is_some() {
        l.write_quiet(|tx| perm::tool_done(tx, &root, &ran, timefmt::now_ms()))?;
    }
    Ok(())
}

/// Stop and UserPromptSubmit: no prompt of the main conversation of this session waits any more ([`perm::of_turn`]).
pub fn turn_ended(env: &Env, session_id: Option<&str>, deadline: Instant) -> Res<()> {
    let Some(session_id) = session_id.filter(|_| env.banto("ROLE").is_some()) else {
        return Ok(());
    };
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(());
    };
    l.wait_until(deadline).map_err(Fail::from)?;
    if l.read(|tx| perm::of_turn(tx, session_id))?.is_empty() {
        return Ok(());
    }
    l.write_quiet(|tx| {
        for p in perm::of_turn(tx, session_id)? {
            perm::close(tx, p.id, ClosedWhy::TurnEnded, timefmt::now_ms())?;
        }
        Ok(())
    })
}
