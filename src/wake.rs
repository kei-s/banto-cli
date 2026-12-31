//! Why the banto is woken: one judgment for both of its paths, and the marks that keep one reason from waking it twice.
//!
//! [`due`] reads the ledger (and, for the free slot, the load and the free space) and returns the [`WakeReason`]s due
//! now; [`mark`] writes the mark of one reason. The two paths keep only how they give a wake and when they write its
//! mark, and the [`Surface`] they pass says which:
//!
//! - A terminal banto: the watcher (`bnt hook watch`) gives every due reason in one exit 2 (of the time-based ones,
//!   the rewake goes first and the free slot waits for the next read), and writes each mark just before the exit, so a
//!   wake that does not arrive is not given again. Only it gives the kick (the wake after /clear)
//! - An SDK banto: `bnt sdk tick` gives one input per tick (the unread messages, else the rewake, else the stale notice,
//!   else the held PR, else the alarm, else the holds, else the free slot), and writes the mark only after the host took the input (Posted), so a wake that
//!   does not arrive is given again on the next tick
//!
//! An SDK banto gets its unread messages in three ways, each once and under its delivery lock: from the command that
//! wrote them (`deliver::deliver_posted`), at its host's report of a change to idle (`sdk::after_idle`), and from the
//! tick, which gives what the other two could not. The judgment is [`message::banto_wakers`] for all but the first.
//!
//! The watcher also hands undelivered messages to the redelivery child (`bnt hook redeliver`); [`redeliver`] decides
//! when, from the attempts in the ledger and the hand-off the watcher remembers ([`Handed`]).

use rusqlite::{Connection, params};

use crate::alarm::{self, AlarmWake};
use crate::askrelay::{self, Rewake};
use crate::backlog::{self, BacklogWake};
use crate::deliver::{self, Pending, StaleWake};
use crate::env::Env;
use crate::error::Res;
use crate::heldpr::{self, HeldWake};
use crate::ledger::{self, Ledger};
use crate::message::{self, MarkKind, MessageKind};
use crate::names;
use crate::queue::{self, EndWake, WakeCand};

/// Why the banto is woken, with what its text and its mark need.
#[derive(Debug, Clone)]
pub enum WakeReason {
    /// Unread messages to the banto among which some trigger a wake and were not woken for ([`message::banto_wakers`])
    Unread(Unread),
    /// Undelivered past [`deliver::STALE_MINUTES`] (or the recipient's terminal gone past
    /// [`deliver::GONE_STALE_MINUTES`]), or pushed [`deliver::REDELIVER_MAX`] times, and not woken for yet
    /// ([`deliver::stale_wake`])
    Stale(StaleWake),
    /// Answered asks not relayed and due for a rewake ([`askrelay::rewake`])
    Rewake(Rewake),
    /// A lead slot is free in the ledger's view and a queue item can start ([`queue::wake_scan`]). The path asks hc
    /// ([`queue::wake_free`]) just before it gives the wake
    Queue(WakeCand),
    /// Held jobs' PRs changed ([`heldpr::wake`]; the reader `bnt hook held-pr` writes what it read)
    HeldPr(HeldWake),
    /// Alarms that wake the banto and were not woken for while they stay (agent-limited: for this failed turn, under
    /// the cap of its agent; [`alarm::wake`])
    Alarm(AlarmWake),
    /// Backlog holds whose after: jobs finished and whose until: time came, not woken for yet ([`backlog::wake`])
    Backlog(BacklogWake),
    /// Queue holds whose after: jobs all ended and some without success, not woken for yet ([`queue::end_wake`]); the
    /// items stay held
    QueueEnded(EndWake),
    /// The mark for waking up again after /clear ([`names::BANTO_KICK_META`]) holds this conversation's session_id
    Kick { session: String, memo: KickMemo },
}

/// Whether the /clear that placed the kick mark carried a handoff memo into the new conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KickMemo {
    /// The memo is in the new conversation's context (`bnt banto handoff` before the /clear)
    Carried,
    /// No memo: the conversation was told only of the unread messages
    Missing,
}

/// The value of the kick mark for `session`.
fn kick_value(session: &str, memo: KickMemo) -> String {
    match memo {
        KickMemo::Carried => session.to_string(),
        KickMemo::Missing => format!("{session}{}", names::BANTO_KICK_NO_MEMO),
    }
}

/// Places the kick mark for `session` (the watcher of that conversation wakes it once).
pub fn put_kick(conn: &Connection, session: &str, memo: KickMemo) -> Res<()> {
    ledger::meta_put(conn, names::BANTO_KICK_META, &kick_value(session, memo))
}

/// Removes the kick mark while it still holds `session`. true when it was removed
pub fn del_kick(conn: &Connection, session: &str) -> Res<bool> {
    let mut gone = false;
    for memo in [KickMemo::Carried, KickMemo::Missing] {
        gone |= ledger::meta_del_if(conn, names::BANTO_KICK_META, &kick_value(session, memo))?;
    }
    Ok(gone)
}

/// The unread messages to the banto, and those among them that trigger a wake.
#[derive(Debug, Clone)]
pub struct Unread {
    /// All unread messages (ID, kind); the wake text counts them (bundled infos ride along)
    pub unread: Vec<(i64, MessageKind)>,
    /// The messages that trigger a wake and were not delivered yet, with the key of their reason in the events of the
    /// wake ([`waker_key`])
    pub wakers: Vec<(i64, &'static str)>,
}

/// Where the banto runs, which decides which reasons [`due`] gives and how many at a time.
#[derive(Debug, Clone, Copy)]
pub enum Surface<'a> {
    /// A terminal banto's watcher: every due reason at once. `session` is the watcher's conversation (the kick);
    /// `timed` says this is the watcher's timed re-read (only it gives the rewake: at the read right after Stop, the
    /// Stop check has just named the same asks)
    Terminal { session: &'a str, timed: bool },
    /// An SDK banto's `bnt sdk tick`: at most one, the first due of the unread messages, the rewake, the stale notice, the held PR, the
    /// alarm, the backlog hold and the queue hold whose after: jobs ended without success, in that order, after the turn of `after` (the reason the tick tried last, which was no longer due inside
    /// the banto's delivery lock; None to start). The tick gives the free slot only when none of them is due, judging
    /// it inside the lock ([`queue`]), as the end of a turn does
    Sdk { after: Option<&'a WakeReason> },
}

/// The reasons due at `now`, in the order of the wake text (unread, stale, rewake, queue, held PR, alarm, backlog,
/// queue hold ended, kick).
///
/// For [`Surface::Terminal`] the stale notice, the rewake, the held PR, the alarm and the holds are due only while
/// the registered banto is not an SDK conversation (then `bnt sdk tick` gives them, so the two paths never both act for
/// one ledger); it also writes the queue items that `after` released ([`queue::note_released`]). Both write the backlog
/// holds that are over ([`backlog::note_released`]) before they judge them. For [`Surface::Sdk`] the judgments
/// run in turn and stop at the first that is due; the held PR's turn first spawns its reader ([`heldpr::spawn_read`]),
/// whose result a later tick picks up. Both remove the queue's wake mark when the load gate is closed
/// ([`queue::wake_scan`]).
pub fn due(l: &mut Ledger, env: &Env, now: i64, surface: Surface) -> Res<Vec<WakeReason>> {
    let minute = deliver::minute_ms(env);
    match surface {
        Surface::Terminal { session, timed } => {
            let unread = l.read(|tx| unread(tx))?;
            let sdk = l.read(|tx| crate::ask::banto_is_sdk(tx))?;
            let stale = if sdk {
                None
            } else {
                l.read(|tx| deliver::stale_wake(tx, now, minute))?
            };
            queue::note_released(l);
            backlog::note_released(l);
            let free = queue(l, env);
            let rewake = if timed && !sdk {
                l.read(|tx| askrelay::rewake(tx, now))?
            } else {
                None
            };
            let kick = l.read(|tx| kick(tx, session))?;
            let held = if sdk {
                None
            } else {
                l.read(|tx| heldpr::wake(tx, now, minute))?
            };
            let alarm = if sdk { None } else { alarm::wake(l, env)? };
            let held_back = if sdk {
                None
            } else {
                l.read(|tx| backlog::wake(tx))?
            };
            let ended = if sdk {
                None
            } else {
                l.read(|tx| queue::end_wake(tx))?
            };
            Ok([
                unread.map(WakeReason::Unread),
                stale.map(WakeReason::Stale),
                rewake.map(WakeReason::Rewake),
                free.map(WakeReason::Queue),
                held.map(WakeReason::HeldPr),
                alarm.map(WakeReason::Alarm),
                held_back.map(WakeReason::Backlog),
                ended.map(WakeReason::QueueEnded),
                kick,
            ]
            .into_iter()
            .flatten()
            .collect())
        }
        Surface::Sdk { after } => {
            let turn = after.map_or(0, |r| tick_turn(r) + 1);
            if turn == 0
                && let Some(u) = l.read(|tx| unread(tx))?
            {
                return Ok(vec![WakeReason::Unread(u)]);
            }
            if turn <= 1
                && let Some(r) = l.read(|tx| askrelay::rewake(tx, now))?
            {
                return Ok(vec![WakeReason::Rewake(r)]);
            }
            if turn <= 2
                && let Some(s) = l.read(|tx| deliver::stale_wake(tx, now, minute))?
            {
                return Ok(vec![WakeReason::Stale(s)]);
            }
            if turn <= 3 {
                let _ = l.read(|tx| heldpr::spawn_read(tx, env));
                if let Some(h) = l.read(|tx| heldpr::wake(tx, now, minute))? {
                    return Ok(vec![WakeReason::HeldPr(h)]);
                }
            }
            if turn <= 4
                && let Some(a) = alarm::wake(l, env)?
            {
                return Ok(vec![WakeReason::Alarm(a)]);
            }
            if turn <= 5 {
                backlog::note_released(l);
                if let Some(b) = l.read(|tx| backlog::wake(tx))? {
                    return Ok(vec![WakeReason::Backlog(b)]);
                }
            }
            if turn > 6 {
                return Ok(Vec::new());
            }
            Ok(l.read(|tx| queue::end_wake(tx))?
                .map(WakeReason::QueueEnded)
                .into_iter()
                .collect())
        }
    }
}

/// The turn of `r` in the SDK tick's order (the unread messages, the rewake, the stale notice, the held PR, the alarm,
/// the backlog hold, the queue hold ended); the
/// reasons the tick does not give come after them.
fn tick_turn(r: &WakeReason) -> u8 {
    match r {
        WakeReason::Unread(_) => 0,
        WakeReason::Rewake(_) => 1,
        WakeReason::Stale(_) => 2,
        WakeReason::HeldPr(_) => 3,
        WakeReason::Alarm(_) => 4,
        WakeReason::Backlog(_) => 5,
        WakeReason::QueueEnded(_) => 6,
        WakeReason::Queue(_) | WakeReason::Kick { .. } => 7,
    }
}

/// `r`'s judgment again at `now`, with no surface rule and no side effect but the queue's ([`queue`]): the SDK tick
/// reads it again inside the banto's delivery lock (another tick may have just marked it). None when it is no longer
/// due.
pub fn again(l: &mut Ledger, env: &Env, now: i64, r: &WakeReason) -> Res<Option<WakeReason>> {
    let minute = deliver::minute_ms(env);
    Ok(match r {
        WakeReason::Unread(_) => l.read(|tx| unread(tx))?.map(WakeReason::Unread),
        WakeReason::Stale(_) => l
            .read(|tx| deliver::stale_wake(tx, now, minute))?
            .map(WakeReason::Stale),
        WakeReason::Rewake(_) => l
            .read(|tx| askrelay::rewake(tx, now))?
            .map(WakeReason::Rewake),
        WakeReason::Queue(_) => queue(l, env).map(WakeReason::Queue),
        WakeReason::HeldPr(_) => l
            .read(|tx| heldpr::wake(tx, now, minute))?
            .map(WakeReason::HeldPr),
        WakeReason::Alarm(_) => alarm::wake(l, env)?.map(WakeReason::Alarm),
        WakeReason::Backlog(_) => l.read(|tx| backlog::wake(tx))?.map(WakeReason::Backlog),
        WakeReason::QueueEnded(_) => l
            .read(|tx| queue::end_wake(tx))?
            .map(WakeReason::QueueEnded),
        WakeReason::Kick { session, .. } => l.read(|tx| kick(tx, session))?,
    })
}

/// The free-slot judgment in the ledger's view ([`queue::wake_scan`]; it removes the wake mark when the load gate is
/// closed). The terminal watcher calls it from [`due`]; the SDK banto inside its delivery lock, at a tick when nothing
/// else is due and at the end of a turn.
pub fn queue(l: &mut Ledger, env: &Env) -> Option<WakeCand> {
    let root = l.root.clone();
    queue::wake_scan(l, env, &root)
}

/// Writes the mark of `r`, so the same reason does not wake the banto again: a `sent` delivery for each waker, the
/// stale notice's message, one rewake of each ask at `now`, the woken queue pair, the held PR reason of this hold
/// (events by `actor`), the alarms' kind and subject (agent-limited: also the failed turn and `now`), the backlog holds and the ended queue holds (events by `actor`), or the removal of the kick mark. Only after the wake was given
/// (the watcher: just before exit 2; the SDK tick: after Posted). False for the kick when its mark was already
/// gone (another watcher used it): then the kick does not wake; and for the backlog holds when none is still released
/// and not woken for ([`backlog::mark_woken`] reads them again), and the same for the ended queue holds
/// ([`queue::mark_end_woken`]).
pub fn mark(conn: &Connection, r: &WakeReason, now: i64, actor: &str) -> Res<bool> {
    match r {
        WakeReason::Unread(u) => {
            let ids: Vec<i64> = u.wakers.iter().map(|(id, _)| *id).collect();
            message::mark_banto_woken(conn, &ids)?;
        }
        WakeReason::Stale(s) => deliver::mark_stale_woken(conn, &s.message)?,
        WakeReason::Rewake(r) => askrelay::mark_rewoken(conn, &r.asks, now)?,
        WakeReason::Queue(c) => queue::mark_woken(conn, c)?,
        WakeReason::HeldPr(h) => heldpr::mark_woken(conn, &h.items, actor)?,
        WakeReason::Alarm(a) => alarm::mark_woken(conn, a, now)?,
        WakeReason::Backlog(b) => return Ok(backlog::mark_woken(conn, b, actor)?.is_some()),
        WakeReason::QueueEnded(q) => return Ok(queue::mark_end_woken(conn, q, actor)?.is_some()),
        WakeReason::Kick { session, .. } => return del_kick(conn, session),
    }
    Ok(true)
}

/// The unread messages to the banto, when some trigger a wake ([`message::banto_wakers`]).
fn unread(conn: &Connection) -> Res<Option<Unread>> {
    let w = message::banto_wakers(conn)?;
    let mut wakers = Vec::new();
    for id in &w.wakers {
        let (kind, body): (MessageKind, String) = conn.query_row(
            "SELECT kind, body FROM messages WHERE id=?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        wakers.push((*id, waker_key(conn, *id, kind, &body)?));
    }
    Ok((!wakers.is_empty()).then_some(Unread {
        unread: w.unread,
        wakers,
    }))
}

/// The key of a triggering message's reason in the events of the wake (`reasons` of op wake).
fn waker_key(conn: &Connection, id: i64, kind: MessageKind, body: &str) -> Res<&'static str> {
    Ok(match kind {
        MessageKind::Question => {
            if message::has_mark(conn, id, MarkKind::AskDelete)? {
                "ask-delete"
            } else {
                "question"
            }
        }
        MessageKind::Final => "final",
        MessageKind::Info if message::is_declare(conn, id, kind, body)? => "declare",
        MessageKind::Info => "wake-info",
        _ => "other",
    })
}

/// The kick when the wake-up mark holds `session`.
fn kick(conn: &Connection, session: &str) -> Res<Option<WakeReason>> {
    let Some(v) = ledger::meta_get(conn, names::BANTO_KICK_META)? else {
        return Ok(None);
    };
    let memo = [KickMemo::Carried, KickMemo::Missing]
        .into_iter()
        .find(|m| v == kick_value(session, *m));
    Ok(memo.map(|memo| WakeReason::Kick {
        session: session.to_string(),
        memo,
    }))
}

/// A redelivery the watcher handed to a child process and the child has not recorded yet: when, and how many attempts
/// the ledger had then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handed {
    pub at: i64,
    pub attempts: i64,
}

impl Handed {
    /// Whether the child recorded its attempt (the ledger has more attempts than at the hand-off); from then on the
    /// ledger's attempts alone decide the next one
    pub fn recorded(&self, p: &Pending) -> bool {
        p.attempts > self.attempts
    }
}

/// When the watcher hands an undelivered message to a redelivery child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redeliver {
    /// Due by time ([`deliver::next_due`]; a hand-off counts as an attempt at its time)
    Now,
    /// Not due by time, but due at once if its recipient's terminal became idle (not handed off, or handed off at
    /// least a minute ago; not for a message Stop handed back, [`deliver::Pending::at_once`])
    IfIdle,
    /// Handed off less than a minute ago and not due by time
    NotYet,
}

/// [`Redeliver`] for `p` at `now`, with the watcher's hand-off of it not yet recorded (`handed`).
pub fn redeliver(p: &Pending, handed: Option<Handed>, now: i64, minute_ms: i64) -> Redeliver {
    let at = handed.map(|h| h.at);
    let scheduled = deliver::next_due(
        &Pending {
            last_at: p.last_at.max(at),
            attempts: p.attempts + i64::from(handed.is_some()),
            ..p.clone()
        },
        minute_ms,
    )
    .is_some_and(|t| t <= now);
    if scheduled {
        Redeliver::Now
    } else if p.at_once(now, minute_ms) && at.is_none_or(|t| now - t >= minute_ms) {
        Redeliver::IfIdle
    } else {
        Redeliver::NotYet
    }
}
