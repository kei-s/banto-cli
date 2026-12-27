//! `bnt wait`: waits for one of a message to me, a change on a worker's (or reviewer's) terminal, or the end of a verify.
//!
//! - It reads the ledger again and again (level-triggered). Each read closes its transaction ([`Ledger::read`])
//! - Terminal states come from hc events ([`Pushed`]: a wait that watches terminals subscribes to `hc events --json`,
//!   [`hc::EventStream`], and a line about a watched terminal wakes it at once). Without a state from the stream (no
//!   hc, no events yet, the stream dropped or its heartbeat stopped, the terminal not in a line) they come from `hc get`
//!   (1-second limit), or from terms.status when hc does not answer. What hc says is copied into terms.status. The
//!   `hc events` process stops when the wait returns
//! - The interval is `BANTO_WAIT_POLL_MS` (1000 by default). The limit is `--timeout` (100 seconds by default, inside the
//!   limit of the Bash tool; a background wait uses [`LONG_MAX_S`], or [`CACHE_KEEP_S`] for a lead, see [`limit`])
//! - Messages: returns at once when there is an unread one. verify: returns when it is not running (ended or failed). A
//!   verify that did not run for lack of a slot (busy) joins the VERIFY slot queue ([`crate::slotq`]) and returns once it
//!   has a reservation (returning without one keeps the seat). Terminals: a named task returns when its state changes,
//!   it waits for a permission, or it went down; without a name, when one waits for a permission (now) or went down after
//!   the wait began. A prompt that the user can answer on the screen ([`crate::perm::live_in`]) does not count. An awaiting worker or reviewer ([`unreported_workers`]) returns without a name even when it was
//!   already down at the start (to restart it), once per stop, also with two waits at once: the return is written in
//!   the ledger ([`names::OP_STOP_TOLD`], the terminal and the stop time) and a later wait does not return for the same
//!   stop again ([`stop_unseen`]), not even as a change of its terminal ([`Came::Term`]); nor while the gate holds the relaunch of that worker (a worker step it refused,
//!   [`loadgate::pending_refusals`]; the wait waits for the gate instead). bnt next still shows it. When its terminal
//!   stays stopped ([`worker_stopped_since`]) for `BANTO_WORKER_IDLE_MS` ([`WORKER_IDLE_MS`] by default), it returns
//!   without a name (once per stop, as above) and with `--worker` ([`Came::Stopped`]; the time is counted within the
//!   call). An awaiting worker or reviewer with the usage-limit mark ([`crate::alarm::is_limited`], read in the same
//!   transaction as the awaiting ones, [`limited_marks`]) is never told as stopped: the mark wins over the terminal state
//!   (as in bnt next), and the wait returns once per mark ([`Came::Limited`], the note [`names::OP_LIMIT_TOLD`] with the
//!   terminal and the mark), then waits on; it goes on by itself when the limit ends
//! - A wait for messages (`--message` or no name, within a job) holds `locks/wait-<job>-<recipient>` while it waits.
//!   Delivery ([`deliver::deliver_to`]) does not hc send while the lock is held ([`waiting_for_message`]): when the lead
//!   runs wait with run_in_background and is idle, the hc send and the wait's completion would wake it twice. When the
//!   wait finds an unread message, it records it as delivered (deliveries result='sent') while still holding the lock,
//!   then returns; a later redelivery (the sender's Stop hook, the watcher) sees the record and does not send. A
//!   delivery that may push (to a terminal or an Agent SDK host) shares the lock (a shared flock, [`SendHold`]) from its
//!   look until it ends; a wait that finds it shared returns at once ([`Came::Sending`]). A look that only asks whether a
//!   wait waits (the Stop hook, the lost-wait check) reads the wait's mark `locks/wait-<job>-<recipient>.mark` instead
//!   ([`waiting_for_message`]), so the wait lock is shared only by deliveries
//! - PR (`--pr`, after the lead turned on auto-merge): every `BANTO_WAIT_PR_POLL_MS` (60000 by default) it reads
//!   `gh pr view` and `gh pr checks --required` ([`crate::ext::gh::pr_watch`]) and returns when
//!   [`crate::ext::gh::PrView::change_in`] reports a change (merged, closed, behind, conflict, a failed required check,
//!   auto-merge off, mergeable on a serial wait) or there is a new review or comment
//!   ([`crate::ext::gh::PrView::new_feedback`]). The IDs of the reviews and comments it told are written in the events
//!   pr-seen, so the same ones never return twice (bodies are not shown). Running wait --pr again after it told writes
//!   pr-ack (which closes the "read" step of next). When gh fails or the JSON cannot be read, it
//!   tries again next round (until the limit)
//! - Gate (a lead's wait without a name, [`GateWatch`]): returns when the gate opens for a worker step that the gate
//!   refused (load exit 12, space exit 11) and that was not run again yet ([`loadgate::pending_refusals`]),
//!   [`Came::Gate`]. A wait that will run it again returns only when it gets the turn token (the caller then runs the
//!   same step again)

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::json;

use crate::context::Role;
use crate::deliver;
use crate::env::Env;
use crate::error::Res;
use crate::flow::{self, PrChange};
use crate::hc::{self, Peer};
use crate::ledger::Ledger;
use crate::loadgate;
use crate::names::{self, BIN};
use crate::verify;
use crate::workers::{self, INTEGRATION};

/// The default limit in seconds: inside the limit of the foreground Bash tool (120 seconds by default). A background wait
/// makes it longer with `--timeout`.
pub const TIMEOUT_S: f64 = 100.0;
/// The `--timeout` (seconds) that marks a background wait (run_in_background of Bash); the guides and outputs give it
/// ([`bg_step`]).
pub const BG_TIMEOUT_S: u32 = 1800;
/// The limit (seconds) of a background wait that gets the long limit ([`limit`]). It is not woken by a limit that ran out
/// with nothing: while nothing comes it keeps waiting, with only the long limit left.
pub const LONG_MAX_S: f64 = 86_400.0;
/// The limit (seconds, 55 minutes) of a lead's background wait or land while its job is in use ([`keeps_cache`]): it
/// returns with nothing inside the 1-hour life of the lead's prompt cache, so the turn that runs it again reads the cache
/// and keeps it ([`cache_return`]).
pub const CACHE_KEEP_S: f64 = 3300.0;
/// How long (seconds, 12 hours) after the newest message to or from the lead its background wait or land still returns
/// at [`CACHE_KEEP_S`] ([`keeps_cache`]): after that the empty returns cost more than the cache they keep. It is not
/// [`LONG_MAX_S`], which is how long one wait may last, for every role.
pub const CACHE_KEEP_MAX_S: f64 = 43_200.0;

/// Whether a lead's background wait returns at [`CACHE_KEEP_S`] to keep its prompt cache: the newest message to or from
/// the lead in its job (`newest_ms`, [`lead_keeps_cache`]) is less than [`CACHE_KEEP_MAX_S`] before `now_ms`. Without one,
/// nobody is coming back soon, and the wait gets the long limit instead of waking the lead every 55 minutes.
#[allow(clippy::cast_precision_loss)]
pub fn keeps_cache(newest_ms: Option<i64>, now_ms: i64) -> bool {
    newest_ms.is_some_and(|t| ((now_ms - t) as f64) < CACHE_KEEP_MAX_S * 1000.0)
}

/// [`keeps_cache`] of the lead of `job` now.
pub fn lead_keeps_cache(conn: &Connection, job: &str) -> Res<bool> {
    let lead = Role::Lead.addr();
    let newest: Option<i64> = conn.query_row(
        "SELECT max(created_at) FROM messages WHERE job=?1 AND (sender=?2 OR recipient=?2)",
        params![job, lead],
        |r| r.get(0),
    )?;
    Ok(keeps_cache(newest, crate::timefmt::now_ms()))
}

/// The `Not yet: ` line and the `Next:` step of a lead's background `cmd` (`land`, or `wait` with its arguments) whose
/// [`CACHE_KEEP_S`] limit ran out with nothing (`what`): the same command again in the background.
pub fn cache_return(cmd: &str, what: &str) -> [String; 2] {
    [
        format!(
            "{}{what}; returned after {CACHE_KEEP_S} seconds to keep the prompt cache (it lives 1 hour)",
            names::NOT_YET_MARK
        ),
        format!(
            "{}run {} (the same {cmd} again; it picks up where this one is)",
            names::NEXT_MARK,
            bg_form(cmd)
        ),
    ]
}

/// Whether a background wait of `role` gets the long limit. `worker`: the wait has `--worker` (a lead's wait for one
/// worker keeps its own limit). The banto does not get it: no guide or output tells the banto to wait (deliveries and
/// the watcher wake it).
pub fn gets_long(role: &Role, worker: bool) -> bool {
    match role {
        Role::Lead => !worker,
        Role::Worker(_) | Role::Reviewer(_) => true,
        Role::Banto | Role::Ui => false,
    }
}

/// Whether `given` (`--timeout`) marks the background form (at least [`BG_TIMEOUT_S`]).
pub fn is_bg(given: Option<f64>) -> bool {
    given.is_some_and(|t| t >= f64::from(BG_TIMEOUT_S))
}

/// The limit of a wait in seconds: without `--timeout` (`given`) [`TIMEOUT_S`]; the background form ([`is_bg`]) when the
/// role gets the long limit ([`gets_long`]): [`CACHE_KEEP_S`] for a lead whose job is in use (`keep`, [`keeps_cache`]),
/// else [`LONG_MAX_S`]; otherwise the given one.
pub fn limit(role: &Role, worker: bool, given: Option<f64>, keep: bool) -> f64 {
    match given {
        Some(_) if is_bg(given) && gets_long(role, worker) => match role {
            Role::Lead if keep => CACHE_KEEP_S,
            Role::Lead | Role::Worker(_) | Role::Reviewer(_) | Role::Banto | Role::Ui => LONG_MAX_S,
        },
        Some(t) => t,
        None => TIMEOUT_S,
    }
}

/// The background form of a long `bnt` command (`wait`, `land`): `bnt <cmd> --timeout` [`BG_TIMEOUT_S`] once with Bash
/// run_in_background (the form that gets the long limit, [`limit`]).
pub fn bg_form(cmd: &str) -> String {
    format!("{BIN} {cmd} --timeout {BG_TIMEOUT_S} once with Bash run_in_background")
}

/// The inverse of [`bg_form`]: the command with its limit (`land --timeout 1800`, `wait --pr --message --timeout 1800`)
/// of a text that starts with the background form of `wait` or `land`; None for any other text.
pub fn bg_cmd_of(text: &str) -> Option<String> {
    let rest = text.strip_prefix(BIN)?.strip_prefix(' ')?;
    let (cmd, _) = rest.split_once(&format!(
        " --timeout {BG_TIMEOUT_S} once with Bash run_in_background"
    ))?;
    (cmd == names::LAND_CMD || cmd == "wait" || cmd.starts_with("wait "))
        .then(|| format!("{cmd} --timeout {BG_TIMEOUT_S}"))
}

/// The step that tells an agent to wait: `run` [`bg_form`] of `wait <args>`. `args` may be empty.
pub fn bg_step(args: &str) -> String {
    let sp = if args.is_empty() { "" } else { " " };
    format!("run {}", bg_form(&format!("wait{sp}{args}")))
}
/// deliveries.peer_status when it records a delivery (the recipient read it in its own wait).
pub const WAIT_PEER: &str = "wait";
pub const POLL_MS: u64 = 1000;

/// The default time (ms, 5 minutes) after which an awaiting worker's idle terminal counts as "stopped without reporting".
pub const WORKER_IDLE_MS: u64 = 300_000;

/// The idle time that counts as "stopped without reporting" (`BANTO_WORKER_IDLE_MS` > [`WORKER_IDLE_MS`]). Used by bnt
/// wait and bnt next.
pub fn worker_idle_after(env: &Env) -> Duration {
    Duration::from_millis(
        env.banto(names::WORKER_IDLE_MS)
            .and_then(|v| v.parse().ok())
            .unwrap_or(WORKER_IDLE_MS),
    )
}

/// [`Want::perm_settle`]: zero while the screen may not answer permission prompts, so nothing changes then.
pub fn perm_settle(env: &Env) -> Duration {
    if crate::config::Config::load(env).permission_ui(env) {
        crate::limits::PERM_SETTLE
    } else {
        Duration::ZERO
    }
}

/// Since when (ms) the awaiting worker or reviewer (terminal `term`, now `peer`, owing a report since `from`;
/// [`Awaited`]) has been stopped without reporting, or None if it is not stopped now. The one judgment for bnt wait and
/// bnt next:
///
/// - hc idle, done or error ([`Peer::is_idle_like`]), gone, or its agent died in the live terminal ([`Peer::Dead`]):
///   stopped since terms.status_at (when the state last changed)
/// - no hc status ([`Peer::Other`]; worker terminals do not report to hc): stopped only if the last of bnt's own hooks
///   was a Stop that ended the turn, or a StopFailure on an error other than a usage limit (meta
///   [`names::TURN_END_META`] of the terminal's bind), since that hook.
///   A PreToolUse or SessionStart after it removes the mark (a long foreground Bash is not stopped)
/// - anything else (working, blocked): not stopped
///
/// The start is never before `from` (a worker that was done before the rework is not read as idle for long right after
/// it). The time also names the stop: bnt wait returns once for it ([`stop_unseen`]). The caller compares the time with
/// [`worker_idle_after`]
pub fn worker_stopped_since(
    conn: &Connection,
    term: &str,
    peer: Peer,
    from: Option<i64>,
) -> Res<Option<i64>> {
    // when it stopped (None when the terminal row has no time)
    let at: Option<i64> = match peer {
        Peer::Idle | Peer::Done | Peer::Gone | Peer::Dead => conn
            .query_row(
                "SELECT status_at FROM terms WHERE name=?1",
                params![term],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten(),
        Peer::Other => {
            let end: Option<String> = conn
                .query_row(
                    "SELECT m.value FROM terms t JOIN meta m ON m.key=?2 || ':' || t.bind WHERE t.name=?1",
                    params![term, names::TURN_END_META],
                    |r| r.get(0),
                )
                .optional()?;
            match end.and_then(|v| v.parse::<i64>().ok()) {
                Some(ms) => Some(ms),
                None => return Ok(None),
            }
        }
        Peer::Working | Peer::Blocked => return Ok(None),
    };
    Ok(Some(at.max(from).unwrap_or_else(crate::timefmt::now_ms)))
}

/// The default PR read interval: gh once a minute, which keeps within the API limits even with 4 leads.
pub const PR_POLL_MS: u64 = 60_000;

/// What `--pr` needs to watch a PR.
#[derive(Debug, Clone)]
pub struct PrWatch {
    pub gh: PathBuf,
    /// where gh runs
    pub cwd: PathBuf,
    pub number: u64,
    pub poll: Duration,
    /// the auto-merge record when the wait began ([`flow::watch_of`], never Off)
    pub began: flow::Watch,
}

/// What to wait for.
#[derive(Debug, Clone, Default)]
pub struct Want {
    pub message: bool,
    /// a change of the PR (`--pr`)
    pub pr: Option<PrWatch>,
    /// the task whose terminal state to watch (named)
    pub worker: Option<String>,
    /// the task whose verify end to wait for ([`INTEGRATION`] too)
    pub verify: Option<String>,
    /// nothing named (all)
    pub any: bool,
    /// the VERIFY slot count (a verify that did not run for lack of a slot waits in the queue until it has a reservation)
    pub verify_slots: u32,
    /// the lengths of VERIFY slot reservations and kept seats
    pub queue_times: crate::slotq::Times,
    /// watch for the gate to open for a worker step it refused (load exit 12, space exit 11); a lead's wait without a name
    pub gate: Option<GateWatch>,
    /// how long a blocked terminal must stay without a prompt that the screen can answer before it returns ([`perm_settle`])
    pub perm_settle: Duration,
    /// the IDs of unread messages it does not return on (`bnt land` passes the reports it has seen; they stay unread)
    pub pass: Vec<i64>,
}

/// What is needed to watch for the gate to open for a refused worker step ([`Came::Gate`]).
#[derive(Debug, Clone)]
pub struct GateWatch {
    /// the environment that gives the gate threshold and the load average
    pub env: Env,
    /// where the free space is read (the job's folder, the same as the worker's gate)
    pub at: PathBuf,
    /// a wait that will run it again (a lead's background wait): returns only when it gets the turn token
    /// ([`loadgate::take_turn`]). When false (foreground) it takes no token and returns when the gate opens
    pub rerun: bool,
    /// the token's time limit (ms; [`loadgate::GATE_TURN_MS`] by default)
    pub turn_ms: i64,
}

/// One unread message (ID, kind, sender, report mark).
pub type Unread = (i64, crate::message::MessageKind, String, Option<String>);

/// What came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Came {
    /// unread messages (ID, kind, sender, mark)
    Message(Vec<Unread>),
    /// a terminal state (task or terminal name, state)
    Term(String, Peer),
    /// the end of a verify (task, result)
    Verify(String, verify::Done),
    /// a change of the PR
    Pr(PrChange),
    /// an awaiting worker or reviewer stopped without reporting (who, terminal name, state). The state is Gone (ended),
    /// or idle or Other (done, error) that stayed idle past the threshold
    Stopped(Party, String, Peer),
    /// an awaiting worker or reviewer stopped on its usage limit (who, terminal name): it goes on by itself when the
    /// limit ends, so the lead does not start it again
    Limited(Party, String),
    /// the gate opened for a worker step it refused (a wait that will run it again has taken the token)
    Gate(loadgate::GateWait),
    /// at its start, a delivery that looked at the wait lock before this wait was handling messages for the recipient
    /// (it may push them as a new prompt or find it should not; either way they stay in the inbox until read, and
    /// returning keeps this wait from getting them a second time)
    Sending,
}

/// The lead's hand for a worker that stopped idle without reporting (bnt next and bnt wait show it).
pub fn idle_worker_hands(task: &str, term: &str) -> String {
    format!(
        "hc read {term} to see the screen → to continue: cat instructions.md | {BIN} post rework {task} / to relaunch: hc kill {term}, then {BIN} worker {task} / to drop it: {BIN} cleanup --discard {task}"
    )
}

/// The lead's hand for a worker whose terminal ended without reporting (the line of bnt next; bnt wait shows it).
pub fn gone_worker_hands(task: &str) -> String {
    format!(
        "relaunch with {BIN} worker {task} (the worktree is reused). To drop it: {BIN} cleanup --discard {task}"
    )
}

/// What bnt wait prints for [`Came::Stopped`] (the caller adds a head such as "Next: ").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedNotice {
    /// the "Came: …" line
    pub came: String,
    /// the lead's hand (without the head word)
    pub hand: String,
}

/// What bnt wait prints for [`Came::Stopped`] (the "Came: …" line and the hand). `idle` is the threshold.
pub fn stopped_notice(who: &Party, term: &str, peer: Peer, idle: Duration) -> StoppedNotice {
    let key = who.key();
    let (role, hand) = match (who, peer) {
        (Party::Worker(task), Peer::Gone | Peer::Dead) => ("worker", gone_worker_hands(task)),
        (
            Party::Worker(task),
            Peer::Idle | Peer::Working | Peer::Blocked | Peer::Done | Peer::Other,
        ) => ("worker", idle_worker_hands(task, term)),
        (Party::Reviewer(task), Peer::Gone | Peer::Dead) => (
            "reviewer",
            format!("relaunch with {BIN} reviewer {task} --again"),
        ),
        (
            Party::Reviewer(task),
            Peer::Idle | Peer::Working | Peer::Blocked | Peer::Done | Peer::Other,
        ) => (
            "reviewer",
            format!(
                "hc read {term} to see the screen → to relaunch: {BIN} reviewer {task} --again"
            ),
        ),
    };
    let came = match peer {
        Peer::Gone => format!(
            "Got: terminal {key} ended or is gone (the {role} stopped without reporting; terminal {term})"
        ),
        Peer::Dead => format!(
            "Got: the agent of terminal {key} is not running (only the shell is left; the {role} stopped without reporting; terminal {term})"
        ),
        p @ (Peer::Idle | Peer::Working | Peer::Blocked | Peer::Done | Peer::Other) => format!(
            "Got: terminal {key} stayed idle for {} seconds without reporting (the {role} stopped without reporting; terminal {term}, state {})",
            idle.as_secs_f64(),
            p.word()
        ),
    };
    StoppedNotice { came, hand }
}

/// What bnt wait prints for [`Came::Limited`] (the "Got: …" line and the hand; the same step as the limited phase of
/// bnt next, [`names::LIMITED_PHASE`]).
pub fn limited_notice(who: &Party, term: &str) -> StoppedNotice {
    let role = match who {
        Party::Worker(_) => "worker",
        Party::Reviewer(_) => "reviewer",
    };
    StoppedNotice {
        came: format!(
            "Got: terminal {} is {} (the {role} stopped on a usage limit; terminal {term})",
            who.key(),
            names::LIMITED_PHASE
        ),
        hand: format!(
            "wait with {BIN} wait: it goes on by itself when the limit ends. Do not answer it and do not start it again"
        ),
    }
}

/// The change returned from a PR read ([`crate::ext::gh::PrView::change_in`]). New reviews and comments are returned
/// only when not in pr-seen; when returned, the IDs told are written in pr-seen, so the same ones never return twice.
/// `began` is the record the wait began with: when it is cleared since (`bnt go off`, a withdrawn approval), nothing
/// merges the PR any more, and that is [`PrChange::AutoOff`] whatever GitHub shows.
fn pr_came(
    l: &mut Ledger,
    job: &str,
    began: &flow::Watch,
    v: &crate::ext::gh::PrView,
    login: Option<&str>,
) -> Res<Option<PrChange>> {
    let watch = l.read(|tx| flow::watch_of(tx, job))?;
    if let Some(c) = v.change_in(&watch) {
        return Ok(Some(c));
    }
    if *began != flow::Watch::Off && watch == flow::Watch::Off {
        return Ok(Some(PrChange::AutoOff));
    }
    let seen = l.read(|tx| flow::pr_seen_ids(tx, job, v.number))?;
    let fresh = v.new_feedback(&seen, login);
    if fresh.is_empty() {
        return Ok(None);
    }
    let ids: Vec<String> = fresh.iter().map(|(id, _)| id.clone()).collect();
    let counts = flow::feedback_counts(fresh.iter().map(|(_, k)| *k));
    l.write(|tx| flow::record_pr_seen(tx, job, v.number, &ids, &counts))?;
    Ok(Some(PrChange::Feedback(v.number, counts)))
}

/// Unread messages (recipient, job; with job None, the banto: all of them).
pub fn unread(conn: &Connection, addr: &str, job: Option<&str>) -> Res<Vec<Unread>> {
    let mut st = conn.prepare(&format!(
        "SELECT m.id, m.kind, m.sender, m.body FROM messages m WHERE m.recipient=?1 AND (?2 IS NULL OR m.job=?2) AND {} ORDER BY m.id",
        crate::message::UNREAD_WHERE
    ))?;
    let rows = st
        .query_map(params![addr, job], |r| {
            let body: String = r.get(3)?;
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, workers::report_mark(&body)))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// A worker or a reviewer of a task: the roles that owe the lead a report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Party {
    Worker(String),
    Reviewer(String),
}

impl Party {
    /// The key of its terminal in [`worker_terms`] and [`unreported_workers`]: the task, or `<task>-reviewer`.
    pub fn key(&self) -> String {
        match self {
            Party::Worker(t) => t.clone(),
            Party::Reviewer(t) => format!("{t}-reviewer"),
        }
    }

    /// Its role (whose usage-limit mark [`limited_marks`] reads).
    pub fn role(&self) -> Role {
        match self {
            Party::Worker(t) => Role::Worker(t.clone()),
            Party::Reviewer(t) => Role::Reviewer(t.clone()),
        }
    }
}

/// The terminals of the job's workers and reviewers (key → terminal name; [`Party::key`]).
pub fn worker_terms(conn: &Connection, job: &str) -> Res<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for (sql, party) in [
        (
            "SELECT task, worker FROM tasks WHERE job=?1 AND worker IS NOT NULL AND removed_at IS NULL",
            Party::Worker as fn(String) -> Party,
        ),
        (
            "SELECT substr(role, instr(role, ':') + 1), name FROM terms WHERE job=?1 AND role LIKE 'reviewer:%'",
            Party::Reviewer,
        ),
    ] {
        let mut st = conn.prepare(sql)?;
        let rows = st.query_map(params![job], |r| {
            Ok((party(r.get(0)?), r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (p, term) = row?;
            out.insert(p.key(), term);
        }
    }
    Ok(out)
}

/// A worker or reviewer that owes a report ([`unreported_workers`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Awaited {
    pub party: Party,
    pub term: String,
    /// when the span that owes the report began (ms; the last rework or answer to it, for a reviewer also its last
    /// launch; None when there is none)
    pub since: Option<i64>,
}

/// The one judgment of who owes the lead a report (key → [`Awaited`]; [`Party::key`]), for bnt wait and bnt next. The
/// task is not merged or cleaned up, and:
///
/// - a worker (tasks.worker is set): no report from `worker:<task>` after the last rework or answer to it (the first
///   time, no report at all)
/// - a reviewer (a terminal with the role `reviewer:<task>`): no report from it after the later of its last launch
///   (events op=reviewer) and the last rework or answer to it
///
/// One that went down is restarted and one that stays idle is told about (next's "worker went down" and "stopped
/// without reporting"; a wait without a name returns once for each stop, [`stop_unseen`]).
pub fn unreported_workers(conn: &Connection, job: &str) -> Res<BTreeMap<String, Awaited>> {
    let mut out = BTreeMap::new();
    for (sql, party) in [
        (
            "SELECT t.task, t.worker, (SELECT max(i.created_at) FROM messages i WHERE i.job=?1
               AND i.kind IN ('rework', 'answer') AND i.recipient='worker:' || t.task)
             FROM tasks t WHERE t.job=?1 AND t.worker IS NOT NULL
               AND t.removed_at IS NULL AND t.merged_at IS NULL
               AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.job=?1 AND m.kind='report' AND m.sender='worker:' || t.task
                 AND m.id > coalesce((SELECT max(i.id) FROM messages i WHERE i.job=?1 AND i.kind IN ('rework', 'answer')
                                      AND i.recipient='worker:' || t.task), 0))",
            Party::Worker as fn(String) -> Party,
        ),
        (
            "SELECT x.task, x.name, x.since FROM (
               SELECT r.name, r.role, substr(r.role, instr(r.role, ':') + 1) AS task,
                 max(coalesce((SELECT max(e.at) FROM events e WHERE e.job=?1 AND e.ev='note'
                                 AND json_extract(e.data, '$.op')='reviewer'
                                 AND json_extract(e.data, '$.task')=substr(r.role, instr(r.role, ':') + 1)), 0),
                     coalesce((SELECT max(i.created_at) FROM messages i WHERE i.job=?1
                                 AND i.kind IN ('rework', 'answer') AND i.recipient=r.role), 0)) AS since
               FROM terms r WHERE r.job=?1 AND r.role LIKE 'reviewer:%') x
             JOIN tasks t ON t.job=?1 AND t.task=x.task AND t.removed_at IS NULL AND t.merged_at IS NULL
             WHERE NOT EXISTS (SELECT 1 FROM messages m WHERE m.job=?1 AND m.kind='report' AND m.sender=x.role
                                 AND m.created_at > x.since)",
            Party::Reviewer,
        ),
    ] {
        let mut st = conn.prepare(sql)?;
        let rows = st.query_map(params![job], |r| {
            Ok(Awaited {
                party: party(r.get(0)?),
                term: r.get(1)?,
                since: r.get(2)?,
            })
        })?;
        for row in rows {
            let a = row?;
            out.insert(a.party.key(), a);
        }
    }
    Ok(out)
}

/// The usage-limit marks of the awaiting workers and reviewers (key → the value of the mark; [`Party::key`]), the same
/// mark as [`crate::alarm::is_limited`]. Its value names the mark: the wait returns once for each ([`tell_limited`]).
pub fn limited_marks(
    conn: &Connection,
    job: &str,
    awaited: &BTreeMap<String, Awaited>,
) -> Res<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for (k, a) in awaited {
        if let Some(v) = crate::alarm::limit_mark(conn, &a.party.role(), Some(job))? {
            out.insert(k.clone(), v);
        }
    }
    Ok(out)
}

/// The path of the lock of a wait for messages (characters in job and recipient other than letters, digits, `-` and `_`
/// become `_`).
pub fn wait_lock_path(root: &Path, job: &str, addr: &str) -> PathBuf {
    let safe: String = format!("{job}-{addr}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    root.join(names::LOCKS_DIR).join(format!("wait-{safe}"))
}

/// The path of the mark of a wait for messages: the holder of the wait lock also holds it, and [`waiting_for_message`]
/// looks at it, so that a look shares only the mark, not the wait lock (whose share means a delivery, [`SendHold`]).
pub fn wait_mark_path(root: &Path, job: &str, addr: &str) -> PathBuf {
    let mut p = wait_lock_path(root, job, addr).into_os_string();
    p.push(".mark");
    PathBuf::from(p)
}

/// The held lock of a wait for messages (job, recipient) and its mark: while it lives, delivery leaves new messages to
/// the wait instead of waking the recipient, and [`waiting_for_message`] is true. Taken by [`begin_wait`] and
/// [`try_wait_lock`]; dropping it writes the end of the span in the mark ([`last_span`]) and lets both go (the mark
/// first).
#[derive(Debug)]
pub struct WaitLock {
    mark: File,
    #[expect(dead_code, reason = "held for its flock until dropped")]
    lock: File,
}

impl Drop for WaitLock {
    /// Every return of the process that holds the lock (its messages, Stopped:, its limit, an error, a panic) drops it;
    /// a killed process does not, so its span stays open ([`Span::Killed`]). Best effort: a failed write leaves the span
    /// open, and the lead's Stop then tells of it once.
    fn drop(&mut self) {
        let _ = write_mark(&self.mark, SPAN_END);
    }
}

/// What the mark of a wait holds once its span ended ([`last_span`]).
const SPAN_END: &str = "end";

/// Writes `text` as the whole content of the wait's mark.
fn write_mark(mark: &File, text: &str) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt as _;
    mark.set_len(0)?;
    mark.write_all_at(text.as_bytes(), 0)
}

/// Held lock -> held lock and mark. Only the holder of the wait lock takes the mark, and a look shares it only for the
/// instant of one flock call ([`waiting_for_message`]), so this waits at most for that instant. It writes the start of
/// a new span in the mark (the time in ns; best effort: a failed write must not make the wait fail, it only leaves the
/// last span's state in the mark).
fn hold(root: &Path, job: &str, addr: &str, lock: File) -> Res<WaitLock> {
    let mark = crate::sys::open_lock(&wait_mark_path(root, job, addr))?;
    mark.lock()?;
    let start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let _ = write_mark(&mark, &start.to_string());
    Ok(WaitLock { mark, lock })
}

/// The last span of the waits for messages of (job, recipient): a span starts when a wait or a land takes the wait
/// lock ([`hold`]) and ends when it lets it go ([`WaitLock`]'s drop).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    /// no wait ever took the lock
    None,
    /// the last wait or land returned
    Ended,
    /// the last wait or land took the lock and did not return: it is running, or it was killed (then the lock is free,
    /// [`waiting_for_message`]). The start names the span
    Open(String),
}

/// The last span of the waits for messages of (job, recipient), read from the wait's mark. The lead's Stop hook tells a
/// lead whose wait was killed once per span (`hook::idle_without_wait`).
pub fn last_span(root: &Path, job: &str, addr: &str) -> Span {
    match fs::read_to_string(wait_mark_path(root, job, addr)) {
        Err(_) => Span::None,
        Ok(s) if s == SPAN_END => Span::Ended,
        Ok(s) => Span::Open(s),
    }
}

/// Free -> held: takes the lock of a wait for messages without waiting. None when another wait holds it (that wait
/// returns) or a delivery shares it.
pub fn try_wait_lock(root: &Path, job: &str, addr: &str) -> Res<Option<WaitLock>> {
    let path = wait_lock_path(root, job, addr);
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    match f.try_lock() {
        Ok(()) => Ok(Some(hold(root, job, addr, f)?)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// How a wait for messages begins ([`begin_wait`]).
#[derive(Debug)]
pub enum Begin {
    /// it holds the wait lock: delivery leaves new messages to it
    Held(WaitLock),
    /// another wait holds the wait lock (that wait returns with the messages); this one waits without it
    Other,
    /// a delivery shares the wait lock ([`SendHold`]): it looked before this wait began and may push now
    Sending,
}

/// Takes the lock of a wait for messages without waiting, and tells apart who holds it when it is held: another wait
/// holds it alone, a delivery that pushes shares it.
pub fn begin_wait(root: &Path, job: &str, addr: &str) -> Res<Begin> {
    let f = crate::sys::open_lock(&wait_lock_path(root, job, addr))?;
    if crate::sys::try_lock(&f)? {
        return Ok(Begin::Held(hold(root, job, addr, f)?));
    }
    match f.try_lock_shared() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(Begin::Other),
        Err(fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    // no wait holds it: deliveries share it (or let it go meanwhile; looks share only the mark). Turn the share into the
    // lock, or leave
    Ok(if crate::sys::try_lock(&f)? {
        Begin::Held(hold(root, job, addr, f)?)
    } else {
        Begin::Sending
    })
}

/// Whether the recipient (job, recipient) is waiting for messages in `bnt wait` now (a wait holds the lock and its mark).
/// False when the mark file is missing or cannot be opened. It shares the mark, not the wait lock, for an instant: a
/// share of the wait lock means a delivery to [`begin_wait`], so a wait that began in that instant would return
/// [`Came::Sending`] with no delivery running.
pub fn waiting_for_message(root: &Path, job: &str, addr: &str) -> bool {
    let path = wait_mark_path(root, job, addr);
    let Ok(f) = fs::OpenOptions::new().write(true).open(&path) else {
        return false;
    };
    matches!(f.try_lock_shared(), Err(fs::TryLockError::WouldBlock))
}

/// A delivery's share of the wait lock of (job, recipient) (a shared flock). The look at the wait lock takes it, and the
/// delivery holds it inside the recipient's delivery lock until it ends, so no wait begins between the look and the
/// push ([`begin_wait`] returns [`Begin::Sending`] meanwhile). Dropping it lets it go.
#[derive(Debug)]
pub struct SendHold(#[expect(dead_code, reason = "held for its flock until dropped")] File);

/// What a delivery found at the wait lock of its recipient ([`share_wait_lock`]).
#[derive(Debug)]
pub enum WaitLook {
    /// a wait holds it: leave the messages to that wait
    Waiting,
    /// no wait holds it: the delivery shares it until it ends
    Shared(SendHold),
}

/// Looks at the wait lock of (job, recipient) and shares it in the same flock call when no wait holds it.
pub fn share_wait_lock(root: &Path, job: &str, addr: &str) -> Res<WaitLook> {
    let f = crate::sys::open_lock(&wait_lock_path(root, job, addr))?;
    match f.try_lock_shared() {
        Ok(()) => Ok(WaitLook::Shared(SendHold(f))),
        Err(fs::TryLockError::WouldBlock) => Ok(WaitLook::Waiting),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

fn stored_peer(conn: &Connection, term: &str) -> Option<Peer> {
    crate::context::stored_status(conn, term)
        .ok()
        .flatten()
        .and_then(crate::context::TermStatus::peer)
}

/// The test doors of a wait around its reads (only with `BANTO_DEV=1`; none in production)
#[derive(Debug, Clone, Copy, Default)]
pub struct ReadDoors<'a> {
    /// before the ask (`BANTO_DEV_WAIT_ASK_HOLD`)
    pub ask: Option<&'a Path>,
    /// between hc get and the store of its answer (`BANTO_DEV_WAIT_READ_HOLD`)
    pub read: Option<&'a Path>,
    /// before a wait without a name judges whether an ended verify returns (`BANTO_DEV_WAIT_VERIFY_HOLD`)
    pub verify: Option<&'a Path>,
}

/// The terminal states a wait hears from hc events for the terminals it watches (terminal name → state). Only what
/// the live stream said: a snapshot replaces them all, and a drop (or a stopped heartbeat) clears them, so the wait
/// asks hc again until the stream says more. A state the stream could not name ([`hc::EventStream`] ties an address
/// to its name) also clears them (it may be about a watched one), so a pushed state never keeps the wait from asking
/// hc about a change the stream did not name.
struct Pushed {
    stream: hc::EventStream,
    states: BTreeMap<String, Peer>,
}

impl Pushed {
    fn new(hc_path: &Path) -> Pushed {
        Pushed {
            stream: hc::EventStream::new(Some(hc_path.to_path_buf()), None),
            states: BTreeMap::new(),
        }
    }

    /// The state the stream gave for `term` (None when it did not, or the stream is not live).
    fn state(&self, term: &str) -> Option<Peer> {
        self.stream
            .live()
            .then(|| self.states.get(term).copied())
            .flatten()
    }

    /// Takes the states of the watched terminals in `ts` and copies them into terms.status with the time of each
    /// state. True when one was watched, or when a state could not be tied to a name (the states are then cleared).
    fn take(
        &mut self,
        l: &mut Ledger,
        ts: &[hc::TermState],
        watched: &BTreeMap<String, String>,
    ) -> bool {
        let mut writes: Vec<(String, Peer, crate::context::AskedAt)> = Vec::new();
        let mut untied = false;
        for t in ts {
            match &t.name {
                Some(n) if watched.values().any(|w| w == n) => {
                    let agent = l.read(|tx| crate::context::term_pid(tx, n)).ok().flatten();
                    if let Some((p, at)) = t.seen(agent) {
                        self.states.insert(n.clone(), p);
                        writes.push((n.clone(), p, at));
                    }
                }
                Some(_) => {}
                None => untied = true,
            }
        }
        if untied {
            self.states.clear();
        }
        if !writes.is_empty() {
            let _ = l.write_quiet(|tx| {
                for (n, p, at) in &writes {
                    deliver::store_status(tx, n, *p, *at)?;
                }
                Ok(())
            });
        }
        untied || !writes.is_empty()
    }

    /// Waits up to `max` and returns early when a line about a watched terminal comes (a change or a snapshot), or
    /// the stream drops.
    fn hear(&mut self, l: &mut Ledger, max: Duration, watched: &BTreeMap<String, String>) {
        let end = Instant::now() + max;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            match self.stream.next(left) {
                hc::Heard::Line(hc::EventLine::Snapshot(ts)) => {
                    self.states.clear();
                    self.take(l, &ts, watched);
                    return;
                }
                hc::Heard::Line(hc::EventLine::Change(ts)) => {
                    if self.take(l, &ts, watched) {
                        return;
                    }
                }
                hc::Heard::Line(hc::EventLine::Heartbeat | hc::EventLine::Unreadable)
                | hc::Heard::Quiet => {}
                hc::Heard::Lost => {
                    self.states.clear();
                    return;
                }
            }
        }
    }
}

fn peer_now(
    l: &mut Ledger,
    hc_path: Option<&Path>,
    pushed: Option<&Pushed>,
    term: &str,
    doors: ReadDoors,
) -> Res<Option<Peer>> {
    // for a conversation of an Agent SDK host, the state from convs (hc get only gives the state of the host's terminal)
    // and the agent pid in the ledger, in the same read
    let (conv, agent) = l.read(|tx| {
        Ok((
            crate::sdk::conv_peer(tx, term)?,
            crate::context::term_pid(tx, term)?,
        ))
    })?;
    if let Some(p) = conv {
        return Ok(Some(p));
    }
    // what the live events stream said (already copied into terms.status). A live state is trusted only while the
    // agent pid lives: an agent that died quietly leaves hc's last status word, so ask hc ([`hc::agent_dead`])
    if let Some(p) = pushed.and_then(|e| e.state(term))
        && !(!p.is_down() && agent.is_some_and(|a| !crate::sys::pid_alive(i64::from(a))))
    {
        return Ok(Some(p));
    }
    if let Some(h) = doors.ask {
        crate::sys::dev_hold(h);
    }
    if let Some(p) = hc_path
        && let Some((peer, at)) = hc::get_state(p, term, agent)
    {
        let held = doors.read.filter(|h| h.exists());
        if let Some(h) = held {
            crate::sys::dev_hold(h);
        }
        let _ = l.write_quiet(|tx| deliver::store_status(tx, term, peer, at));
        if let Some(h) = held {
            let _ = fs::write(h.with_extension("stored"), "");
        }
        return Ok(Some(peer));
    }
    l.read(|tx| Ok(stored_peer(tx, term)))
}

fn join_seat(root: &Path, want: &Want, job: &str, task: &str) -> Res<crate::slotq::Seat> {
    crate::slotq::Seat::join(
        root,
        want.verify_slots,
        want.queue_times,
        &crate::slotq::verify_key(job, task),
        crate::slotq::Kind::Verify,
    )
}

/// Adds to verifies the verifies that a wait without a name watches (the job's tasks and the integration; added ones stay):
/// the running ones, and the bnt verify steps whose last run was refused for lack of a slot (busy;
/// `verify::by_verify_step` is Some). Refused steps only when slots are limited (without a limit it does not queue and
/// keeps returning at once).
fn add_any_verifies(
    l: &mut Ledger,
    job: &str,
    queued: bool,
    verifies: &mut Vec<String>,
) -> Res<()> {
    let root = l.root.clone();
    let mut v: Vec<String> = l.read(|tx| {
        Ok(crate::records::list_tasks(tx, job)?
            .into_iter()
            .map(|t| t.task)
            .collect::<Vec<_>>())
    })?;
    v.push(INTEGRATION.into());
    for t in v {
        if verifies.contains(&t) {
            continue;
        }
        let add = verify::is_running(&root, job, &t)?
            || (queued
                && l.read(|tx| {
                    Ok(match verify::last_run(tx, job, &t)? {
                        Some(last) if last.done.as_ref().is_some_and(|d| d.busy) => {
                            verify::by_verify_step(tx, job, last.run)?.is_some()
                        }
                        _ => false,
                    })
                })?);
        if add {
            verifies.push(t);
        }
    }
    Ok(())
}

/// Whether a wait without a name lets the end of the run pass this round: a verify that the unreported worker `task`
/// ran itself (the actor of verify-start is `worker:<task>`, and the task is in [`unreported_workers`]; its report, or
/// the stopped-worker check, returns), or a message to `addr` but those in `pass` is unread (it returns first, on the
/// next round). Both are read in one transaction: a report that lands after the message read at the top of the round
/// takes the worker off the unreported ones, so reading only the first would return the end of the verify before the
/// report. False when the actor cannot be read and nothing is unread (it returns as before).
fn verify_end_waits(
    conn: &Connection,
    job: &str,
    task: &str,
    run: i64,
    addr: &str,
    pass: &[i64],
) -> Res<bool> {
    if unread(conn, addr, Some(job))?
        .iter()
        .any(|(id, ..)| !pass.contains(id))
    {
        return Ok(true);
    }
    let me = crate::context::Role::Worker(task.to_string()).addr();
    if verify::run_actor(conn, run)?.as_deref() != Some(me.as_str()) {
        return Ok(false);
    }
    Ok(unreported_workers(conn, job)?.contains_key(&Party::Worker(task.into()).key()))
}

/// Whether a wait without a name should tell the stop of the awaiting `party` (terminal `term`, stopped at `since`
/// from [`worker_stopped_since`], now `peer`): not when a wait already told the same stop (a note
/// [`names::OP_STOP_TOLD`] with the terminal and that time; a new state, turn end, rework or relaunch gives a new time),
/// and not when the worker ended and the gate refused the worker step of its task, not run again yet (the wait waits
/// for the gate, [`Came::Gate`]).
fn stop_unseen(
    conn: &Connection,
    job: &str,
    party: &Party,
    term: &str,
    since: i64,
    peer: Peer,
) -> Res<bool> {
    let told: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev='note' AND json_extract(data, '$.op')=?2
           AND json_extract(data, '$.term')=?3 AND json_extract(data, '$.since')=?4)",
        params![job, names::OP_STOP_TOLD, term, since],
        |r| r.get(0),
    )?;
    if told {
        return Ok(false);
    }
    let gated = match party {
        Party::Worker(task) if peer.is_down() => loadgate::pending_refusals(conn, Some(job))?
            .iter()
            .any(|w| w.cmd == loadgate::CMD_WORKER && w.task == *task),
        Party::Worker(_) | Party::Reviewer(_) => false,
    };
    Ok(!gated)
}

/// Unseen -> told: writes that `addr`'s wait told the stop of `party` (terminal `term`, stopped at `since`), when no
/// wait did yet ([`stop_unseen`], read again inside the write). False when another wait told it first.
fn tell_stop(
    l: &mut Ledger,
    addr: &str,
    job: &str,
    party: &Party,
    term: &str,
    since: i64,
    peer: Peer,
) -> Res<bool> {
    l.write_quiet(|tx| {
        if !stop_unseen(tx, job, party, term, since, peer)? {
            return Ok(false);
        }
        crate::message::event(
            tx,
            Some(job),
            addr,
            "note",
            &json!({"op": names::OP_STOP_TOLD, "term": term, "since": since}),
        )?;
        Ok(true)
    })
}

/// Untold -> told: writes that `addr`'s wait told the usage-limit mark `mark` of `party` (terminal `term`), when the
/// mark is still there and no wait told it yet (both read again inside the write). False otherwise.
fn tell_limited(
    l: &mut Ledger,
    addr: &str,
    job: &str,
    party: &Party,
    term: &str,
    mark: &str,
) -> Res<bool> {
    l.write_quiet(|tx| {
        if crate::alarm::limit_mark(tx, &party.role(), Some(job))?.as_deref() != Some(mark) {
            return Ok(false);
        }
        let told: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev='note' AND json_extract(data, '$.op')=?2
               AND json_extract(data, '$.term')=?3 AND json_extract(data, '$.mark')=?4)",
            params![job, names::OP_LIMIT_TOLD, term, mark],
            |r| r.get(0),
        )?;
        if told {
            return Ok(false);
        }
        crate::message::event(
            tx,
            Some(job),
            addr,
            "note",
            &json!({"op": names::OP_LIMIT_TOLD, "term": term, "mark": mark}),
        )?;
        Ok(true)
    })
}

/// Returns the oldest worker step of the job that the gate refused, when the gate is open for it. A wait that will run
/// it again returns only when it gets the token.
fn gate_opened(l: &mut Ledger, g: &GateWatch, job: &str) -> Res<Option<loadgate::GateWait>> {
    let Some(me) = l
        .read(|tx| loadgate::pending_refusals(tx, Some(job)))?
        .into_iter()
        .find(|w| w.cmd == loadgate::CMD_WORKER)
    else {
        return Ok(None);
    };
    if !loadgate::wake_open(&g.env, &g.at) {
        return Ok(None);
    }
    let now = crate::timefmt::now_ms();
    if g.rerun {
        if !loadgate::take_turn(l, &me, now, g.turn_ms)? {
            return Ok(None);
        }
    } else if l
        .read(|tx| loadgate::turn_live(tx, now))?
        .is_some_and(|t| t.who != me.who() || t.seq != me.seq)
    {
        // a wait that will not run it again also does not return while another holds the token (it takes and writes no token)
        return Ok(None);
    }
    Ok(Some(me))
}

/// The unread messages to `addr` but those in `pass`, with the delivery recorded as sent by this wait (a redelivery after
/// the lock is free does not hc send the same message). None when there are none.
pub(crate) fn take_unread(
    l: &mut Ledger,
    addr: &str,
    job: Option<&str>,
    pass: &[i64],
) -> Res<Option<Vec<Unread>>> {
    let mut u = l.read(|tx| unread(tx, addr, job))?;
    u.retain(|(id, ..)| !pass.contains(id));
    if u.is_empty() {
        return Ok(None);
    }
    if job.is_some() {
        l.write_quiet(|tx| {
            for (id, ..) in &u {
                if !deliver::was_sent(tx, *id)? {
                    crate::message::record_delivery(
                        tx,
                        *id,
                        Some(WAIT_PEER),
                        deliver::Attempt::Sent,
                    )?;
                }
            }
            Ok(())
        })?;
    }
    Ok(Some(u))
}

/// Waits. None when nothing came (up to the limit).
#[allow(clippy::too_many_arguments)]
pub fn wait(
    l: &mut Ledger,
    hc_path: Option<&Path>,
    addr: &str,
    job: Option<&str>,
    want: &Want,
    timeout: Duration,
    poll: Duration,
    ready: Option<&Path>,
    timeout_hold: Option<&Path>,
    reread_hold: Option<&Path>,
    tell_hold: Option<&Path>,
    read_doors: ReadDoors,
    idle: Duration,
) -> Res<Option<Came>> {
    let start = Instant::now();
    let watch_message = want.message || want.any;
    // hold the lock while waiting for messages (delivery does not hc send; held until return). A delivery that shares
    // it looked before this wait and pushes now: return at once, so that the push is not made while this wait waits
    let lock = match job {
        Some(r) if watch_message => match begin_wait(&l.root, r, addr)? {
            Begin::Held(w) => Some(w),
            Begin::Other => None,
            Begin::Sending => return Ok(Some(Came::Sending)),
        },
        _ => None,
    };
    // back to wait --pr after reviews or comments were told (closes the "read" step of next)
    if let (Some(w), Some(r)) = (&want.pr, job) {
        l.write(|tx| flow::ack_pr_seen(tx, r, w.number))?;
    }
    // the gh login (read once when needed; None if it cannot be read)
    let login: std::cell::OnceCell<Option<String>> = std::cell::OnceCell::new();
    // telling bots apart (REST; IDs read once are not read again)
    let mut bots = crate::ext::gh::BotLookup::default();
    // terminals (task → terminal name) and their states at the start
    let terms: BTreeMap<String, String> = match (job, &want.worker, want.any) {
        (Some(r), Some(t), _) => l
            .read(|tx| worker_terms(tx, r))?
            .into_iter()
            .filter(|(k, _)| k == t)
            .collect(),
        (Some(r), None, true) => l.read(|tx| worker_terms(tx, r))?,
        _ => BTreeMap::new(),
    };
    // hc events for the watched terminals (none to watch, or no hc: polling only). Dropped when the wait returns,
    // which stops the `hc events` process
    let mut pushed = match hc_path {
        Some(p) if !terms.is_empty() => Some(Pushed::new(p)),
        _ => None,
    };
    let mut base: BTreeMap<String, Option<Peer>> = BTreeMap::new();
    for (k, t) in &terms {
        base.insert(
            k.clone(),
            peer_now(l, hc_path, pushed.as_ref(), t, read_doors)?,
        );
    }
    // when an awaiting worker's terminal became idle (done and error too), counted within this call
    let mut idle_since: BTreeMap<String, Instant> = BTreeMap::new();
    // when a terminal was first seen blocked with no prompt that the screen can answer, counted the same way
    let mut blocked_since: BTreeMap<String, Instant> = BTreeMap::new();
    // verify: the named task, or without a name the running ones and the bnt verify steps refused for lack of a slot (added
    // each round)
    let root = l.root.clone();
    // no limit (0 slots): do not queue
    let queued = !crate::slot::unlimited(want.verify_slots);
    let mut verifies: Vec<String> = match (job, &want.verify) {
        (Some(_), Some(t)) => vec![t.clone()],
        _ => Vec::new(),
    };
    let scan = want.any && want.verify.is_none();
    if let (Some(r), true) = (job, scan) {
        add_any_verifies(l, r, queued, &mut verifies)?;
    }
    // a verify that did not run for lack of a slot joins the VERIFY slot queue (before the mark that the wait began). On
    // return the seat is kept unless it became a reservation
    let mut seats: BTreeMap<String, crate::slotq::Seat> = BTreeMap::new();
    if let Some(r) = job
        && queued
    {
        for t in &verifies {
            if !verify::is_running(&root, r, t)?
                && let Some(last) = l.read(|tx| verify::last_run(tx, r, t))?
                && last.done.as_ref().is_some_and(|d| d.busy)
            {
                seats.insert(t.clone(), join_seat(&root, want, r, t)?);
            }
        }
    }
    let mut pr_read: Option<Instant> = None;
    // the test mark: the start states are read and the rereads begin (`BANTO_DEV_WAIT_READY`; a write failure is ignored)
    if let Some(p) = ready {
        let _ = fs::write(p, std::process::id().to_string());
    }
    loop {
        if watch_message && let Some(u) = take_unread(l, addr, job, &want.pass)? {
            return Ok(Some(Came::Message(u)));
        }
        if let Some(r) = job {
            if scan {
                add_any_verifies(l, r, queued, &mut verifies)?;
            }
            for t in &verifies {
                if verify::is_running(&root, r, t)? {
                    continue;
                }
                if let Some(last) = l.read(|tx| verify::last_run(tx, r, t))? {
                    // no target: the end of a verify that an unreported worker ran itself is not a return (its report
                    // message, or the stopped-worker check, returns), and a message that came meanwhile returns first
                    if scan && let Some(h) = read_doors.verify {
                        crate::sys::dev_hold(h);
                    }
                    if scan
                        && l.read(|tx| verify_end_waits(tx, r, t, last.run, addr, &want.pass))?
                    {
                        continue;
                    }
                    let d = last.done.unwrap_or_else(verify::Done::lost);
                    // it did not run for lack of a slot: queue and wait for a reservation (without a limit, do not queue and return at once;
                    // running it again runs it)
                    if d.busy && queued {
                        let seat = match seats.entry(t.clone()) {
                            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                            std::collections::btree_map::Entry::Vacant(e) => {
                                e.insert(join_seat(&root, want, r, t)?)
                            }
                        };
                        if seat.reserved()?.is_none() {
                            continue;
                        }
                        return Ok(Some(Came::Verify(t.clone(), d)));
                    }
                    // it ran and ended: no reason to wait, leave the queue
                    if let Some(seat) = seats.remove(t) {
                        seat.leave();
                    }
                    return Ok(Some(Came::Verify(t.clone(), d)));
                }
            }
        }
        // the worker steps refused by the gate (read at the start and each round)
        if let (Some(g), Some(r)) = (&want.gate, job)
            && let Some(w) = gate_opened(l, g, r)?
        {
            return Ok(Some(Came::Gate(w)));
        }
        // the awaiting workers and their usage-limit marks (read again each round in one transaction; a report that
        // comes meanwhile takes it off)
        let (unreported, limited) = match job {
            Some(r) if !terms.is_empty() => l.read(|tx| {
                let u = unreported_workers(tx, r)?;
                let m = limited_marks(tx, r, &u)?;
                Ok((u, m))
            })?,
            _ => (BTreeMap::new(), BTreeMap::new()),
        };
        for (k, t) in &terms {
            // an awaiting worker or reviewer with the usage-limit mark: the mark wins over the terminal state (as bnt
            // next, guide::worker_peers). Told once per mark, never as a stop; then the wait waits on
            if let (Some(r), Some(a), Some(mark)) = (
                job,
                unreported.get(k).filter(|a| a.term == *t),
                limited.get(k),
            ) {
                idle_since.remove(k);
                if tell_limited(l, addr, r, &a.party, t, mark)? {
                    return Ok(Some(Came::Limited(a.party.clone(), t.clone())));
                }
                continue;
            }
            let now = peer_now(l, hc_path, pushed.as_ref(), t, read_doors)?;
            let was = base.get(k).copied().flatten();
            let explicit = want.worker.is_some();
            let awaited = unreported.get(k).filter(|a| a.term == *t);
            // The one judgment of a stopped worker or reviewer (the time is counted within this call). A wait without a
            // name returns once for each stop, and not for an ended worker whose relaunch the gate holds
            let stop = match (now, job, awaited) {
                (Some(p), Some(r), Some(a)) => {
                    match l.read(|tx| worker_stopped_since(tx, t, p, a.since))? {
                        Some(since)
                            if explicit
                                || l.read(|tx| stop_unseen(tx, r, &a.party, t, since, p))? =>
                        {
                            Some((r, a, p, since))
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            // an awaiting worker or reviewer: ended (even if already at the start), or stopped past the threshold
            if let Some((r, a, p, since)) = stop {
                let at = *idle_since.entry(k.clone()).or_insert_with(Instant::now);
                if p.is_down() || at.elapsed() >= idle {
                    // the test door between the read of the stop and the write of its note (`BANTO_DEV_WAIT_TELL_HOLD`)
                    if let Some(h) = tell_hold {
                        crate::sys::dev_hold(h);
                    }
                    if tell_stop(l, addr, r, &a.party, t, since, p)? || explicit {
                        return Ok(Some(Came::Stopped(a.party.clone(), t.clone(), p)));
                    }
                }
            } else {
                // working, waiting for a permission, state unknown, reported or told: count again
                idle_since.remove(k);
            }
            // a blocked one whose prompt the user can answer on the screen needs nothing of the lead: the hook of the prompt
            // tells the banto when nobody answers
            let blocked =
                now == Some(Peer::Blocked) && l.read(|tx| crate::perm::live_in(tx, t))?.is_none();
            if !blocked {
                blocked_since.remove(k);
            }
            // an awaiting worker or reviewer that went down is told only by the stop judgment above (once per stop,
            // [`tell_stop`]): a wait that lost the note to another wait does not tell it again here
            let came = match now {
                Some(Peer::Blocked) => {
                    blocked
                        && blocked_since
                            .entry(k.clone())
                            .or_insert_with(Instant::now)
                            .elapsed()
                            >= want.perm_settle
                }
                Some(p) if p.is_down() => explicit || (was != Some(p) && awaited.is_none()),
                Some(p) => explicit && was.is_some() && was != Some(p),
                None => false,
            };
            if came && let Some(p) = now {
                return Ok(Some(Came::Term(k.clone(), p)));
            }
        }
        let mut sleep = poll;
        if let (Some(w), Some(r)) = (&want.pr, job) {
            if pr_read.is_none_or(|t| t.elapsed() >= w.poll) {
                pr_read = Some(Instant::now());
                // a gh failure or unreadable JSON: try again next round
                if let Ok(mut v) = crate::ext::gh::pr_watch(&w.gh, &w.cwd, w.number, &mut bots) {
                    flow::note_checks(l, r, &mut v)?;
                    let login = if v.needs_login() {
                        login.get_or_init(|| crate::ext::gh::gh_login(&w.gh, &w.cwd))
                    } else {
                        login.get().unwrap_or(&None)
                    };
                    if let Some(c) = pr_came(l, r, &w.began, &v, login.as_deref())? {
                        return Ok(Some(Came::Pr(c)));
                    }
                }
            }
            if !watch_message && terms.is_empty() && verifies.is_empty() {
                let next = pr_read.map_or(Duration::ZERO, |t| w.poll.saturating_sub(t.elapsed()));
                sleep = next;
            }
        }
        if start.elapsed() >= timeout {
            // the test door between the last read and the return (`BANTO_DEV_WAIT_TIMEOUT_HOLD`)
            if let Some(h) = timeout_hold {
                crate::sys::dev_hold(h);
            }
            // A delivery that saw the wait lock held did not send and left the message to this wait, so read once more.
            // The read and its sent record happen inside the recipient's delivery lock, and the wait lock goes only
            // after them: a delivery that saw the wait lock held has ended before this read (its message is seen), one
            // that comes during it finds the delivery lock held and sends nothing (the wait's return makes the
            // recipient read), and one after it sees the sent record when it reads again.
            // No delivery to this recipient pushes while this wait holds its lock (a delivery that pushes shares it),
            // so the delivery lock is held here only by deliveries that leave the message to this wait and other short
            // holders
            let _deliver = match (&lock, job) {
                (Some(_), Some(r)) => {
                    match l.read(|tx| crate::context::latest_term(tx, addr, Some(r)))? {
                        Some(t) => Some(deliver::deliver_lock(&l.root, &t.name)?),
                        None => None,
                    }
                }
                _ => None,
            };
            if let Some(h) = reread_hold {
                crate::sys::dev_hold(h);
            }
            let u = if watch_message {
                take_unread(l, addr, job, &want.pass)?
            } else {
                None
            };
            drop(lock);
            return Ok(u.map(Came::Message));
        }
        let left = timeout.saturating_sub(start.elapsed());
        match pushed.as_mut() {
            Some(e) => e.hear(l, sleep.min(left), &terms),
            None => std::thread::sleep(sleep.min(left)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lead's background wait without `--worker` returns at the cache limit while its job is in use, and gets the long
    /// limit otherwise; a worker's and a reviewer's background wait get the long limit; a lead's `--worker` wait, the
    /// banto's wait and a short `--timeout` keep the given limit.
    #[test]
    fn background_wait_limit_by_role() {
        let w = Role::Worker("t1".into());
        let r = Role::Reviewer("t1".into());
        assert_eq!(limit(&Role::Lead, false, Some(1800.0), true), 3300.0);
        assert_eq!(limit(&Role::Lead, false, Some(1800.0), false), 86_400.0);
        assert_eq!(limit(&Role::Lead, true, Some(1800.0), true), 1800.0);
        assert_eq!(limit(&w, false, Some(1800.0), true), 86_400.0);
        assert_eq!(limit(&r, false, Some(1800.0), true), 86_400.0);
        assert_eq!(limit(&Role::Banto, false, Some(1800.0), true), 1800.0);
        assert_eq!(limit(&Role::Lead, false, Some(60.0), true), 60.0);
        assert_eq!(limit(&w, false, None, true), 100.0);
    }

    /// The cache limit stays while the newest message is less than 12 hours old, and falls back after that or without
    /// any message.
    #[test]
    fn keeps_cache_until_12_hours_without_messages() {
        let now = 1_000_000_000_000;
        assert!(keeps_cache(Some(now), now));
        assert!(keeps_cache(Some(now - 43_199_999), now));
        assert!(!keeps_cache(Some(now - 43_200_000), now));
        assert!(!keeps_cache(Some(now - 200_000_000), now));
        assert!(!keeps_cache(None, now));
    }
}
