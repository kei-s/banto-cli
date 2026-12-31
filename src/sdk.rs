//! Who owns a conversation (table convs), and the `bnt sdk claim|state|closed` that the Agent SDK host (`bnt-sdk-host` of
//! sdk-host) runs.
//!
//! - One convs row is one conversation (session_id). surface is `sdk` (a host holds the agent) or `term` (the agent in a
//!   terminal)
//! - The generation (epoch) is decided by whoever made the row. A host claims with the generation it was started with;
//!   a mismatch is exit 7 and the host stops the agent and ends (an old host does not take a new conversation)
//! - bnt itself sees whether a host went down ([`mark_lost_hosts`]): no answer on the socket and a dead owner pid make it
//!   lost
//! - Changes go into events as `ev=conv` (data `op` is start, claim, lost or close, with the generation, surface and why)
//! - `bnt banto start --sdk` ([`cmd_banto_start`]) makes the row and starts the host with `hc run`
//! - Replacing the banto: when an SDK banto passes `banto handoff --file`, the replace request (meta [`RELAUNCH_META`]) is
//!   placed. At the idle at the end of the turn ([`after_idle`]) the current row is closed, a new row with a new
//!   session-id and generation + 1 is made for the same terminal name, and a detached `bnt sdk relaunch` closes the old
//!   host, then starts the new one
//! - Delivery ([`deliver`]): when the target terminal is surface sdk, `POST /input` goes to the socket instead of hc
//!   send. It counts as delivered once `input_passed` of that input_id shows in the host's `GET /events`, or when the
//!   host took it and keeps it past the limit (it passes it at its next idle). HTTP/1.1 is written by hand on std's
//!   UnixStream

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::agent::AgentKind;
use crate::config::Config;
use crate::context;
use crate::ctx::{Args, open};
use crate::deliver::{self, Delivery};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::hc;
use crate::launch;
use crate::ledger::{self, Ledger};
use crate::limits::SURFACE_SDK;
use crate::message;
use crate::names::{self, BIN};
use crate::sys;
use crate::timefmt;
use crate::wake::{self, WakeReason};

pub const EV: &str = "conv";

crate::word::word_enum! {
    /// The state of a conversation (the same word goes into convs.state and terms.status).
    pub enum ConvState {
        Idle => "idle",
        Working => "working",
        Blocked => "blocked",
        Lost => "lost",
        Closed => "closed",
    }
}

impl ConvState {
    /// Lost or closed: the conversation has ended (nothing is passed to it, and only a new row takes the terminal name
    /// again).
    pub fn ended(self) -> bool {
        match self {
            ConvState::Lost | ConvState::Closed => true,
            ConvState::Idle | ConvState::Working | ConvState::Blocked => false,
        }
    }
}

/// The SQL condition of a convs row that has not ended (a row before its claim too): [`ConvState::ended`] in SQL.
pub fn not_ended_sql() -> String {
    format!(
        "(state IS NULL OR state NOT IN ('{}','{}'))",
        ConvState::Lost,
        ConvState::Closed
    )
}

/// The why bnt writes when it finds a lost host.
pub const WHY_HOST_GONE: &str = "host-gone";

/// The why bnt writes for lost: a row made by `banto start --sdk` that was not claimed within
/// [`crate::limits::CLAIM_GRACE_MS`].
pub const WHY_NEVER_CLAIMED: &str = "never-claimed";

/// The why of the earlier conversation that `banto start --sdk` closed.
const WHY_REPLACED: &str = "replaced";
/// The why of the earlier conversation closed by replacing the banto.
const WHY_HANDOFF: &str = "handoff";
/// The why of a conversation made lost because its restart failed.
const WHY_LAUNCH_FAILED: &str = "launch-failed";

/// The replace request for the banto (a meta key; the value is the session_id of the conversation to close). Placed by
/// `banto handoff --file`, removed by [`after_idle`].
pub const RELAUNCH_META: &str = "banto_relaunch";

/// How long (ms) a replacement waits for the socket to go after `POST /close` to the old host; past it, the terminal is
/// stopped too. Tests replace it with `BANTO_SDK_CLOSE_MS`.
pub const CLOSE_WAIT_MS: u64 = 10_000;

/// How long (ms) the cleanup ([`close_host`]) waits with `kill -0`, after `POST /close`, for the agent (convs.owner_pid) to
/// end; past it, SIGTERM. Tests replace it with `BANTO_SDK_STOP_MS` (which also sets [`STOP_TERM_WAIT_MS`]).
pub const STOP_WAIT_MS: u64 = 15_000;
/// How long (ms) to wait for the agent to end after SIGTERM; past it, nonzero with "does not stop" (the terminal is not
/// removed).
pub const STOP_TERM_WAIT_MS: u64 = 5_000;
/// The why of a conversation closed by cleanup (`bnt finish` and `cleanup` close it with [`close_host`]).
const WHY_CLEANUP: &str = "cleanup";
/// The why of the earlier conversation closed by a reopen of the job.
const WHY_REOPEN: &str = "reopen";

/// How long a lost check tries to connect to the socket.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);

/// How long (ms) delivery waits for the host's endpoints (`/state`, `/input`, `/events`). An input the host took without
/// `input_passed` in this time is still in the host's queue and counts as delivered (the host passes it at its next idle;
/// posting it again would pass it twice). An idle host takes and passes at once, so this can be short. Tests replace it
/// with `BANTO_SDK_PASS_MS`.
pub const PASS_TIMEOUT_MS: u64 = 10_000;

/// The generation of a `banto start --sdk` conversation (the terminal name changes on each start, so it starts at 1 per
/// name).
pub const FIRST_EPOCH: i64 = 1;

/// The events actor (the host ran the endpoint).
const ACTOR_HOST: &str = "sdk-host";
/// The events actor (bnt itself found it lost).
const ACTOR_BANTO: &str = BIN;

/// The path of the host's socket (`<state root>/sdk/<terminal name>.sock`).
pub fn sock_path(root: &Path, term: &str) -> PathBuf {
    root.join(names::SDK_DIR)
        .join(format!("{term}{}", names::SDK_SOCK_EXT))
}

#[derive(Debug, Clone)]
pub struct Conv {
    pub session_id: String,
    pub term: String,
    pub job: Option<String>,
    pub role: context::RoleKind,
    pub surface: String,
    pub epoch: i64,
    pub cwd: String,
    pub owner_pid: Option<i64>,
    pub sock: Option<String>,
    pub state: Option<ConvState>,
    pub pending: i64,
    pub cc_version: Option<String>,
}

const CONV_COLS: &str =
    "session_id, term, job, role, surface, epoch, cwd, owner_pid, sock, state, pending, cc_version";

fn conv_of(r: &rusqlite::Row) -> rusqlite::Result<Conv> {
    Ok(Conv {
        session_id: r.get(0)?,
        term: r.get(1)?,
        job: r.get(2)?,
        role: r.get(3)?,
        surface: r.get(4)?,
        epoch: r.get(5)?,
        cwd: r.get(6)?,
        owner_pid: r.get(7)?,
        sock: r.get(8)?,
        state: r.get(9)?,
        pending: r.get(10)?,
        cc_version: r.get(11)?,
    })
}

fn event(conn: &Connection, c: &Conv, actor: &str, op: &str, why: Option<&str>) -> Res<()> {
    message::event(
        conn,
        c.job.as_deref(),
        actor,
        EV,
        &json!({"op": op, "term": c.term, "session_id": c.session_id, "epoch": c.epoch,
               "surface": c.surface, "why": why}),
    )?;
    Ok(())
}

/// Makes the conversation row (replacing one with the same session_id); events op=start. `bnt banto start --sdk` calls it
/// before it starts the host.
pub fn start(conn: &Connection, c: &Conv) -> Res<()> {
    conn.execute(
        "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, owner_pid, sock, state, state_at,
           pending, cc_version)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(session_id) DO UPDATE SET term=excluded.term, job=excluded.job, role=excluded.role,
           surface=excluded.surface, epoch=excluded.epoch, cwd=excluded.cwd, owner_pid=excluded.owner_pid,
           sock=excluded.sock, state=excluded.state, state_at=excluded.state_at, pending=excluded.pending,
           cc_version=excluded.cc_version",
        params![
            c.session_id,
            c.term,
            c.job,
            c.role,
            c.surface,
            c.epoch,
            c.cwd,
            c.owner_pid,
            c.sock,
            c.state,
            timefmt::now_ms(),
            c.pending,
            c.cc_version
        ],
    )?;
    event(conn, c, ACTOR_BANTO, "start", None)
}

/// The surface sdk row of the terminal name (newest generation first, for a restart in the same terminal).
pub fn sdk_conv(conn: &Connection, term: &str) -> Res<Option<Conv>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {CONV_COLS} FROM convs WHERE term=?1 AND surface='{SURFACE_SDK}'
                 ORDER BY epoch DESC, state_at DESC LIMIT 1"
            ),
            params![term],
            conv_of,
        )
        .optional()?)
}

/// Reads the terminal state from convs (Some only when the terminal name has a surface sdk conversation; the status of
/// `hc get` is not read, since the host's terminal tells only the host's state). Before the claim it reads as working
/// (it is still starting and does not count as stopped).
pub fn conv_peer(conn: &Connection, term: &str) -> Res<Option<hc::Peer>> {
    Ok(sdk_conv(conn, term)?.map(|c| match c.state {
        Some(ConvState::Idle) => hc::Peer::Idle,
        Some(ConvState::Blocked) => hc::Peer::Blocked,
        Some(ConvState::Lost | ConvState::Closed) => hc::Peer::Gone,
        _ => hc::Peer::Working,
    }))
}

fn conv_by_sid(conn: &Connection, sid: &str) -> Res<Option<Conv>> {
    Ok(conn
        .query_row(
            &format!("SELECT {CONV_COLS} FROM convs WHERE session_id=?1"),
            params![sid],
            conv_of,
        )
        .optional()?)
}

fn must_sdk_conv(conn: &Connection, term: &str) -> Res<Conv> {
    sdk_conv(conn, term)?.ok_or_else(|| {
        Fail::context(
            format!("no conversation for terminal {term} (surface {SURFACE_SDK}) in the ledger"),
            format!(
                "run it from a host {BIN} launched (the terminal name is convs[].term in {BIN} status --json)"
            ),
        )
    })
}

/// The states of an open conversation that a host writes with `sdk state` (lost goes to [`transition::lose`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Open {
    Idle,
    Working,
    Blocked,
}

impl From<Open> for ConvState {
    fn from(o: Open) -> ConvState {
        match o {
            Open::Idle => ConvState::Idle,
            Open::Working => ConvState::Working,
            Open::Blocked => ConvState::Blocked,
        }
    }
}

/// What a host writes with `sdk state <word>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostState {
    Open(Open),
    Lost,
}

impl HostState {
    /// The words a host may write, in the order of the usage text.
    const ALL: [HostState; 4] = [
        HostState::Open(Open::Idle),
        HostState::Open(Open::Working),
        HostState::Open(Open::Blocked),
        HostState::Lost,
    ];

    fn conv(self) -> ConvState {
        match self {
            HostState::Open(o) => o.into(),
            HostState::Lost => ConvState::Lost,
        }
    }

    fn parse(word: &str) -> Option<HostState> {
        HostState::ALL
            .into_iter()
            .find(|h| h.conv().as_str() == word)
    }
}

/// Why a conversation became lost (the actor and the why of events op=lost).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lost<'a> {
    /// bnt: no answer on the socket and a dead owner pid
    HostGone,
    /// bnt: a row made before its claim that was not claimed within the claim grace
    NeverClaimed,
    /// bnt: the host could not be started or restarted
    LaunchFailed,
    /// the host itself (`sdk state lost`), with its why and pending count
    Host {
        why: Option<&'a str>,
        pending: Option<i64>,
    },
}

/// Who closed a conversation and why (the actor and the why of events op=close), and whether terms.status becomes
/// closed too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Close {
    /// the host (`sdk closed`)
    Host,
    /// bnt's cleanup (`bnt sdk close`, which finish hands off)
    Cleanup,
    /// the banto handoff closes the old conversation; a new row of the same terminal name takes over
    Handoff,
    /// banto start --sdk or a lead host's launch closes the earlier open conversations of the role or the terminal name
    Replaced,
    /// a reopen closes the earlier conversations of the lead's terminal name
    Reopen,
}

impl Close {
    fn actor(self) -> &'static str {
        match self {
            Close::Host => ACTOR_HOST,
            Close::Cleanup | Close::Handoff | Close::Replaced | Close::Reopen => ACTOR_BANTO,
        }
    }

    fn why(self) -> Option<&'static str> {
        match self {
            Close::Host => None,
            Close::Cleanup => Some(WHY_CLEANUP),
            Close::Handoff => Some(WHY_HANDOFF),
            Close::Replaced => Some(WHY_REPLACED),
            Close::Reopen => Some(WHY_REOPEN),
        }
    }

    /// Whether terms.status becomes closed too. Not when the terminal name's state belongs to a newer conversation
    /// (the one that replaces it; its claim makes the terminal idle).
    fn closes_term(self) -> bool {
        match self {
            Close::Host | Close::Cleanup => true,
            Close::Handoff | Close::Replaced | Close::Reopen => false,
        }
    }
}

/// The transitions of a conversation (transitions 73 to 80 of stage 20a). Each one writes convs and, where the terminal
/// is the conversation's, terms.status with the same time, and its events op=conv line. The guards (the epoch, a
/// closed conversation staying closed, the row not changed meanwhile) are in the callers, which read the row first.
pub(crate) mod transition {
    use rusqlite::{Connection, params};

    use super::{ACTOR_BANTO, ACTOR_HOST, Close, Conv, ConvState, Lost, Open};
    use super::{WHY_HOST_GONE, WHY_LAUNCH_FAILED, WHY_NEVER_CLAIMED, event};
    use crate::context;
    use crate::error::Res;
    use crate::timefmt;

    /// Writes the state: convs.state, state_at and pending (kept when None), and terms.status of the same name when
    /// `term` (one time for both).
    fn write(
        conn: &Connection,
        c: &Conv,
        state: ConvState,
        pending: Option<i64>,
        term: bool,
    ) -> Res<()> {
        let now = timefmt::now_ms();
        conn.execute(
            "UPDATE convs SET state=?2, state_at=?3, pending=coalesce(?4, pending) WHERE session_id=?1",
            params![c.session_id, state, now, pending],
        )?;
        if term {
            context::set_status(
                conn,
                &c.term,
                state.into(),
                context::StatusWrite::Always(now),
            )?;
        }
        Ok(())
    }

    /// before claim -> idle (`sdk claim`; the caller wrote the owner pid and, for the banto, its terminal row).
    pub fn claim(conn: &Connection, c: &Conv) -> Res<()> {
        write(conn, c, ConvState::Idle, None, true)?;
        event(conn, c, ACTOR_HOST, "claim", None)
    }

    /// open -> idle, working or blocked (`sdk state`). No event.
    pub fn set(conn: &Connection, c: &Conv, state: Open, pending: Option<i64>) -> Res<()> {
        write(conn, c, state.into(), pending, true)
    }

    /// -> lost.
    pub fn lose(conn: &Connection, c: &Conv, why: Lost) -> Res<()> {
        let (actor, why, pending) = match why {
            Lost::HostGone => (ACTOR_BANTO, Some(WHY_HOST_GONE), None),
            Lost::NeverClaimed => (ACTOR_BANTO, Some(WHY_NEVER_CLAIMED), None),
            Lost::LaunchFailed => (ACTOR_BANTO, Some(WHY_LAUNCH_FAILED), None),
            Lost::Host { why, pending } => (ACTOR_HOST, why, pending),
        };
        write(conn, c, ConvState::Lost, pending, true)?;
        event(conn, c, actor, "lost", why)
    }

    /// -> closed.
    pub fn close(conn: &Connection, c: &Conv, by: Close) -> Res<()> {
        write(conn, c, ConvState::Closed, None, by.closes_term())?;
        event(conn, c, by.actor(), "close", by.why())
    }
}

/// Called after idle was written (after the commit): delivers the undelivered messages to that terminal to the host
/// ([`deliver::redeliver`] groups them per recipient and calls [`deliver`]). For the banto, the unread messages to the
/// banto (not bundled info; like the watcher, that alone does not wake it, `message::wakes_banto`); for other roles, the
/// undelivered messages of the job and role of the terms row. The banto then also gets the wake text of answered ledger
/// asks ([`pass_asks`]; not in an idle where the wake text of messages was passed).
pub fn after_idle(l: &mut Ledger, env: &Env, term: &str) -> Res<()> {
    if relaunch_if_requested(l, env, term)? {
        return Ok(());
    }
    if pass_first_prompt(l, env, term)? {
        return Ok(());
    }
    let minute = deliver::minute_ms(env);
    let ids = l.read(|tx| idle_message(tx, term, timefmt::now_ms(), minute))?;
    let mut posted = false;
    if !ids.is_empty() {
        for d in deliver::redeliver(l, env, &ids)? {
            posted |= matches!(d, Delivery::Posted { .. });
            println!("{}", d.line());
        }
    }
    // answered ledger asks (banto only). When the wake text of messages was passed, they show in that inbox, so do not pass
    // them again
    if !posted && let Some(d) = deliver::wake_asks(l, env, Some(term), None)? {
        posted |= matches!(d, Delivery::Posted { .. });
        println!("{}", d.line());
    }
    // The free-slot wake at the end of a turn (banto only; the same judgment as the terminal watcher)
    if !posted && let Some(d) = queue_wake(l, env, term)? {
        println!("{}", d.line());
    }
    Ok(())
}

/// The free-slot wake for the SDK banto (`wake::queue`, the terminal watcher's same judgment, through the socket). None
/// when `term` is not the registered SDK banto or there is nothing to wake. It holds the banto's delivery lock, and
/// marks the pair (`wake::mark`) only when the line is posted.
pub(crate) fn queue_wake(l: &mut Ledger, env: &Env, term: &str) -> Res<Option<Delivery>> {
    let Some(c) = l.read(|tx| crate::ask::banto_sdk_conv(tx))? else {
        return Ok(None);
    };
    if c.term != term {
        return Ok(None);
    }
    let Some(_lock) = deliver::try_deliver_lock(&l.root, term)? else {
        return Ok(Some(Delivery::Busy { term: c.term }));
    };
    if let Some(d) = prompt_first(l, &c)? {
        return Ok(Some(d));
    }
    let Some(cand) = wake::queue(l, env) else {
        return Ok(None);
    };
    let hc_path = hc::check(l, env).ok().map(|i| i.path);
    let Some(n) = crate::queue::wake_free(l, hc_path.as_deref(), &cand) else {
        return Ok(None);
    };
    // a banto stopped on its usage limit is not woken: the pair is not marked, so the free slot is still due after its
    // next normal turn (the idle or the tick after it)
    if l.read(|tx| crate::alarm::is_limited(tx, &context::Role::Banto, None))? {
        return Ok(Some(Delivery::Limited { term: c.term }));
    }
    let input_id = format!("{BIN}-queue-{}-{}", cand.id, timefmt::now_ms());
    let d = pass_text(
        l,
        env,
        &c,
        &deliver::marked(&crate::queue::wake_line(n, &cand)),
        &input_id,
        false,
    )?;
    if matches!(d, Delivery::Posted { .. }) {
        let r = WakeReason::Queue(cand);
        l.write_quiet(|tx| wake::mark(tx, &r, timefmt::now_ms(), ACTOR_HOST))?;
    }
    Ok(Some(d))
}

/// The message IDs that [`after_idle`] delivers (a message Stop handed back only once its interval has passed,
/// `deliver::Pending::at_once`).
fn idle_message(conn: &Connection, term: &str, now: i64, minute_ms: i64) -> Res<Vec<i64>> {
    let Some(c) = sdk_conv(conn, term)? else {
        return Ok(Vec::new());
    };
    if c.role == context::Role::Banto.kind() {
        // The same judgment and dedupe as the terminal watcher (`message::banto_wakers`)
        return Ok(message::banto_wakers(conn)?.wakers);
    }
    let row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT role, job FROM terms WHERE name=?1",
            params![term],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((role, Some(job))) = row else {
        return Ok(Vec::new());
    };
    Ok(deliver::undelivered(conn, None, Some(&job))?
        .into_iter()
        .filter(|p| p.recipient == role && p.at_once(now, minute_ms))
        .map(|p| p.id)
        .collect())
}

/// The meta key of the start text ([`names::SDK_PROMPT_META`] and the session_id).
fn prompt_key(sid: &str) -> String {
    format!("{}{sid}", names::SDK_PROMPT_META)
}

/// For a conversation that has not got its start text yet, passes it before any message (the host does not take the
/// first text as an argument, so it is `POST /input` at the idle after the claim). Removes the meta once passed. True
/// for a conversation waiting for its start text (no messages in this idle).
fn pass_first_prompt(l: &mut Ledger, env: &Env, term: &str) -> Res<bool> {
    let Some((c, text)) = l.read(|tx| {
        let Some(c) = sdk_conv(tx, term)? else {
            return Ok(None);
        };
        let text = ledger::meta_get(tx, &prompt_key(&c.session_id))?;
        Ok(Some((c, text)))
    })?
    else {
        return Ok(false);
    };
    let Some(text) = text else {
        // a conversation without start text (a new banto after a replacement with nothing carried over): release the hold at
        // the idle after the claim
        if c.state.is_some_and(|s| !s.ended()) {
            release_hold(l, &c)?;
        }
        return Ok(false);
    };
    let input_id = format!("{BIN}-prompt-{}", c.session_id);
    // the start text goes through the hold (the host of a new banto after a replacement is held from its start)
    let d = pass_text(l, env, &c, &text, &input_id, true)?;
    if matches!(d, Delivery::Posted { .. }) {
        l.write(|tx| ledger::meta_del(tx, &prompt_key(&c.session_id)))?;
        release_hold(l, &c)?;
        println!("Passed the launch prompt to {term}");
    } else {
        println!("Cannot pass the launch prompt to {term} yet (it is passed on the next idle)");
    }
    Ok(true)
}

/// Places the replace request (after `banto handoff --file`; SDK banto only). When sid is not an open surface sdk banto
/// row, the newest open banto row. Nothing when there is neither. Returns the session_id of the conversation that got
/// the request.
pub fn request_relaunch(conn: &Connection, sid: Option<&str>) -> Res<Option<String>> {
    let open_banto = |sid: Option<&str>| -> Res<Option<String>> {
        Ok(conn
            .query_row(
                &format!(
                    "SELECT session_id FROM convs WHERE role=?1 AND surface='{SURFACE_SDK}'
                       AND {open} AND (?2 IS NULL OR session_id=?2)
                     ORDER BY epoch DESC, coalesce(state_at, 0) DESC LIMIT 1",
                    open = not_ended_sql()
                ),
                params![context::Role::Banto.kind(), sid],
                |r| r.get(0),
            )
            .optional()?)
    };
    let target = match sid {
        Some(s) => open_banto(Some(s))?,
        None => None,
    };
    let Some(target) = target.map_or_else(|| open_banto(None), |t| Ok(Some(t)))? else {
        return Ok(None);
    };
    ledger::meta_put(conn, RELAUNCH_META, &target)?;
    Ok(Some(target))
}

/// That row, when the terminal's current conversation has a replace request (only open banto rows that were claimed).
fn relaunch_due(conn: &Connection, term: &str) -> Res<Option<Conv>> {
    let want = ledger::meta_get(conn, RELAUNCH_META)?;
    let Some(want) = want else {
        return Ok(None);
    };
    Ok(sdk_conv(conn, term)?.filter(|c| {
        c.session_id == want
            && c.role == context::Role::Banto.kind()
            && c.state.is_some_and(|s| !s.ended())
    }))
}

/// With a replace request, replaces the row and hands off a detached `bnt sdk relaunch` (true: no delivery). [`deliver`]
/// passes nothing to a conversation with a request (Deferred), so a running delivery ends at once; its lock is waited
/// for, taken and held while the row is closed (a delivery after the lock sees the new row, which is before its claim,
/// so it is deferred and passes once at the new host's idle).
fn relaunch_if_requested(l: &mut Ledger, env: &Env, term: &str) -> Res<bool> {
    if l.read(|tx| relaunch_due(tx, term))?.is_none() {
        return Ok(false);
    }
    let _lock = deliver::deliver_lock(&l.root, term)?;
    let new = l.write(|tx| {
        let Some(old) = relaunch_due(tx, term)? else {
            return Ok(None);
        };
        transition::close(tx, &old, Close::Handoff)?;
        ledger::meta_del(tx, RELAUNCH_META)?;
        let new = Conv {
            session_id: new_uuid()?,
            epoch: old.epoch + 1,
            owner_pid: None,
            state: None,
            pending: 0,
            cc_version: None,
            ..old.clone()
        };
        start(tx, &new)?;
        message::event(
            tx,
            None,
            context::Role::Banto.kind().as_str(),
            names::BANTO_HANDOFF_EVENT,
            &json!({"op": crate::handoff::OP_RELAUNCH, "surface": SURFACE_SDK, "term": term,
                   "from": old.session_id, "to": new.session_id, "epoch": new.epoch}),
        )?;
        Ok(Some(new))
    })?;
    let Some(new) = new else {
        return Ok(false);
    };
    if let Err(e) = spawn_relaunch(env, term, new.epoch) {
        let _ = l.write(|tx| {
            transition::lose(tx, &new, Lost::LaunchFailed)?;
            clear_hold(tx, term, WHY_LAUNCH_FAILED)
        });
        // the old host is still open; do not leave it held
        let _ = post_hold(&sock_of(&l.root, &new), &json!({"release": true}));
        return Err(Fail::new(
            Code::External,
            format!("cannot issue {BIN} sdk relaunch for the banto handoff: {e}"),
            format!("relaunch with {BIN} banto start --sdk"),
        ));
    }
    println!(
        "Switching the banto: terminal {term}, conversation {} (epoch {})",
        new.session_id, new.epoch
    );
    Ok(true)
}

/// Hands off `bnt sdk relaunch <terminal name> --epoch N` detached (a new session, so stopping the old host's terminal
/// does not take it along). The old host closes after the current `sdk state` ends, so this does not wait.
fn spawn_relaunch(env: &Env, term: &str, epoch: i64) -> std::io::Result<()> {
    spawn_sdk(env, &["relaunch", term, "--epoch", &epoch.to_string()])
}

/// Hands off `bnt sdk <args…>` detached (a new session; stdin and stdout are dropped).
fn spawn_sdk(env: &Env, args: &[&str]) -> std::io::Result<()> {
    let mut c = sys::bnt_cmd(env)?;
    c.arg(names::SDK_CMD).args(args);
    sys::spawn_detached(env, &mut c, sys::Detach::Session)?;
    Ok(())
}

fn close_wait(env: &Env) -> Duration {
    Duration::from_millis(
        env.banto("SDK_CLOSE_MS")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(CLOSE_WAIT_MS),
    )
}

/// `bnt sdk relaunch <terminal name> --epoch N` (handed off by [`relaunch_if_requested`]): sends `POST /close` to the old
/// host, waits for the socket to go ([`CLOSE_WAIT_MS`]), stops and removes the old terminal, then starts a new host with
/// the same terminal name and `--session-id`. Nothing unless the row is generation N before its claim. When it cannot
/// start it, the row becomes lost (why `launch-failed`).
fn cmd_relaunch(rest: &[String], env: &Env, usage: &str) -> Res<()> {
    let a = Args::parse(rest, &["epoch"], &[], usage)?;
    let term = one_term(&a, usage)?;
    let epoch: i64 = num(&a, "epoch", usage)?;
    let mut l = open(env)?;
    l.space_guard = false;
    let Some(c) = l
        .read(|tx| sdk_conv(tx, term))?
        .filter(|c| c.epoch == epoch && c.state.is_none())
    else {
        println!("epoch {epoch} of terminal {term} is not a row before claim; not launching");
        return Ok(());
    };
    let sock = sock_of(&l.root, &c);
    let closed = match request(&sock, "POST", "/close", None, CONNECT_TIMEOUT).and_then(json_of) {
        Ok((200..=299, v)) => Ok(unprocessed_of(&v)),
        Ok((code, v)) => Err(format!(
            "{code} {}",
            v["error"].as_str().unwrap_or_default()
        )),
        Err(e) => Err(e.to_string()),
    };
    let until = Instant::now() + close_wait(env);
    while sock_answers(&sock.to_string_lossy()) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    // the words the earlier conversation did not process become the start text of the new conversation (through the
    // hold). When the reply cannot be read, record that some may have been dropped and pass a notice to the new
    // conversation (placed before the start; pass_first_prompt passes it at the idle after the claim). A start text the
    // earlier conversation never got (it was replaced before its idle) comes first
    l.write(|tx| {
        let left = take_left_prompt(tx, &c)?;
        let (text, op, mut data) = match &closed {
            Ok(u) if u.is_empty() => match &left {
                Some(_) => (
                    String::new(),
                    names::OP_HANDOFF_CARRY,
                    json!({"term": term, "to": c.session_id, "count": 0, "input_ids": []}),
                ),
                // nothing to carry: a message delivered to the earlier conversation and still unread wakes nobody
                // again (it is not a waker), so a start text gives the new conversation its first turn, which gets the
                // note and the unread counts (handoff::wake). Undelivered messages and answered asks wake it anyway
                None => {
                    let unread = delivered_unread(tx)?;
                    if unread == 0 {
                        return Ok(());
                    }
                    (
                        unread_text(unread),
                        names::OP_HANDOFF_UNREAD,
                        json!({"term": term, "to": c.session_id, "unread": unread}),
                    )
                }
            },
            Ok(u) => (
                u.iter()
                    .map(|(_, t)| t.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
                names::OP_HANDOFF_CARRY,
                json!({"term": term, "to": c.session_id, "count": u.len(),
                       "input_ids": u.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>()}),
            ),
            Err(why) => (
                maybe_dropped_text(why),
                names::OP_HANDOFF_MAYBE_DROPPED,
                json!({"term": term, "to": c.session_id, "why": why}),
            ),
        };
        data["left"] = json!(left.is_some());
        let text = [left.unwrap_or_default(), text]
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        ledger::meta_put(tx, &prompt_key(&c.session_id), &text)?;
        hold_event(tx, op, data)
    })?;
    if let Err(f) = relaunch_host(&mut l, env, &c) {
        let _ = l.write(|tx| {
            transition::lose(tx, &c, Lost::LaunchFailed)?;
            clear_hold(tx, term, WHY_LAUNCH_FAILED)
        });
        return Err(f);
    }
    println!(
        "Relaunched: the banto host (terminal {term}, conversation {}, epoch {epoch})",
        c.session_id
    );
    Ok(())
}

/// The start text of the conversation that `c` replaces, when that one was replaced before its idle passed it. Taken:
/// the meta goes, so the text passes once, to `c`.
fn take_left_prompt(conn: &Connection, c: &Conv) -> Res<Option<String>> {
    let prev: Option<String> = conn
        .query_row(
            &format!(
                "SELECT session_id FROM convs WHERE term=?1 AND surface='{SURFACE_SDK}' AND epoch=?2
                 ORDER BY rowid DESC LIMIT 1"
            ),
            params![c.term, c.epoch - 1],
            |r| r.get(0),
        )
        .optional()?;
    let Some(prev) = prev else {
        return Ok(None);
    };
    let key = prompt_key(&prev);
    let text = ledger::meta_get(conn, &key)?;
    if text.is_some() {
        ledger::meta_del(conn, &key)?;
    }
    Ok(text)
}

/// The cwd it starts in is not the old row's cwd but [`banto_cwd`] (the banto home is written again first), and the new
/// row's cwd is set to it too, so a banto that first woke before the home existed does not carry its old cwd over each
/// relaunch.
fn relaunch_host(l: &mut Ledger, env: &Env, c: &Conv) -> Res<()> {
    let hc_path = hc::check(l, env)?.path;
    let cfg = crate::config::Config::load(env);
    let agent = cfg.agent_kind(env)?;
    let agent_bin = crate::agent::sdk_bin(agent, env)?;
    let host = host_bin(env)?;
    let cwd = banto_cwd(env, &cfg)?;
    let cwd_s = cwd.display().to_string();
    if c.cwd != cwd_s {
        l.write(|tx| {
            tx.execute(
                "UPDATE convs SET cwd=?2 WHERE session_id=?1",
                params![c.session_id, cwd_s],
            )?;
            Ok(())
        })?;
    }
    // the tab's place comes from the old terminal's labels (read before stopping it)
    let herdr = launch::banto_herdr(env, &hc_path, Some(&c.term), &c.term);
    // during a replacement the new host also starts held (for the time left; pass_first_prompt releases it once the start
    // text is passed)
    let hold = l.read(|tx| hold_args(tx, &c.term))?;
    let args = host_run_args(
        env,
        &l.root,
        &c.term,
        &cwd,
        &c.session_id,
        c.epoch,
        herdr.as_ref(),
        &host,
        (agent, &agent_bin),
        hold.as_ref(),
    )?;
    restart_host(&hc_path, &c.term, &args)?;
    if let Some(h) = &herdr {
        launch::rename_herdr_tab(env, h);
    }
    Ok(())
}

/// Starts a host again with the same terminal name (for replacing the banto, [`relaunch_host`], and for the reopen of a
/// job, [`reopen_lead_host`]): stops the shell left after the old host to free the terminal name, then `hc run`.
fn restart_host(hc_path: &Path, term: &str, args: &[String]) -> Res<()> {
    hc::kill_and_rm(hc_path, term)?;
    hc::run_bg(hc_path, args)?;
    Ok(())
}

/// The socket of the conversation's host (the row's sock, or the default place).
fn sock_of(root: &Path, c: &Conv) -> PathBuf {
    c.sock
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| sock_path(root, &c.term))
}

/// How long to hold (ms; `BANTO_HANDOFF_HOLD_MS`, else [`names::HANDOFF_HOLD_MS`]).
fn hold_ms(env: &Env) -> u64 {
    env.banto(names::HANDOFF_HOLD_MS_VAR)
        .and_then(|v| v.trim().parse().ok())
        .filter(|n: &u64| *n > 0)
        .unwrap_or(names::HANDOFF_HOLD_MS)
}

/// The hold in the ledger (meta [`names::BANTO_HOLD_META`]; returned even past until).
fn read_hold(conn: &Connection) -> Res<Option<Value>> {
    let v = ledger::meta_get(conn, names::BANTO_HOLD_META)?;
    Ok(v.and_then(|v| serde_json::from_str::<Value>(&v).ok()))
}

/// until of the hold (UNIX ms).
fn hold_until(h: &Value) -> i64 {
    h["until"].as_i64().unwrap_or(0)
}

/// The shape of the hold shown outside (`{"reason", "since", "until"}`).
fn hold_shape(h: &Value) -> Value {
    json!({"reason": h["reason"], "since": h["since"], "until": h["until"]})
}

/// The current hold of terminal `term` (only before until; `hold` of convs in status).
fn live_hold(conn: &Connection, term: &str) -> Res<Option<Value>> {
    Ok(read_hold(conn)?.filter(|h| h["term"] == term && hold_until(h) > timefmt::now_ms()))
}

fn hold_event(conn: &Connection, op: &str, data: Value) -> Res<()> {
    let mut d = data;
    d["op"] = json!(op);
    message::event(conn, None, ACTOR_BANTO, names::BANTO_HANDOFF_EVENT, &d)?;
    Ok(())
}

/// Removes the hold in the ledger (on a failed restart; the host releases itself at until).
fn clear_hold(conn: &Connection, term: &str, why: &str) -> Res<()> {
    if read_hold(conn)?.is_some_and(|h| h["term"] == term) {
        ledger::meta_del(conn, names::BANTO_HOLD_META)?;
        hold_event(
            conn,
            names::OP_HANDOFF_HOLD_CLEARED,
            json!({"term": term, "why": why}),
        )?;
    }
    Ok(())
}

/// `POST /hold` to the host (the reason text when it is not 2xx).
fn post_hold(sock: &Path, body: &Value) -> Result<(), String> {
    match request(
        sock,
        "POST",
        names::SDK_HOLD_PATH,
        Some(body),
        CONNECT_TIMEOUT,
    )
    .and_then(json_of)
    {
        Ok((200..=299, _)) => Ok(()),
        Ok((code, v)) => Err(format!(
            "{code} {}",
            v["error"].as_str().unwrap_or_default()
        )),
        Err(e) => Err(e.to_string()),
    }
}

/// After `banto handoff --file` (SDK banto): places the replace request, puts the hold in the ledger and sends
/// `POST /hold {"reason": "handoff", "ttl_ms"}` to the conversation's host. A failure to reach it is not a failure (a
/// warning and events op hold-failed).
pub fn hold_for_handoff(l: &mut Ledger, env: &Env, sid: Option<&str>) -> Res<()> {
    let ms = hold_ms(env);
    let target = l.write(|tx| {
        let Some(sid) = request_relaunch(tx, sid)? else {
            return Ok(None);
        };
        let Some(c) = conv_by_sid(tx, &sid)? else {
            return Ok(None);
        };
        let now = timefmt::now_ms();
        let h = json!({"term": c.term, "session_id": c.session_id,
                       "reason": names::HANDOFF_HOLD_REASON, "since": now,
                       "until": now.saturating_add(i64::try_from(ms).unwrap_or(i64::MAX))});
        ledger::meta_put(tx, names::BANTO_HOLD_META, &h.to_string())?;
        Ok(Some(c))
    })?;
    let Some(c) = target else {
        return Ok(());
    };
    let body = json!({"reason": names::HANDOFF_HOLD_REASON, "ttl_ms": ms});
    let res = post_hold(&sock_of(&l.root, &c), &body);
    if let Err(e) = &res {
        eprintln!(
            "{BIN}: Warning: cannot hold the host of terminal {} (messages during the handoff are not refused): {e}",
            c.term
        );
    }
    let _ = l.write(|tx| match &res {
        Ok(()) => hold_event(
            tx,
            names::OP_HANDOFF_HOLD,
            json!({"term": c.term, "session_id": c.session_id, "ttl_ms": ms}),
        ),
        Err(e) => hold_event(
            tx,
            names::OP_HANDOFF_HOLD_FAILED,
            json!({"term": c.term, "session_id": c.session_id, "why": e}),
        ),
    });
    Ok(())
}

/// Releases the hold of the host of the new conversation (a session_id other than the held earlier one), after its start
/// text was passed, or at the idle after the claim of a conversation without start text. When the ledger's hold is past
/// until, it is only removed (the host has released itself). When it cannot be released, the ledger's hold stays (the
/// next idle tries again; until releases it).
fn release_hold(l: &mut Ledger, c: &Conv) -> Res<()> {
    let Some(h) = l.read(|tx| read_hold(tx))? else {
        return Ok(());
    };
    if h["term"] != c.term.as_str() || h["session_id"] == c.session_id.as_str() {
        return Ok(());
    }
    if hold_until(&h) <= timefmt::now_ms() {
        return l.write(|tx| clear_hold(tx, &c.term, "expired"));
    }
    let res = post_hold(&sock_of(&l.root, c), &json!({"release": true}));
    if let Err(e) = &res {
        eprintln!(
            "{BIN}: Warning: cannot release the hold on the host of terminal {} (released again on the next idle): {e}",
            c.term
        );
    }
    l.write(|tx| {
        match &res {
            Ok(()) => {
                ledger::meta_del(tx, names::BANTO_HOLD_META)?;
                hold_event(
                    tx,
                    names::OP_HANDOFF_RELEASE,
                    json!({"term": c.term, "session_id": c.session_id}),
                )?;
            }
            Err(e) => hold_event(
                tx,
                names::OP_HANDOFF_RELEASE_FAILED,
                json!({"term": c.term, "session_id": c.session_id, "why": e}),
            )?,
        }
        Ok(())
    })
}

/// The hold in a new host's start arguments (the reason and the ms left, when the ledger's hold is for that terminal and
/// before until).
fn hold_args(conn: &Connection, term: &str) -> Res<Option<(String, i64)>> {
    Ok(live_hold(conn, term)?.map(|h| {
        (
            h["reason"]
                .as_str()
                .unwrap_or(names::HANDOFF_HOLD_REASON)
                .to_string(),
            hold_until(&h) - timefmt::now_ms(),
        )
    }))
}

/// unprocessed of the reply to `POST /close` (`[{"input_id", "text"}]`; empty for an old host without the key).
fn unprocessed_of(v: &Value) -> Vec<(String, String)> {
    v["unprocessed"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|u| {
                    let text = u["text"].as_str()?;
                    Some((
                        u["input_id"].as_str().unwrap_or_default().to_string(),
                        text.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The messages to the banto that are unread and were delivered (a wake was given for them).
fn delivered_unread(conn: &Connection) -> Res<i64> {
    Ok(conn.query_row(
        &format!(
            "SELECT count(*) FROM messages m WHERE m.recipient=?1 AND {} AND {}",
            message::UNREAD_WHERE,
            message::delivered_sql!()
        ),
        params![context::Role::Banto.kind().as_str()],
        |r| r.get(0),
    )?)
}

/// The start text of a new conversation that carries nothing while messages delivered to the earlier one are unread.
fn unread_text(unread: i64) -> String {
    format!(
        "{BIN} notice: this conversation takes over from the previous banto conversation (handoff). {unread} messages to the banto that the previous conversation was woken for are unread. Read the handoff memo, then run {BIN} inbox"
    )
}

/// The notice passed to the new conversation when the reply to `POST /close` could not be read.
fn maybe_dropped_text(why: &str) -> String {
    format!(
        "{BIN} notice: during the banto handoff, the reply to POST /close from the previous conversation's host could not be read ({why}). A message the user sent just before the handoff may have been lost. Tell the user in one line to send it again if they sent one just before the handoff"
    )
}

fn stop_wait(env: &Env) -> (Duration, Duration) {
    match env.banto("SDK_STOP_MS").and_then(|v| v.trim().parse().ok()) {
        Some(ms) => (Duration::from_millis(ms), Duration::from_millis(ms)),
        None => (
            Duration::from_millis(STOP_WAIT_MS),
            Duration::from_millis(STOP_TERM_WAIT_MS),
        ),
    }
}

/// Waits with `kill -0` for the pid to go (true when gone).
fn wait_pid_gone(pid: i64, max: Duration) -> bool {
    let until = Instant::now() + max;
    while sys::pid_alive(pid) {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Whether that job's terminal name has a surface sdk conversation row (closed rows too; whether the cleanup goes to
/// [`close_host`]).
pub fn is_sdk_term(conn: &Connection, term: &str, job: &str) -> Res<bool> {
    Ok(sdk_conv(conn, term)?.is_some_and(|c| c.job.as_deref() == Some(job)))
}

/// Closes the sdk conversation and cleans up the terminal (`bnt sdk close`, which `bnt finish` hands off detached): for
/// an open conversation, `POST /close` to the host → wait with `kill -0` for the agent (convs.owner_pid) to go for
/// [`STOP_WAIT_MS`] → SIGTERM when it stays → [`STOP_TERM_WAIT_MS`] → when it still stays, nonzero "does not stop" (the
/// terminal is not removed). Once gone, the row is closed and the terminal is killed and removed.
pub fn close_host(l: &mut Ledger, env: &Env, hc_path: &Path, term: &str) -> Res<()> {
    let c = l.read(|tx| must_sdk_conv(tx, term))?;
    let open = !c.state.is_some_and(ConvState::ended);
    if open {
        let sock = c
            .sock
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| sock_path(&l.root, term));
        let _ = request(&sock, "POST", "/close", None, CONNECT_TIMEOUT).and_then(json_of);
    }
    if let Some(pid) = c.owner_pid {
        let (first, after_term) = stop_wait(env);
        if !wait_pid_gone(pid, first) {
            if let Ok(p) = libc::pid_t::try_from(pid) {
                // SAFETY: only sends SIGTERM to the agent pid written at the claim
                unsafe { libc::kill(p, libc::SIGTERM) };
            }
            if !wait_pid_gone(pid, after_term) {
                return Err(Fail::new(
                    Code::External,
                    format!("the agent of terminal {term} (pid {pid}) does not stop"),
                    format!(
                        "check pid {pid} and stop it, then run {BIN} {} close {term} again (it removes the terminal and closes the row)",
                        names::SDK_CMD
                    ),
                ));
            }
        }
    }
    l.write(|tx| {
        let Some(now) = conv_by_sid(tx, &c.session_id)? else {
            return Ok(());
        };
        if now.state != Some(ConvState::Closed) {
            transition::close(tx, &now, Close::Cleanup)?;
        }
        Ok(())
    })?;
    hc::kill_and_rm(hc_path, term)
}

/// At the end of `bnt finish`: hands off the cleanup of its own host (an sdk lead) detached (it runs from inside the agent,
/// so a child that does not stop when the agent closes does it).
pub fn spawn_close(env: &Env, term: &str) -> std::io::Result<()> {
    spawn_sdk(env, &["close", term])
}

/// `bnt sdk close <terminal name>` (handed off by [`spawn_close`]). A failure is kept in events as op close-failed (the
/// child's output is dropped).
fn cmd_close(rest: &[String], env: &Env, usage: &str) -> Res<()> {
    let a = Args::parse(rest, &[], &[], usage)?;
    let term = one_term(&a, usage)?;
    let mut l = open(env)?;
    l.space_guard = false;
    let res = hc::check(&mut l, env).and_then(|i| close_host(&mut l, env, &i.path, term));
    if let Err(f) = &res {
        let _ = l.write(|tx| {
            if let Some(c) = sdk_conv(tx, term)? {
                event(tx, &c, ACTOR_BANTO, "close-failed", Some(&f.msg))?;
            }
            Ok(())
        });
    }
    res?;
    println!("Closed: the Agent SDK host and terminal of {term}");
    Ok(())
}

/// Whether the socket answers (gives up after [`CONNECT_TIMEOUT`]; a path that does not listen or does not exist is false
/// at once).
fn sock_answers(path: &str) -> bool {
    let (tx, rx) = mpsc::channel();
    let p = path.to_string();
    // connect can wait when the other side's backlog is full, so connect in another thread and cut it by time
    std::thread::spawn(move || {
        let _ = tx.send(UnixStream::connect(&p).is_ok());
    });
    rx.recv_timeout(CONNECT_TIMEOUT).unwrap_or(false)
}

/// Whether terminal `term` has an SDK conversation waiting for its claim (no state; not lost or closed)
/// (`context::live_other_banto`). A conversation whose session_id is `except_sid` does not count (the SessionStart and
/// register that an SDK banto's agent runs before its claim must not read its own conversation as another banto).
pub fn claim_pending(conn: &Connection, term: &str, except_sid: Option<&str>) -> Res<bool> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT 1 FROM convs WHERE term=?1 AND surface='{SURFACE_SDK}' AND state IS NULL
                   AND (?2 IS NULL OR session_id<>?2) LIMIT 1"
            ),
            params![term, except_sid],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// The SDK banto conversation of the agent that ran `bnt banto register` (role banto, surface sdk, not lost or closed).
/// With `sdk_surface` (`BANTO_SURFACE=sdk`), the conversation whose session_id is `sid`; otherwise the one whose terminal
/// name or remembered hc address ([`context::term_addr`]) is `hc` (newest generation first). None when neither (a terminal
/// banto).
pub fn banto_conv_for(
    conn: &Connection,
    sid: Option<&str>,
    hc: Option<&str>,
    sdk_surface: bool,
) -> Res<Option<Conv>> {
    let mut st = conn.prepare(&format!(
        "SELECT {CONV_COLS} FROM convs WHERE role=?1 AND surface='{SURFACE_SDK}' AND {open}
         ORDER BY epoch DESC, state_at DESC",
        open = not_ended_sql()
    ))?;
    let open: Vec<Conv> = st
        .query_map(params![context::Role::Banto.kind()], conv_of)?
        .collect::<Result<_, _>>()?;
    if sdk_surface
        && let Some(sid) = sid
        && let Some(c) = open.iter().find(|c| c.session_id == sid)
    {
        return Ok(Some(c.clone()));
    }
    let Some(hc) = hc else {
        return Ok(None);
    };
    for c in open {
        if c.term == hc || context::term_addr(conn, &c.term)?.as_deref() == Some(hc) {
            return Ok(Some(c));
        }
    }
    Ok(None)
}

/// The result of [`mark_lost_hosts_nowait`].
#[derive(Debug, Default)]
pub struct LostScan {
    /// the session_ids of conversations seen as lost that could not be written because the write lock was held (they read as
    /// lost; the next status writes them)
    pub unwritten: Vec<String>,
}

/// Checks whether hosts went down and makes those conversations lost (for each surface sdk row not lost or closed). No
/// answer on the socket and a dead owner pid give `state='lost'` and events op=lost (why `host-gone`). A row before its
/// claim (no state) is still starting, so it is checked the same way only past the claim grace
/// ([`crate::limits::CLAIM_GRACE_MS`], `BANTO_SDK_CLAIM_GRACE_MS`, `[limits] sdk_claim_grace_ms`), with why
/// `never-claimed` (no row is left for a host that died without ever claiming). Returns the terminal names made lost.
/// Called before delivery (it waits for the write lock; `bnt status` uses [`mark_lost_hosts_nowait`], which does not).
pub fn mark_lost_hosts(l: &mut Ledger, env: &Env) -> Res<Vec<String>> {
    let gone = gone_hosts(l, env)?;
    if gone.is_empty() {
        return Ok(Vec::new());
    }
    l.write(|tx| write_lost(tx, &gone))
}

/// [`mark_lost_hosts`] for `bnt status`: when the write lock is held (after waiting up to
/// [`crate::ledger::TRY_WRITE_WAIT`]), it returns without writing and puts the conversations seen as lost in `unwritten`
/// (so that the lock wait does not eat the UI's 5-second limit for status).
pub fn mark_lost_hosts_nowait(l: &mut Ledger, env: &Env) -> Res<LostScan> {
    let gone = gone_hosts(l, env)?;
    if gone.is_empty() {
        return Ok(LostScan::default());
    }
    match l.try_write(crate::ledger::TRY_WRITE_WAIT, |tx| write_lost(tx, &gone))? {
        Some(_) => Ok(LostScan::default()),
        None => Ok(LostScan {
            unwritten: gone.into_iter().map(|c| c.session_id).collect(),
        }),
    }
}

/// The lost candidates whose host went down. The socket checks (up to one [`CONNECT_TIMEOUT`] each) run in a thread per
/// conversation.
fn gone_hosts(l: &mut Ledger, env: &Env) -> Res<Vec<Conv>> {
    let grace = Config::load(env).sdk_claim_grace_ms(env);
    let before = timefmt::now_ms() - grace;
    let cands = l.read(|tx| {
        let mut st = tx.prepare(&format!(
            "SELECT {CONV_COLS} FROM convs WHERE surface='{SURFACE_SDK}'
               AND ((state IS NOT NULL AND state NOT IN ('{lost}','{closed}'))
                 OR (state IS NULL AND coalesce(state_at, 0) <= ?1))
             ORDER BY term",
            closed = ConvState::Closed,
            lost = ConvState::Lost
        ))?;
        let rows = st
            .query_map(params![before], conv_of)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })?;
    let alive: Vec<bool> = std::thread::scope(|sc| {
        let hs: Vec<_> = cands
            .iter()
            .map(|c| {
                sc.spawn(move || {
                    c.owner_pid.is_some_and(sys::pid_alive)
                        || c.sock.as_deref().is_some_and(sock_answers)
                })
            })
            .collect();
        // when a check thread dies, take it as alive (not lost)
        hs.into_iter().map(|h| h.join().unwrap_or(true)).collect()
    });
    Ok(cands
        .into_iter()
        .zip(alive)
        .filter(|(_, a)| !a)
        .map(|(c, _)| c)
        .collect())
}

/// Writes the gone conversations as lost (rows whose state changed meanwhile are not touched). Returns the terminal names
/// written.
fn write_lost(tx: &Connection, gone: &[Conv]) -> Res<Vec<String>> {
    let mut out = Vec::new();
    for c in gone {
        // rows whose state changed meanwhile (claimed again, closed) are not touched
        let now: Option<(i64, Option<ConvState>)> = tx
            .query_row(
                "SELECT epoch, state FROM convs WHERE session_id=?1",
                params![c.session_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if now != Some((c.epoch, c.state)) {
            continue;
        }
        let why = if c.state.is_none() {
            Lost::NeverClaimed
        } else {
            Lost::HostGone
        };
        transition::lose(tx, c, why)?;
        out.push(c.term.clone());
    }
    Ok(out)
}

/// The convs of `status --json` (only the job's rows when given). A row whose session_id is in `lost` shows state lost
/// ([`LostScan::unwritten`]: lost that could not be written).
pub fn convs_json(conn: &Connection, only: Option<&str>, lost: &[String]) -> Res<Value> {
    let mut st = conn.prepare(&format!(
        "SELECT {CONV_COLS} FROM convs WHERE ?1 IS NULL OR job=?1 ORDER BY term, epoch"
    ))?;
    let rows = st
        .query_map(params![only], conv_of)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // the hold during a replacement (on that terminal's row; not past until)
    let hold = read_hold(conn)?.filter(|h| hold_until(h) > timefmt::now_ms());
    Ok(Value::Array(
        rows.into_iter()
            .map(|c| {
                let h = hold
                    .as_ref()
                    .filter(|h| h["term"] == c.term.as_str())
                    .map(hold_shape);
                json!({
                    "term": c.term,
                    "role": c.role,
                    "job": c.job,
                    "session_id": c.session_id,
                    "surface": c.surface,
                    "sock": c.sock,
                    "state": if lost.contains(&c.session_id) { Some(ConvState::Lost) } else { c.state },
                    "pending": c.pending,
                    "epoch": c.epoch,
                    "cwd": c.cwd,
                    "cc_version": c.cc_version,
                    "hold": h,
                })
            })
            .collect(),
    ))
}

fn usage() -> String {
    format!(
        "{BIN} {cmd} claim <terminal> --epoch N --pid <pid> --cc-version <version> | {BIN} {cmd} state <terminal> {} [--pending n] [--why <word>] [--epoch N] | {BIN} {cmd} closed <terminal> | {BIN} {cmd} relaunch <terminal> --epoch N | {BIN} {cmd} tick <terminal> --epoch N | {BIN} {cmd} close <terminal>",
        HostState::ALL
            .iter()
            .map(|s| s.conv().as_str())
            .collect::<Vec<_>>()
            .join("|"),
        cmd = names::SDK_CMD
    )
}

/// `bnt sdk …` (the host runs it).
pub fn cmd_sdk(rest: &[String], env: &Env) -> Res<()> {
    let usage = usage();
    let Some((sub, rest)) = rest.split_first() else {
        return Err(Fail::usage(
            format!(
                "after {}, give claim, state, closed, relaunch, tick or close",
                names::SDK_CMD
            ),
            usage,
        ));
    };
    match sub.as_str() {
        "claim" => cmd_claim(rest, env, &usage),
        "state" => cmd_state(rest, env, &usage),
        "closed" => cmd_closed(rest, env, &usage),
        "close" => cmd_close(rest, env, &usage),
        "relaunch" => cmd_relaunch(rest, env, &usage),
        "tick" => cmd_tick(rest, env, &usage),
        other => Err(Fail::usage(
            format!("unknown {} subcommand: {other}", names::SDK_CMD),
            usage,
        )),
    }
}

fn one_term<'a>(a: &'a Args, usage: &str) -> Res<&'a str> {
    match a.pos.as_slice() {
        [t] => Ok(t.as_str()),
        _ => Err(Fail::usage("give one terminal name", usage.to_string())),
    }
}

fn need<'a>(a: &'a Args, k: &str, usage: &str) -> Res<&'a str> {
    a.val(k)
        .ok_or_else(|| Fail::usage(format!("--{k} is required"), usage.to_string()))
}

fn num<T: std::str::FromStr>(a: &Args, k: &str, usage: &str) -> Res<T> {
    let v = need(a, k, usage)?;
    v.parse()
        .map_err(|_| Fail::usage(format!("--{k} is not an integer: {v}"), usage.to_string()))
}

fn cmd_claim(rest: &[String], env: &Env, usage: &str) -> Res<()> {
    let a = Args::parse(rest, &["epoch", "pid", "cc-version"], &[], usage)?;
    let term = one_term(&a, usage)?;
    let epoch: i64 = num(&a, "epoch", usage)?;
    let pid: u32 = num(&a, "pid", usage)?;
    let ver = need(&a, "cc-version", usage)?;
    let mut l = open(env)?;
    // like the banto's register, pass even with low free space (otherwise the host could not hold the agent; it writes only a
    // few rows)
    l.space_guard = false;
    let c = l.write(|tx| {
        let c = must_sdk_conv(tx, term)?;
        if c.epoch != epoch {
            return Err(Fail::new(
                Code::Already,
                format!(
                    "the conversation of terminal {term} is at epoch {}; --epoch {epoch} is old (another host holds it)",
                    c.epoch
                ),
                "this host stops its agent and exits",
            ));
        }
        tx.execute(
            "UPDATE convs SET owner_pid=?2, cc_version=?3 WHERE session_id=?1",
            params![c.session_id, pid, ver],
        )?;
        // make the terminal row first (so that the claim can write the same word into terms.status)
        if c.role == context::Role::Banto.kind() {
            context::register_banto(tx, term, Some(&c.session_id), Some(pid), false)?;
            // HC_TERMINAL_ID in the host's env is the hc address (the agent inherits the same value). Remember it, so that the role
            // check knows the banto by the address too
            context::set_term_addr(tx, term, env.get(crate::env::HC_TERMINAL_VAR))?;
        }
        transition::claim(tx, &c)?;
        Ok(c)
    })?;
    // no delivery inside the claim (the host passes no words until the claim returns, so waiting for input_passed would
    // block). After the claim the host reports idle with `sdk state`, and after_idle delivers then
    println!(
        "This host holds the conversation of terminal {term} (epoch {}, {})",
        c.epoch, c.session_id
    );
    Ok(())
}

fn cmd_state(rest: &[String], env: &Env, usage: &str) -> Res<()> {
    let a = Args::parse(rest, &["pending", "why", "epoch"], &[], usage)?;
    let (term, word) = match a.pos.as_slice() {
        [t, s] => (t.as_str(), s.as_str()),
        _ => {
            return Err(Fail::usage(
                "give one terminal name and one state word",
                usage.to_string(),
            ));
        }
    };
    let Some(state) = HostState::parse(word) else {
        return Err(Fail::usage(
            format!("unknown state: {word}"),
            usage.to_string(),
        ));
    };
    let pending: Option<i64> = match a.val("pending") {
        None => None,
        Some(_) => Some(num(&a, "pending", usage)?),
    };
    let why = a.val("why");
    let epoch: Option<i64> = match a.val("epoch") {
        None => None,
        Some(_) => Some(num(&a, "epoch", usage)?),
    };
    let mut l = open(env)?;
    l.space_guard = false;
    let wrote = l.write(|tx| {
        let c = must_sdk_conv(tx, term)?;
        // a closed conversation stays closed (the lost the host writes when the agent ends does not overwrite it)
        if c.state == Some(ConvState::Closed) {
            return Ok(false);
        }
        // a host of an old generation (a rerun of a restart and the like) does not rewrite the new generation's row and
        // terms.status
        if epoch.is_some_and(|e| e != c.epoch) {
            return Ok(false);
        }
        match state {
            HostState::Open(o) => transition::set(tx, &c, o, pending)?,
            HostState::Lost => transition::lose(tx, &c, Lost::Host { why, pending })?,
        }
        Ok(true)
    })?;
    if !wrote {
        println!(
            "The conversation of terminal {term} is closed or at another epoch; state not written"
        );
        return Ok(());
    }
    if state == HostState::Open(Open::Idle) {
        after_idle(&mut l, env, term)?;
    }
    println!("State of terminal {term}: {}", state.conv());
    Ok(())
}

/// `bnt sdk tick <terminal> --epoch N` (the banto's host, on its timer while idle): one wake ([`tick_wake`]: the
/// unread messages not delivered yet, else the rewake for answered asks not relayed, else the stale notice, else the held jobs' PRs), else the free-slot wake
/// ([`queue_wake`]). Before that it hands the messages of a killed wait to a redelivery child
/// ([`deliver::hand_back_lost_waits`]). It never writes the state. A closed or lost conversation, or another epoch, does nothing.
fn cmd_tick(rest: &[String], env: &Env, usage: &str) -> Res<()> {
    let a = Args::parse(rest, &["epoch"], &[], usage)?;
    let term = one_term(&a, usage)?;
    let epoch: i64 = num(&a, "epoch", usage)?;
    let mut l = open(env)?;
    l.space_guard = false;
    let c = l.read(|tx| must_sdk_conv(tx, term))?;
    if c.state.is_some_and(ConvState::ended) || c.epoch != epoch {
        println!(
            "The conversation of terminal {term} is closed, lost or at another epoch; no tick"
        );
        return Ok(());
    }
    // the messages of a wait that was killed go back and out at once (the same look as the terminal watcher's; a child
    // delivers them, so the tick's one input stays the banto's)
    let lost = deliver::hand_back_lost_waits(&mut l, timefmt::now_ms(), deliver::minute_ms(env))?;
    deliver::spawn_redeliver(env, &lost, 0)?;
    // the permission prompts whose hook was killed before it told; that notice is the tick's one input, so
    // each tick tells of one terminal, and the next tick of the next one
    let hc_path = hc::hc_path(env).ok();
    if crate::permnotice::sweep(
        &mut l,
        env,
        hc_path.as_deref(),
        crate::permnotice::Most::One,
    )
    .unwrap_or(false)
    {
        println!("Told of a permission prompt");
        return Ok(());
    }
    // One input per tick (`wake::Surface::Sdk`): the unread messages come first, then the rewake for an answer the user
    // is waiting on, the free-slot wake last
    let d = match tick_wake(&mut l, env, term)? {
        Some(d) => Some(d),
        None => queue_wake(&mut l, env, term)?,
    };
    match d {
        Some(d) => println!("{}", d.line()),
        None => println!("No wake"),
    }
    Ok(())
}

/// The tick's wake for the idle SDK banto: the first reason due of the unread messages, the rewake, the stale notice, the held jobs' PRs and
/// the alarms (`wake::due` with `wake::Surface::Sdk`; the held turn spawns the PR reader `bnt hook held-pr` and judges
/// only what the ledger already has). None when `term` is not the registered SDK banto or none is due. It holds the
/// banto's delivery lock, reads the reason again inside it (another tick may have just marked it; when it is no longer
/// due, the next reason gets its turn), and writes the reason's mark (`wake::mark`) only when the text is posted.
/// While the banto has the usage-limit mark it gives `Delivery::Limited` and marks nothing.
///
/// The unread messages go through [`deliver::redeliver`], which does all of this itself and records each attempt. Only
/// the usage limit is looked at before it, so that a hold of hours does not add a row every minute.
fn tick_wake(l: &mut Ledger, env: &Env, term: &str) -> Res<Option<Delivery>> {
    let Some(c) = l.read(|tx| crate::ask::banto_sdk_conv(tx))? else {
        return Ok(None);
    };
    if c.term != term {
        return Ok(None);
    }
    let now = timefmt::now_ms();
    let mut tried: Option<WakeReason> = None;
    let r = loop {
        let Some(r) = wake::due(
            l,
            env,
            now,
            wake::Surface::Sdk {
                after: tried.as_ref(),
            },
        )?
        .into_iter()
        .next() else {
            return Ok(None);
        };
        dev_hold(env);
        if let WakeReason::Unread(u) = &r {
            if l.read(|tx| crate::alarm::is_limited(tx, &context::Role::Banto, None))? {
                return Ok(Some(Delivery::Limited { term: c.term }));
            }
            let ids: Vec<i64> = u.wakers.iter().map(|(id, _)| *id).collect();
            match deliver::redeliver(l, env, &ids)?.pop() {
                // read or delivered meanwhile, or the registration is this conversation's hc address, which gets no
                // messages (`context::banto_unreachable`): the next reason gets its turn
                None | Some(Delivery::AlreadyDone { .. } | Delivery::ToBanto) => {
                    tried = Some(r);
                    continue;
                }
                Some(d) => return Ok(Some(d)),
            }
        }
        let Some(lock) = deliver::try_deliver_lock(&l.root, term)? else {
            return Ok(Some(Delivery::Busy { term: c.term }));
        };
        if let Some(d) = prompt_first(l, &c)? {
            return Ok(Some(d));
        }
        if let Some(again) = wake::again(l, env, now, &r)? {
            break (again, lock);
        }
        // no longer due inside the lock: the next reason gets its turn, outside the lock again
        drop(lock);
        tried = Some(r);
    };
    let (r, _lock) = r;
    // a banto stopped on its usage limit is not woken: the reason is not marked, so it is still due at the tick after
    // its next normal turn
    if l.read(|tx| crate::alarm::is_limited(tx, &context::Role::Banto, None))? {
        return Ok(Some(Delivery::Limited { term: c.term }));
    }
    let (text, what) = match &r {
        // marked like every wake text passed as input (the stale and held-PR lines are marked where they are built)
        WakeReason::Rewake(w) => (deliver::marked(&w.text), ("rewake", join_ids(&w.asks))),
        WakeReason::Stale(st) => {
            let ids: Vec<i64> = st.message.iter().map(|p| p.id).collect();
            (st.lines.join("\n"), ("stale", join_ids(&ids)))
        }
        WakeReason::HeldPr(h) => {
            let jobs: Vec<&str> = h.items.iter().map(|(j, _)| j.as_str()).collect();
            (h.lines.join("\n"), ("held-pr", jobs.join("-")))
        }
        WakeReason::Alarm(a) => (a.lines.join("\n"), ("alarm", a.keys.len().to_string())),
        WakeReason::Backlog(b) => {
            let ids: Vec<i64> = b.items.iter().map(|(id, _)| *id).collect();
            (b.lines.join("\n"), ("backlog", join_ids(&ids)))
        }
        WakeReason::QueueEnded(q) => {
            let ids: Vec<i64> = q.items.iter().map(|(id, _)| *id).collect();
            (q.lines.join("\n"), ("queue-hold-ended", join_ids(&ids)))
        }
        // the unread messages went out above; `wake::due` gives neither of the others for the SDK tick (the free slot
        // comes from queue_wake, and the kick is the terminal watcher's)
        WakeReason::Unread(_) | WakeReason::Queue(_) | WakeReason::Kick { .. } => return Ok(None),
    };
    let input_id = format!("{BIN}-{}-{}-{now}", what.0, what.1);
    let d = pass_text(l, env, &c, &text, &input_id, false)?;
    if matches!(d, Delivery::Posted { .. }) {
        l.write_quiet(|tx| wake::mark(tx, &r, now, ACTOR_HOST))?;
    }
    Ok(Some(d))
}

/// The test door between the tick's judgment and its lock ([`names::DEV_TICK_HOLD`]; only with `BANTO_DEV=1`). Waits
/// at most 10 s.
fn dev_hold(env: &Env) {
    if let Some(hold) = env
        .banto(names::DEV_TICK_HOLD)
        .filter(|_| env.dev_enabled())
    {
        sys::dev_hold(Path::new(&hold));
    }
}

/// The IDs joined by `-` (for an input_id).
fn join_ids(ids: &[i64]) -> String {
    let v: Vec<String> = ids.iter().map(i64::to_string).collect();
    v.join("-")
}

fn cmd_closed(rest: &[String], env: &Env, usage: &str) -> Res<()> {
    let a = Args::parse(rest, &[], &[], usage)?;
    let term = one_term(&a, usage)?;
    let mut l = open(env)?;
    l.space_guard = false;
    l.write(|tx| {
        let c = must_sdk_conv(tx, term)?;
        transition::close(tx, &c, Close::Host)
    })?;
    println!("Closed the conversation of terminal {term}");
    Ok(())
}

/// How the body of a response is framed.
#[derive(Debug, Clone, Copy)]
enum Framing {
    Chunked,
    Len(usize),
    /// until the connection closes
    Close,
}

/// The body of a response (only the content, whether chunked, content-length or until close).
struct Body {
    r: BufReader<UnixStream>,
    framing: Framing,
    /// what is left of the current chunk (chunked) or of content-length
    left: usize,
    done: bool,
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        match self.framing {
            Framing::Close => self.r.read(buf),
            Framing::Len(_) => {
                if self.left == 0 {
                    return Ok(0);
                }
                let k = buf.len().min(self.left);
                let n = self.r.read(&mut buf[..k])?;
                self.left -= n;
                Ok(n)
            }
            Framing::Chunked => {
                if self.left == 0 {
                    let mut line = String::new();
                    if self.r.read_line(&mut line)? == 0 {
                        self.done = true;
                        return Ok(0);
                    }
                    let size = line.trim().split(';').next().unwrap_or("").trim();
                    let size = usize::from_str_radix(size, 16).map_err(|_| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("cannot read the chunk length: {}", line.trim()),
                        )
                    })?;
                    if size == 0 {
                        self.done = true;
                        return Ok(0);
                    }
                    self.left = size;
                }
                let k = buf.len().min(self.left);
                let n = self.r.read(&mut buf[..k])?;
                if n == 0 {
                    self.done = true;
                    return Ok(0);
                }
                self.left -= n;
                if self.left == 0 {
                    // the CRLF after a chunk
                    let mut crlf = String::new();
                    self.r.read_line(&mut crlf)?;
                }
                Ok(n)
            }
        }
    }
}

/// A response (the status code and the body reader; `ctl` changes the read timeout).
struct Resp {
    status: u16,
    body: BufReader<Body>,
    ctl: UnixStream,
}

/// Connects to the socket (like [`sock_answers`], in another thread, cut by time).
fn connect(path: &Path, timeout: Duration) -> std::io::Result<UnixStream> {
    let (tx, rx) = mpsc::channel();
    let p = path.to_path_buf();
    std::thread::spawn(move || {
        let _ = tx.send(UnixStream::connect(&p));
    });
    rx.recv_timeout(timeout).unwrap_or_else(|_| {
        Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "cannot connect to the socket (timed out)",
        ))
    })
}

/// One request (`Connection: close`); the body is JSON.
fn request(
    sock: &Path,
    method: &str,
    target: &str,
    body: Option<&Value>,
    timeout: Duration,
) -> std::io::Result<Resp> {
    let mut s = connect(sock, timeout)?;
    // macOS refuses with EINVAL to set options on a socket the other side closed; then reads and writes return at once, so
    // ignore it
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    let payload = body.map(|v| v.to_string()).unwrap_or_default();
    let mut head = format!("{method} {target} HTTP/1.1\r\nHost: {BIN}\r\nConnection: close\r\n");
    if body.is_some() {
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    head.push_str("\r\n");
    // the head and the body in one write
    s.write_all(format!("{head}{payload}").as_bytes())?;
    let ctl = s.try_clone()?;
    let mut r = BufReader::new(s);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let status: u16 = line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("not an HTTP response: {}", line.trim()),
            )
        })?;
    let mut framing = Framing::Close;
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 || h.trim().is_empty() {
            break;
        }
        let Some((k, v)) = h.split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase());
        if k == "transfer-encoding" && v.contains("chunked") {
            framing = Framing::Chunked;
        } else if k == "content-length"
            && !matches!(framing, Framing::Chunked)
            && let Ok(n) = v.parse()
        {
            framing = Framing::Len(n);
        }
    }
    let left = match framing {
        Framing::Len(n) => n,
        _ => 0,
    };
    Ok(Resp {
        status,
        body: BufReader::new(Body {
            r,
            framing,
            left,
            done: false,
        }),
        ctl,
    })
}

/// What the host's `GET /state` says about its current turn (`bnt ask --conv`): its session and the uuids of the turn's
/// top-level assistant message (`turn.assistant_uuid`) and of the last one with text (`turn.text_uuid`). A key the host
/// does not send is None.
pub struct HostTurn {
    pub session_id: Option<String>,
    pub text_uuid: Option<String>,
    pub assistant_uuid: Option<String>,
}

/// Reads [`HostTurn`] from the conversation's host; None when the host does not answer within `timeout` or answers other
/// than 200.
pub fn host_turn(root: &Path, c: &Conv, timeout: Duration) -> Option<HostTurn> {
    let sock = c
        .sock
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| sock_path(root, &c.term));
    let (code, st) = request(&sock, "GET", "/state", None, timeout)
        .and_then(json_of)
        .ok()?;
    if code != 200 {
        return None;
    }
    let s = |v: &Value| v.as_str().map(str::to_string);
    Some(HostTurn {
        session_id: s(&st["session_id"]),
        text_uuid: s(&st["turn"]["text_uuid"]),
        assistant_uuid: s(&st["turn"]["assistant_uuid"]),
    })
}

/// Reads the body as JSON.
fn json_of(mut r: Resp) -> std::io::Result<(u16, Value)> {
    let mut b = Vec::new();
    r.body.read_to_end(&mut b)?;
    let v = serde_json::from_slice(&b).unwrap_or(Value::Null);
    Ok((r.status, v))
}

/// What the host's event stream showed about an input that `POST /input` took.
enum Passing {
    /// `input_passed` of that input_id showed
    Passed,
    /// the stream closed without it (the host is closing; the input goes to the unprocessed of its close)
    Closed,
    /// not within the limit: the host still holds it in its queue and passes it at its next idle
    Kept,
}

/// Whether a read error is the end of the time limit (a read timeout is `WouldBlock` or `TimedOut` by platform).
fn is_timeout(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

/// Reads `GET /events?after=<after>` (a stream) until `input_passed` of that input_id shows, the stream closes, or
/// `deadline` passes.
fn wait_passed(
    sock: &Path,
    after: i64,
    input_id: &str,
    deadline: Instant,
) -> std::io::Result<Passing> {
    let left = || deadline.saturating_duration_since(Instant::now());
    let mut r = match request(
        sock,
        "GET",
        &format!("/events?after={after}"),
        None,
        left().max(Duration::from_millis(1)),
    ) {
        Ok(r) => r,
        Err(e) if is_timeout(&e) => return Ok(Passing::Kept),
        Err(e) => return Err(e),
    };
    if r.status != 200 {
        return Ok(Passing::Closed);
    }
    loop {
        let rest = left();
        if rest.is_zero() {
            return Ok(Passing::Kept);
        }
        // after the other side closed, EINVAL (the read returns what is left and ends at once)
        let _ = r.ctl.set_read_timeout(Some(rest));
        let mut line = String::new();
        match r.body.read_line(&mut line) {
            Ok(0) => return Ok(Passing::Closed),
            Ok(_) => {}
            Err(e) if is_timeout(&e) => return Ok(Passing::Kept),
            Err(e) => return Err(e),
        }
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if v["event"] == "input_passed" && v["input_id"] == input_id {
            return Ok(Passing::Passed);
        }
    }
}

pub(crate) fn pass_timeout(env: &Env) -> Duration {
    Duration::from_millis(
        env.banto("SDK_PASS_MS")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(PASS_TIMEOUT_MS),
    )
}

/// Delivery to an SDK host ([`deliver::deliver_to`] calls it when the target terminal has a surface sdk conversation; the
/// caller holds the per-recipient lock).
///
/// 1. Marks hosts that went down as lost ([`mark_lost_hosts`]), then reads the row again. lost and closed are not sent
///    (gone); before the claim it is deferred ([`after_idle`] delivers at the idle after the claim); blocked or
///    pending>0 is not sent (blocked)
/// 2. `GET /state`: waiting for a permission is blocked; idle with a non-empty queue is working (delivered when the host
///    reports idle)
/// 3. `POST /input {text, input_id}`. 409 (after close) is gone
/// 4. When `input_passed` of that input_id shows in `GET /events?after=<last_seq of state>`, it is delivered. Closing
///    without it, or a timeout, is deferred (it stays undelivered and is delivered again at the next idle; for the banto also at
///    the next tick)
pub fn deliver(
    l: &mut Ledger,
    env: &Env,
    c: &Conv,
    messages: &[(i64, crate::message::MessageKind)],
) -> Res<Delivery> {
    if let Some(d) = prompt_first(l, c)? {
        return Ok(d);
    }
    let ids: Vec<String> = messages.iter().map(|(id, _)| id.to_string()).collect();
    let input_id = format!("{BIN}-message-{}-{}", ids.join("-"), timefmt::now_ms());
    pass_text(l, env, c, &deliver::wake_text(messages), &input_id, false)
}

/// A conversation that has not got its start text gets no messages or wake texts first, whatever the delivery path (the
/// start text is passed by [`pass_first_prompt`] at the idle after the claim, and messages at the idle after that). Some
/// when it passes nothing.
fn prompt_first(l: &mut Ledger, c: &Conv) -> Res<Option<Delivery>> {
    let key = prompt_key(&c.session_id);
    let waiting = l.read(|tx| ledger::meta_has(tx, &key))?;
    Ok(waiting.then(|| {
        Delivery::Deferred(format!(
            "the launch prompt has not reached {} yet (passed on the idle after the launch prompt)",
            c.term
        ))
    }))
}

/// Wakes the SDK banto for answered ledger asks (from [`deliver::wake_ask`] and [`after_idle`]; the caller holds the
/// recipient's lock). None when there is no ask to wake for. Only for `Posted` it writes `woke_at` and `woke_session`;
/// working, waiting for a permission or deferred write nothing (a later idle's [`after_idle`] picks them up).
pub(crate) fn pass_asks(
    l: &mut Ledger,
    env: &Env,
    c: &Conv,
    only: Option<i64>,
) -> Res<Option<Delivery>> {
    let asks = l.read(|tx| crate::ask::to_wake(tx, &c.session_id, only))?;
    if asks.is_empty() {
        return Ok(None);
    }
    if let Some(d) = prompt_first(l, c)? {
        return Ok(Some(d));
    }
    let ids: Vec<i64> = asks.iter().map(|a| a.id).collect();
    let joined: Vec<String> = ids.iter().map(i64::to_string).collect();
    let input_id = format!(
        "{BIN}-{}-{}-{}",
        names::ASK_CMD,
        joined.join("-"),
        timefmt::now_ms()
    );
    let d = pass_text(l, env, c, &crate::ask::wake_text(&asks), &input_id, false)?;
    if matches!(d, Delivery::Posted { .. }) {
        l.write_quiet(|tx| {
            crate::ask::transition::woke(tx, &ids, &c.session_id, timefmt::now_ms())
        })?;
    }
    Ok(Some(d))
}

/// Passes one text to the host (steps 1 to 4 of [`deliver`]; the wake texts of messages and the lead's start text go
/// through this too). With `through_hold`, the body gets `"through_hold": true` (start texts and carried words that bnt
/// itself passes go through the replacement hold).
fn pass_text(
    l: &mut Ledger,
    env: &Env,
    c: &Conv,
    text: &str,
    input_id: &str,
    through_hold: bool,
) -> Res<Delivery> {
    let term = c.term.clone();
    if let Err(f) = mark_lost_hosts(l, env) {
        eprintln!("{BIN}: Warning: failed to check hosts for lost: {}", f.msg);
    }
    let Some(c) = l.read(|tx| conv_by_sid(tx, &c.session_id))? else {
        return Ok(Delivery::Gone { term: Some(term) });
    };
    // a conversation waiting for a replacement gets nothing (it passes at the idle of the new conversation after the
    // replacement)
    if l.read(|tx| relaunch_due(tx, &term))?
        .is_some_and(|d| d.session_id == c.session_id)
    {
        return Ok(Delivery::Deferred(format!(
            "the banto of {term} waits for the handoff (passed on the new conversation's idle)"
        )));
    }
    match c.state {
        Some(ConvState::Lost | ConvState::Closed) => {
            return Ok(Delivery::Gone { term: Some(term) });
        }
        None => {
            return Ok(Delivery::Deferred(format!(
                "the host of {term} has not claimed yet (passed on the idle after claim)"
            )));
        }
        Some(ConvState::Blocked) => return Ok(Delivery::Blocked { term }),
        _ if c.pending > 0 => return Ok(Delivery::Blocked { term }),
        // do not send while working (the Stop hook passes it at the end of the turn, and after_idle delivers when the host
        // reports idle)
        Some(ConvState::Working) => return Ok(Delivery::Working { term }),
        _ => {}
    }
    let sock = c
        .sock
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| sock_path(&l.root, &term));
    let timeout = pass_timeout(env);
    let deadline = Instant::now() + timeout;
    let (code, st) = match request(&sock, "GET", "/state", None, timeout).and_then(json_of) {
        Ok(x) => x,
        Err(e) => {
            return Ok(Delivery::Deferred(format!(
                "the socket of the {term} host does not answer: {e}"
            )));
        }
    };
    if code != 200 {
        return Ok(Delivery::Deferred(format!(
            "GET /state of the {term} host returned {code}"
        )));
    }
    if st["pending"].as_array().is_some_and(|a| !a.is_empty()) {
        return Ok(Delivery::Blocked { term });
    }
    // An idle host that holds its queue after a usage limit (`limit_hold`) is ready too: the post releases the hold, and
    // the held inputs pass before it. Without this, a host whose limit mark is missing would look busy forever.
    let queued = st["queued"].as_i64().unwrap_or(0);
    let limit_hold = st["limit_hold"].as_bool() == Some(true);
    match st["state"].as_str().and_then(ConvState::parse) {
        Some(ConvState::Lost | ConvState::Closed) => {
            return Ok(Delivery::Gone { term: Some(term) });
        }
        Some(ConvState::Idle) if queued == 0 || limit_hold => {}
        _ => return Ok(Delivery::Working { term }),
    }
    let after = st["last_seq"].as_i64().unwrap_or(0);
    let mut body = json!({"text": text, "input_id": input_id});
    if through_hold {
        body["through_hold"] = json!(true);
    }
    let left = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1));
    match request(&sock, "POST", "/input", Some(&body), left).and_then(json_of) {
        Ok((200..=299, _)) => {}
        // a 409 with a reason (the replacement hold) is deferred (passed at an idle after the hold is released); other 409s mean
        // after close
        Ok((409, v)) if v["reason"].is_string() => {
            return Ok(Delivery::Deferred(format!(
                "the {term} host is on hold ({}; passed on the idle after release)",
                v["reason"].as_str().unwrap_or_default()
            )));
        }
        Ok((409, _)) => return Ok(Delivery::Gone { term: Some(term) }),
        Ok((code, v)) => {
            return Ok(Delivery::Deferred(format!(
                "the {term} host refused POST /input with {code}: {}",
                v["error"].as_str().unwrap_or("")
            )));
        }
        Err(e) => {
            return Ok(Delivery::Deferred(format!(
                "cannot POST /input to the {term} host: {e}"
            )));
        }
    }
    // Behind held inputs, it passes only after their turns: it is in the queue, so it is delivered without a wait.
    if queued > 0 {
        return Ok(Delivery::Posted { term });
    }
    // A host that took it but did not pass it within the limit still holds it in its queue and passes it at its next idle
    // (it was idle with an empty queue before the POST); it is delivered, so the next idle does not post it again
    Ok(match wait_passed(&sock, after, input_id, deadline) {
        Ok(Passing::Passed | Passing::Kept) => Delivery::Posted { term },
        Ok(Passing::Closed) => Delivery::Deferred(format!(
            "the {term} host closed before input_passed (passed again on the next idle)"
        )),
        Err(e) => Delivery::Deferred(format!(
            "cannot wait for input_passed from the {term} host: {e} (passed again on the next idle)"
        )),
    })
}

// ---- bnt banto start --sdk ------------------------------------------------------------------------------

/// A UUID v4 (from /dev/urandom; no new dependency).
pub fn new_uuid() -> Res<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

/// The absolute path of the host's entry (`BANTO_SDK_HOST_BIN`, else `$HOME/.local/share/banto/sdk-host/bin/bnt-sdk-host`).
/// exit 13 when missing.
pub fn host_bin(env: &Env) -> Res<PathBuf> {
    let var = names::env_var("SDK_HOST_BIN");
    let p = match env.banto("SDK_HOST_BIN") {
        Some(p) => {
            let p = PathBuf::from(p);
            if !p.is_absolute() {
                return Err(Fail::usage(
                    format!("{var} is not an absolute path"),
                    format!("set {var} to an absolute path"),
                ));
            }
            p
        }
        None => env.home()?.join(names::SDK_HOST_REL),
    };
    if p.is_file() {
        return Ok(p);
    }
    Err(Fail::new(
        Code::External,
        format!("no Agent SDK host: {}", p.display()),
        format!(
            "install it with bnt self install (a version with sdk-host/); in tests, a fake in {var}"
        ),
    ))
}

/// The banto's cwd: the config (`BANTO_CWD`, else `[banto] cwd`), else the banto home, created or refreshed first
/// (`handoff::home::ensure`). One function for every path that wakes the banto's agent (start --sdk, --take-over, the
/// handoff relaunch); not an absolute existing directory is a usage error.
fn banto_cwd(env: &Env, cfg: &Config) -> Res<PathBuf> {
    let cwd = match cfg.banto_cwd(env) {
        Some(p) => p,
        None => {
            let m = crate::handoff::home::ensure(env)?;
            crate::handoff::home::print_made(&m);
            m.dir
        }
    };
    if !cwd.is_absolute() || !cwd.is_dir() {
        return Err(Fail::usage(
            format!("the banto cwd is not a directory: {}", cwd.display()),
            format!(
                "set {} or [banto] cwd in config.toml to the absolute path of an existing directory",
                names::env_var("CWD")
            ),
        ));
    }
    Ok(cwd)
}

/// The `hc run` arguments that start the host.
#[allow(clippy::too_many_arguments)]
fn host_run_args(
    env: &Env,
    root: &Path,
    term: &str,
    cwd: &Path,
    sid: &str,
    epoch: i64,
    herdr: Option<&launch::HerdrTab>,
    host: &Path,
    (agent, agent_bin): (AgentKind, &Path),
    hold: Option<&(String, i64)>,
) -> Res<Vec<String>> {
    let home = env.home()?;
    let mut labels: Vec<(String, String)> = vec![(
        names::label("role"),
        context::Role::Banto.kind().to_string(),
    )];
    if let Some(h) = herdr {
        labels.push((names::HERDR_SPACE_LABEL.to_string(), h.space.clone()));
        labels.push((names::HERDR_TAB_LABEL.to_string(), h.tab.clone()));
    }
    let bin = env
        .banto("BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(names::BIN_LINK_REL));
    let mut a = hc::run_args(term, cwd, &labels, crate::shell::launch_head(env));
    a.extend([
        "env".into(),
        format!("{}={SURFACE_SDK}", names::env_var(names::SURFACE)),
        format!("{}={}", names::env_var("BIN"), bin.display()),
        format!("{}={}", names::env_var(names::ROOT), root.display()),
    ]);
    // the hc override (tests, development) goes to the child too. The personal config gets the parent's result (a path or
    // none)
    if let Some(v) = env.banto("HC_BIN") {
        a.push(format!("{}={v}", names::env_var("HC_BIN")));
    }
    a.push(format!(
        "{}={}",
        names::env_var(names::CONFIG),
        crate::config::value_for_child(env)
    ));
    // stop the built-in nudge (the host's buildEnv adds it too, but the start environment also gets it; the same value as
    // for role terminals)
    a.extend(crate::agent::host_env(agent, env));
    a.extend([
        host.display().to_string(),
        "--term".into(),
        term.into(),
        "--role".into(),
        context::Role::Banto.kind().to_string(),
        "--epoch".into(),
        epoch.to_string(),
        "--cwd".into(),
        cwd.display().to_string(),
        "--session-id".into(),
        sid.into(),
    ]);
    // the subscription kinds allowed (not passed when empty; then the host only checks that subscriptionType is not empty)
    let subs = Config::load(env).banto_subscriptions(env);
    if !subs.is_empty() {
        a.extend([names::SDK_HOST_SUBSCRIPTIONS_ARG.into(), subs.join(",")]);
    }
    // The tick period (one source: `hook::tick_ms`; the host has no default of its own)
    a.extend([
        names::SDK_HOST_TICK_ARG.into(),
        crate::hook::tick_ms(env).to_string(),
    ]);
    if let Some((reason, ms)) = hold
        && *ms > 0
    {
        a.extend([
            names::SDK_HOST_HOLD_ARG.into(),
            reason.clone(),
            names::SDK_HOST_HOLD_TTL_ARG.into(),
            ms.to_string(),
        ]);
    }
    a.extend(["--".into(), agent_bin.display().to_string()]);
    a.extend(crate::agent::banto_args(agent, env)?);
    Ok(a)
}

/// The `hc run` arguments that start a lead's host (the host goes between [`launch::hc_run_head`] and
/// [`crate::agent::role_args`], the same as a terminal lead). With resume, `--resume <session_id>` (reopen continues the
/// conversation); otherwise `--session-id`.
fn lead_host_args(
    env: &Env,
    root: &Path,
    la: &launch::Launch,
    sid: &str,
    epoch: i64,
    resume: bool,
) -> Res<Vec<String>> {
    let agent_bin = crate::agent::sdk_bin(la.agent, env)?;
    let host = host_bin(env)?;
    let mut a = launch::hc_run_head(env, la);
    let home = env.home()?;
    let bin = env
        .banto("BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(names::BIN_LINK_REL));
    a.extend([
        format!("{}={SURFACE_SDK}", names::env_var(names::SURFACE)),
        format!("{}={}", names::env_var("BIN"), bin.display()),
        format!("{}={}", names::env_var(names::ROOT), root.display()),
        host.display().to_string(),
        "--term".into(),
        la.term.clone(),
        "--role".into(),
        la.role.kind().to_string(),
        "--epoch".into(),
        epoch.to_string(),
        "--cwd".into(),
        la.cwd.display().to_string(),
        if resume { "--resume" } else { "--session-id" }.into(),
        sid.into(),
    ]);
    let subs = Config::load(env).banto_subscriptions(env);
    if !subs.is_empty() {
        a.extend([names::SDK_HOST_SUBSCRIPTIONS_ARG.into(), subs.join(",")]);
    }
    a.extend(["--".into(), agent_bin.display().to_string()]);
    a.extend(crate::agent::role_args(la.agent, env, la)?);
    Ok(a)
}

/// Starts the lead of a surface sdk job in an Agent SDK host (`bnt start --surface sdk`). The same name, labels, role
/// variables (with the bind) and agent arguments (hooks, tool limits, MCP, extra folders) as a terminal lead come from
/// [`launch::hc_run_head`] and [`crate::agent::role_args`], with the host put before claude. It makes a convs row with role
/// lead and the job, and puts the start text in meta, to be passed at the idle after the claim ([`pass_first_prompt`]).
pub fn launch_lead_host(l: &mut Ledger, env: &Env, hc_path: &Path, la: &launch::Launch) -> Res<()> {
    // before writing the ledger, check that it can start (the agent and the host exist)
    crate::agent::sdk_bin(la.agent, env)?;
    host_bin(env)?;
    let sid = new_uuid()?;
    let mut conv = Conv {
        session_id: sid.clone(),
        term: la.term.clone(),
        job: Some(la.job.clone()),
        role: la.role.kind(),
        surface: SURFACE_SDK.into(),
        epoch: FIRST_EPOCH,
        cwd: la.cwd.display().to_string(),
        owner_pid: None,
        sock: Some(sock_path(&l.root, &la.term).display().to_string()),
        state: None,
        pending: 0,
        cc_version: None,
    };
    l.write(|tx| {
        // close the earlier conversation with the same terminal name (the lead of an old job that was not closed), as banto
        // start --sdk does
        let mut st = tx.prepare(&format!(
            "SELECT {CONV_COLS} FROM convs WHERE term=?1 AND surface='{SURFACE_SDK}' AND {open}",
            open = not_ended_sql()
        ))?;
        let old = st
            .query_map(params![conv.term], conv_of)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for c in &old {
            transition::close(tx, c, Close::Replaced)?;
        }
        // the generation is the next after the largest of the terminal name's rows (even with a closed row whose generation an
        // earlier job's reopen raised, the claim picks this row)
        let c = Conv {
            epoch: next_epoch(tx, &conv.term)?,
            ..conv.clone()
        };
        start(tx, &c)?;
        ledger::meta_put(tx, &prompt_key(&sid), &la.prompt)?;
        Ok(c.epoch)
    })
    .map(|e| conv.epoch = e)?;
    let a = lead_host_args(env, &l.root, la, &sid, conv.epoch, false)?;
    if let Err(f) = hc::run_bg(hc_path, &a) {
        let _ = l.write(|tx| transition::lose(tx, &conv, Lost::LaunchFailed));
        return Err(Fail::new(
            f.code,
            format!(
                "cannot launch the host terminal {1} of the {0}: {2}",
                la.role.kind(),
                la.term,
                f.msg
            ),
            format!(
                "the ledger is written; {}, then relaunch with {BIN} reopen {}",
                crate::hc::FIX_RUNNING,
                la.job
            ),
        ));
    }
    if let Some(h) = &la.herdr {
        launch::rename_herdr_tab(env, h);
    }
    Ok(())
}

/// The next generation of a terminal name (the largest generation of its convs rows + 1, or [`FIRST_EPOCH`] without
/// rows). [`sdk_conv`] picks the row with the largest generation, so a new conversation for the same terminal name
/// always takes its generation from here.
fn next_epoch(conn: &Connection, term: &str) -> Res<i64> {
    let max: Option<i64> = conn.query_row(
        "SELECT max(epoch) FROM convs WHERE term=?1",
        params![term],
        |r| r.get(0),
    )?;
    Ok(max.map_or(FIRST_EPOCH, |m| m + 1))
}

/// The lead conversation of that terminal name of the job (surface sdk; newest generation first).
fn lead_conv(conn: &Connection, term: &str, job: &str) -> Res<Option<Conv>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {CONV_COLS} FROM convs WHERE term=?1 AND job=?2 AND role=?3 AND surface='{SURFACE_SDK}'
                 ORDER BY epoch DESC, coalesce(state_at, 0) DESC LIMIT 1"
            ),
            params![term, job, context::Role::Lead.kind()],
            conv_of,
        )
        .optional()?)
}

/// Whether the newest lead conversation of the job on that terminal name has ended (lost or closed; false without one).
/// `bnt reopen` reads it: a host terminal can stay live after its host ended, and that lead does not run.
pub fn lead_ended(conn: &Connection, term: &str, job: &str) -> Res<bool> {
    Ok(lead_conv(conn, term, job)?
        .and_then(|c| c.state)
        .is_some_and(ConvState::ended))
}

/// Restarts the lead of a surface sdk job on `bnt reopen`. With an earlier conversation, it continues the same session_id
/// with `--resume`, raises the generation by 1 and goes back to before the claim (other sdk conversations of the same
/// terminal name are closed). The restart takes the same way as replacing the banto ([`restart_host`]). The start text
/// in meta is `la.prompt` (the first text and the reopen notice) when the first text was not passed yet, else only the
/// reopen notice (`extra`): the resumed conversation has the first text, so it is not passed twice. Without an earlier
/// conversation it starts a new one ([`launch_lead_host`]). Returns which of the two it did.
pub fn reopen_lead_host(
    l: &mut Ledger,
    env: &Env,
    hc_path: &Path,
    la: &launch::Launch,
    extra: &str,
) -> Res<launch::Started> {
    let Some(prev) = l.read(|tx| lead_conv(tx, &la.term, &la.job))? else {
        return launch_lead_host(l, env, hc_path, la).map(|()| launch::Started::Fresh);
    };
    crate::agent::sdk_bin(la.agent, env)?;
    host_bin(env)?;
    let epoch = l.read(|tx| next_epoch(tx, &la.term))?;
    let conv = Conv {
        epoch,
        cwd: la.cwd.display().to_string(),
        owner_pid: None,
        sock: prev
            .sock
            .clone()
            .or_else(|| Some(sock_path(&l.root, &la.term).display().to_string())),
        state: None,
        pending: 0,
        cc_version: None,
        ..prev.clone()
    };
    l.write(|tx| {
        let mut st = tx.prepare(&format!(
            "SELECT {CONV_COLS} FROM convs WHERE term=?1 AND surface='{SURFACE_SDK}'
               AND session_id<>?2 AND (state IS NULL OR state<>'{closed}')",
            closed = ConvState::Closed
        ))?;
        let old = st
            .query_map(params![conv.term, conv.session_id], conv_of)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // terms.status is not written (it is the state of the new conversation with the same terminal name; the claim makes it
        // idle)
        for c in &old {
            transition::close(tx, c, Close::Reopen)?;
        }
        start(tx, &conv)?;
        let key = prompt_key(&conv.session_id);
        let first_pending = ledger::meta_has(tx, &key)?;
        let text = if first_pending {
            la.prompt.as_str()
        } else {
            extra
        };
        ledger::meta_put(tx, &key, text)
    })?;
    let args = lead_host_args(env, &l.root, la, &conv.session_id, conv.epoch, true)?;
    if let Err(f) = restart_host(hc_path, &la.term, &args) {
        let _ = l.write(|tx| transition::lose(tx, &conv, Lost::LaunchFailed));
        return Err(Fail::new(
            f.code,
            format!(
                "cannot relaunch the lead host terminal {}: {}",
                la.term, f.msg
            ),
            format!(
                "the ledger is written; {}, then run {BIN} reopen {} again",
                crate::hc::FIX_RUNNING,
                la.job
            ),
        ));
    }
    if let Some(h) = &la.herdr {
        launch::rename_herdr_tab(env, h);
    }
    Ok(launch::Started::Resumed(conv.session_id))
}

/// `bnt banto start`: starts the terminal banto, replacing this process with its agent in the banto's folder
/// ([`launch::exec_terminal_banto`]); the agent then runs `bnt banto register`. With `--sdk`, starts the banto in an Agent
/// SDK host. exit 7 when a banto is alive (the pid of the register
/// row lives). It decides a UUID, makes a convs row (earlier conversations of the same role that are not lost or closed
/// are closed), and starts the host with `hc run` in the banto's tab (the same space as the current banto). The register
/// row is written at the claim.
pub fn cmd_banto_start(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} banto start (the terminal banto here; its agent then runs {BIN} banto register) | {BIN} banto start --sdk [--{}]",
        names::TAKE_OVER_FLAG
    );
    let a = Args::parse(rest, &[], &["sdk", names::TAKE_OVER_FLAG], &usage)?;
    let sdk = a.has("sdk");
    if !a.pos.is_empty() || (!sdk && a.has(names::TAKE_OVER_FLAG)) {
        return Err(Fail::usage(
            format!(
                "banto start takes only --sdk and --{tk} (--{tk} only with --sdk; a terminal banto takes over with banto register --{tk})",
                tk = names::TAKE_OVER_FLAG
            ),
            usage,
        ));
    }
    let take_over = a.has(names::TAKE_OVER_FLAG);
    if env.banto("ROLE").is_some() {
        return Err(Fail::context(
            format!(
                "cannot launch the banto from a terminal with {} (lead, worker)",
                names::env_var("ROLE")
            ),
            "run it from the user's shell",
        ));
    }
    let cfg = Config::load(env);
    cfg.require_sound("banto start")?;
    if !sdk {
        return launch::exec_terminal_banto(env, &banto_cwd(env, &cfg)?);
    }
    let mut l = open(env)?;
    let live = l.read(|tx| {
        Ok(match (context::banto_term(tx)?, context::banto_pid(tx)?) {
            (Some(t), Some(p)) if sys::pid_alive(i64::from(p)) => Some((t, p)),
            _ => None,
        })
    })?;
    if let Some((t, p)) = &live
        && !take_over
    {
        return Err(Fail::new(
            Code::Already,
            format!("a live banto exists (terminal {t}, agent pid {p})"),
            format!(
                "end that agent, then run it again (there is one banto); only to take over, {BIN} banto start --sdk --{}",
                names::TAKE_OVER_FLAG
            ),
        ));
    }
    let hc_path = hc::check(&mut l, env)?.path;
    let agent = crate::config::Config::load(env).agent_kind(env)?;
    let agent_bin = crate::agent::sdk_bin(agent, env)?;
    let host = host_bin(env)?;
    let cwd = banto_cwd(env, &cfg)?;
    let sid = new_uuid()?;
    let term = format!(
        "{}{}",
        names::BANTO_SDK_TERM_PREFIX,
        timefmt::now_ms() / 1000
    );
    let prev_term = l.read(|tx| context::banto_term(tx))?;
    let herdr = launch::banto_herdr(env, &hc_path, prev_term.as_deref(), &term);
    // the earlier registration when taking over (put back if the start fails)
    let prev_reg = l.read(|tx| {
        Ok((
            context::banto_term(tx)?,
            context::banto_session(tx)?,
            context::banto_pid(tx)?,
        ))
    })?;
    let conv = Conv {
        session_id: sid.clone(),
        term: term.clone(),
        job: None,
        role: context::Role::Banto.kind(),
        surface: SURFACE_SDK.into(),
        epoch: FIRST_EPOCH,
        cwd: cwd.display().to_string(),
        owner_pid: None,
        sock: Some(sock_path(&l.root, &term).display().to_string()),
        state: None,
        pending: 0,
        cc_version: None,
    };
    // close the earlier conversations (an old generation left with the same terminal name would rewrite terms.status too
    // when that row became lost). When taking over from a live banto, close them after the start succeeded (if it fails,
    // the old banto's conversation stays open)
    let take_live = take_over && live.is_some();
    let close_old = |tx: &Connection| -> Res<()> {
        let mut st = tx.prepare(&format!(
            "SELECT {CONV_COLS} FROM convs WHERE role=?1 AND surface='{SURFACE_SDK}' AND session_id<>?2 AND {open}",
            open = not_ended_sql()
        ))?;
        let old = st
            .query_map(params![conv.role, conv.session_id], conv_of)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for c in &old {
            transition::close(tx, c, Close::Replaced)?;
        }
        Ok(())
    };
    l.write(|tx| {
        if !take_live {
            close_old(tx)?;
        }
        start(tx, &conv)?;
        // a take-over carries nothing from the old conversation: messages delivered to it and unread wake nobody again,
        // so the new conversation gets a start text with their counts (passed at the idle after the claim)
        if take_over && let Some(t) = crate::handoff::unread_notice(tx)? {
            ledger::meta_put(
                tx,
                &prompt_key(&sid),
                &format!("{BIN} notice: this conversation took over from the previous banto. {t}"),
            )?;
        }
        // taking over from another live banto: the registration moves to the new terminal now (the claim writes the pid; until
        // then the old banto has no role). The same function as register --take-over: events get take_over and prev_pid, and the
        // old banto gets the notice mark
        if take_live {
            context::register_banto(tx, &term, Some(&sid), None, true)?;
        }
        Ok(())
    })?;
    let args = host_run_args(
        env,
        &l.root,
        &term,
        &cwd,
        &sid,
        FIRST_EPOCH,
        herdr.as_ref(),
        &host,
        (agent, &agent_bin),
        None,
    )?;
    if let Err(f) = hc::run_bg(&hc_path, &args) {
        // a conversation that never started is made lost (no wait for the claim)
        let _ = l.write(|tx| {
            transition::lose(tx, &conv, Lost::LaunchFailed)?;
            ledger::meta_del(tx, &prompt_key(&sid))?;
            // put the take-over registration back to the old banto (the notice mark goes too)
            if take_live && let (Some(pt), ps, pp) = &prev_reg {
                context::register_banto(tx, pt, ps.as_deref(), *pp, false)?;
            }
            Ok(())
        });
        return Err(Fail::new(
            f.code,
            format!("cannot launch the banto host terminal {term}: {}", f.msg),
            format!(
                "{}, then run {BIN} banto start --sdk again",
                crate::hc::FIX_RUNNING
            ),
        ));
    }
    if take_live {
        l.write(|tx| close_old(tx))?;
    }
    if let Some(h) = &herdr {
        launch::rename_herdr_tab(env, h);
    }
    println!(
        "Launched: the banto host (terminal {term}, conversation {sid}, cwd {}, permission mode {})",
        cwd.display(),
        crate::agent::profile(agent).auto_mode
    );
    println!(
        "Note: do not run a bare claude -c in the same folder (another claude would continue this conversation and disagree with the host)"
    );
    if let (true, Some((t, p))) = (take_over, &live) {
        println!(
            "Took over: moved the banto registration from terminal {t} (agent pid {p}) to {term}. The previous agent is not stopped (it learns of the takeover on its next message or Stop hook)"
        );
    }
    println!(
        "{}once the host claims, it shows in convs of {BIN} status --json with state idle",
        names::NEXT_MARK
    );
    Ok(())
}
