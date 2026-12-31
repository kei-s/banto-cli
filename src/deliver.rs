//! Delivery. A post is final once it is written in the ledger; delivery is only "the signal that makes the recipient
//! read it" (at least once).
//!
//! By the recipient's state (`hc get` with a 1-second limit, else terms.status of the ledger):
//!
//! | state | action | exit code of post |
//! |---|---|---|
//! | idle | `hc send --if idle`. On status_mismatch read the state again: when not working, once without `--if`; when working, as for working | 0 |
//! | turn ended (done), no status, error | `hc send` without `--if` (hc refuses while it waits for a permission) | 0 |
//! | working | not sent. The recipient's `bnt hook stop` passes it; one more look after 3 seconds (a child process) | 0 |
//! | waiting for a permission | not sent (no `--force`) | 10 |
//! | waiting for messages in `bnt wait` | not sent (wait returns and wakes it; [`wait::share_wait_lock`]) | 0 |
//! | down or missing | not sent (`bnt reopen` passes it at start) | 6 |
//! | its turn ended on a usage limit (the mark of `hook::limited`) | not sent (held until its next normal turn clears the mark; then a redelivery passes it) | 0 |
//!
//! Before sending, `hc read` reads the recipient's input box. When only bnt's own signal is left, it is cleared with
//! `ctrl+u` before the send; an input box that does not start with `❯` (bash mode and so on) gets nothing (`draft`), and
//! a screen with no input box of the agent (only a shell is left, a prompt is up) gets nothing (`deferred`).
//! Other text (a person's draft, a suggestion) is not cleared and the send goes on (hc waits up to 60 seconds from the
//! person's last key and pastes after the draft).
//!
//! Messages to the banto are not delivered (only the watcher wakes it, so the banto is not woken twice). But when the
//! banto is an Agent SDK host (convs surface sdk) there is no watcher, so they go to the socket ([`sdk::deliver`],
//! [`sdk::after_idle`], `bnt sdk tick`). A recipient that is an SDK host goes through the same way (POST /input instead of hc send).
//! Each attempt is one row of the deliveries table.
//!
//! Undelivered ([`undelivered`]): messages not to the banto, without read, without an attempt with result='sent', whose
//! job has not ended. Three places deliver again: (1) the banto's watcher 1, 2, 5, 10 and 20 minutes after the last
//! attempt ([`next_due`]), (2) the sender's `bnt hook stop`, (3) once at the end of every bnt call
//! ([`spawn_own_pending`]). A message pushed [`REDELIVER_MAX`] times is not pushed again on its own; the banto is told
//! once ([`stale_wake`]).
//!
//! Deliveries to the same recipient go one at a time under the lock `locks/deliver-<terminal>`. With the lock taken,
//! messages already read or delivered are dropped before the send (a second Stop of the same sender during a send does
//! not type twice). When the lock is held, nothing is sent and the attempt is recorded as `busy` (the signal being sent
//! now is usually enough: the recipient reads all unread messages with `bnt inbox`). A `busy` row is only a record: it
//! does not count as an attempt in [`Pending`]. A delivery to the banto first tries the lock again for
//! [`BANTO_LOCK_RETRY_MS`], and what it could not send goes out at the next `bnt sdk tick`.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};

use crate::context::{self, Binding, Role};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::hc::{self, Peer, SendOutcome};
use crate::ledger::Ledger;
use crate::message::{self, MessageKind, MessageRow};
use crate::names::{self, BIN};
use crate::sdk;
use crate::timefmt;
use crate::wait;

/// How long to wait before looking again at a recipient that was working (once, after 3 seconds). Tests shorten it with
/// `BANTO_RECHECK_MS`.
pub const RECHECK_MS: u64 = 3000;
/// How long a delivery to the banto tries again for the delivery lock that another delivery holds, before it gives up as
/// [`Delivery::Busy`]. Tests shorten it with `BANTO_LOCK_RETRY_MS`.
pub const BANTO_LOCK_RETRY_MS: u64 = 3000;
/// The pause between two of those tries.
const LOCK_RETRY_POLL: Duration = Duration::from_millis(50);
/// The intervals (minutes, from the last attempt) at which the watcher delivers again; from the 5th on, the last value
/// repeats.
pub const REDELIVER_MINUTES: &[i64] = &[1, 2, 5, 10, 20];
/// The most pushes of one message: once it has this many `sent` attempts (each gave the recipient a turn; skips do not
/// count) and is still unread, no path pushes it again on its own ([`next_due`] is None) and the banto is told once
/// ([`stale_wake`]). It stays unread for `bnt inbox` and undelivered for `bnt status`.
pub const REDELIVER_MAX: i64 = 6;
/// Past this many minutes undelivered, the watcher wakes the banto once.
pub const STALE_MINUTES: i64 = 30;
/// For undelivered messages whose recipient's terminal has ended (the last attempt was gone), past this many minutes the
/// watcher wakes the banto once: waiting 30 minutes would not deliver them either. Too short after the post would tell
/// while the lead is restarting it, so it waits a few minutes.
pub const GONE_STALE_MINUTES: i64 = 5;
/// The watcher's "minute" (ms). Tests shorten it with `BANTO_WATCH_MINUTE_MS`.
pub const MINUTE_MS: i64 = 60_000;
/// Of the undelivered messages that every bnt call sends at its end, the ones with an attempt within this many ms are
/// skipped (a message just posted, or the same message over and over by commands run one after another).
pub const OWN_FLUSH_GAP_MS: i64 = 10_000;
/// How long the send at the end waits for the ledger lock (ms; it must not make the command end later).
pub const OWN_FLUSH_BUSY_MS: u64 = 50;

/// The result of a delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// hc send accepted it
    Sent { term: String },
    /// the SDK host took it and passed it to the agent (`input_passed` was seen), or keeps it past the limit and passes it
    /// at its next idle (the deliveries word is sent too)
    Posted { term: String },
    /// working (the Stop hook passes it at the end of the turn)
    Working { term: String },
    /// waiting for a permission
    Blocked { term: String },
    /// the terminal is down or missing
    Gone { term: Option<String> },
    /// hc cannot be used, so nothing was sent (the reason)
    Deferred(String),
    /// to the banto (the watcher wakes it)
    ToBanto,
    /// a bundled info to the banto (no wake; it shows as one line in the banto's inbox the next time it wakes)
    Bundled,
    /// another delivery is sending to the same recipient (the lock is held; that signal makes it read this too)
    Busy { term: String },
    /// after the lock was taken, all of them were already read or delivered (nothing sent)
    AlreadyDone { term: String },
    /// the recipient's input box does not start with `❯` (the `!` of Claude Code's bash mode, …). Nothing is cleared or
    /// sent, so that it cannot run together with a half-typed command (the recipient's Stop hook or the watcher's
    /// redelivery passes it)
    Draft { term: String },
    /// the recipient waits for messages in `bnt wait` (wait sees the unread message, returns and records the delivery; no
    /// hc send to wake it twice)
    Waiting { term: String },
    /// the recipient's agent has the usage-limit mark ([`crate::alarm::is_limited`]): nothing is sent, so that bnt does
    /// not start it after its limit (Claude Code's own continue or a person does). The message stays undelivered, and
    /// a redelivery after its next normal turn (which clears the mark) passes it
    Limited { term: String },
}

crate::word::word_enum! {
    /// The word of one delivery attempt in deliveries.result: every writer passes one ([`message::record_delivery`]) and
    /// the readers parse it here. "Delivered" is a row with [`Attempt::Sent`] and no [`Attempt::Returned`] after it (the
    /// SQL fragment `delivered_sql` of message writes the same words).
    pub enum Attempt {
        /// hc send accepted it, an SDK host passed it, the terminal watcher woke the banto for it, or the receiver's wait
        /// saw it
        Sent => "sent",
        Working => "working",
        Blocked => "blocked",
        Gone => "gone",
        Deferred => "deferred",
        /// to the banto: the watcher wakes it (or a bundled info)
        Watch => "watch",
        Busy => "busy",
        /// all of them were already read or delivered after the lock was taken
        Done => "done",
        Draft => "draft",
        Waiting => "waiting",
        /// the recipient's agent had the usage-limit mark (nothing sent)
        Limited => "limited",
        /// the recipient ended its continued turn past the Stop block with the message still unread ([`hand_back`]):
        /// the `sent` before it no longer counts, so the message is undelivered again
        Returned => "returned",
    }
}

impl Delivery {
    /// The attempt written in deliveries.result.
    pub fn attempt(&self) -> Attempt {
        match self {
            Delivery::Sent { .. } | Delivery::Posted { .. } => Attempt::Sent,
            Delivery::Working { .. } => Attempt::Working,
            Delivery::Blocked { .. } => Attempt::Blocked,
            Delivery::Gone { .. } => Attempt::Gone,
            Delivery::Deferred(_) => Attempt::Deferred,
            Delivery::ToBanto | Delivery::Bundled => Attempt::Watch,
            Delivery::Busy { .. } => Attempt::Busy,
            Delivery::AlreadyDone { .. } => Attempt::Done,
            Delivery::Draft { .. } => Attempt::Draft,
            Delivery::Waiting { .. } => Attempt::Waiting,
            Delivery::Limited { .. } => Attempt::Limited,
        }
    }

    /// notified and reason of `--json` (the delivery words of [`crate::error::Reason`]); the one table used by both
    /// `bnt post answer --json` and `bnt ask answer --json`
    pub fn notified_reason(&self) -> (bool, &'static str) {
        use crate::error::Reason;
        let (notified, reason) = match self {
            Delivery::Sent { .. } | Delivery::Posted { .. } => (true, Reason::Delivered),
            Delivery::Waiting { .. } => (true, Reason::Waiting),
            Delivery::Busy { .. } => (true, Reason::Busy),
            Delivery::AlreadyDone { .. } => (true, Reason::AlreadyRead),
            Delivery::Working { .. } => (false, Reason::Working),
            Delivery::Draft { .. } => (false, Reason::Draft),
            Delivery::Deferred(_)
            | Delivery::ToBanto
            | Delivery::Bundled
            | Delivery::Limited { .. } => (false, Reason::Deferred),
            Delivery::Blocked { .. } => (false, Reason::Blocked),
            Delivery::Gone { term: Some(_) } => (false, Reason::TermDown),
            Delivery::Gone { term: None } => (false, Reason::NoTerm),
        };
        (notified, reason.as_str())
    }

    /// The `Delivery: …` line of post's output.
    pub fn line(&self) -> String {
        match self {
            Delivery::Sent { term } => format!("Delivery: delivered (hc send to {term})"),
            Delivery::Posted { term } => {
                format!("Delivery: delivered (the Agent SDK host of {term} passed it to the agent)")
            }
            Delivery::Working { term } => {
                format!(
                    "Delivery: working ({term}; the Stop hook passes it at the end of the turn)"
                )
            }
            Delivery::Blocked { term } => {
                format!("Delivery: waiting for permission ({term}; not sent)")
            }
            Delivery::Gone { term: Some(t) } => {
                format!("Delivery: terminal {t} is down (not sent)")
            }
            Delivery::Gone { term: None } => {
                "Delivery: the recipient terminal is not in the ledger (not sent)".into()
            }
            Delivery::Deferred(why) => {
                format!("Delivery: deferred ({why}; the recipient's Stop hook passes it)")
            }
            Delivery::ToBanto => "Delivery: the banto watcher wakes the banto".into(),
            Delivery::Bundled => format!(
                "Delivery: bundled (no wake; one line in the banto's inbox the next time it wakes. If urgent, {BIN} post info --wake)"
            ),
            Delivery::Busy { term } => {
                format!(
                    "Delivery: another delivery is sending to {term} (read together with that signal)"
                )
            }
            Delivery::AlreadyDone { term } => {
                format!("Delivery: {term} already read it or got it (not sent)")
            }
            Delivery::Waiting { term } => format!(
                "Delivery: {term} is waiting in {BIN} wait (it wakes when wait returns; no hc send)"
            ),
            Delivery::Draft { term } => format!(
                "Delivery: the input line of {term} does not start with ❯ (a draft, such as bash mode; not cleared, not sent. The recipient's Stop hook passes it)"
            ),
            Delivery::Limited { term } => format!(
                "Delivery: {term} stopped on its usage limit (not sent; passed after its next normal turn)"
            ),
        }
    }

    /// The failure that becomes the exit code of post (10 while waiting for a permission, 6 when down or missing).
    /// `recipient` is the recipient's address ([`Role::addr`]); the fix for down or missing depends on the role (worker for
    /// a worker, reviewer --again for a reviewer, reopen for the rest).
    pub fn as_fail(&self, job: &str, recipient: &str) -> Option<Fail> {
        match self {
            Delivery::Blocked { term } => Some(Fail::new(
                Code::Blocked,
                format!(
                    "the message was recorded. The recipient {term} is waiting for permission, so it was not sent"
                ),
                format!(
                    "nothing to do. If {term} is waiting for permission, attach with hc attach {term} and answer it"
                ),
            )),
            // when the banto (an SDK host) is down the post still succeeds (the user restarts it and it reads with inbox)
            Delivery::Gone { .. } if recipient == "banto" => None,
            Delivery::Gone { term } => Some(Fail::new(
                Code::Closed,
                format!(
                    "the message was recorded. The recipient terminal{}is down or gone",
                    term.as_deref()
                        .map(|t| format!(" {t} "))
                        .unwrap_or_else(|| " ".into())
                ),
                gone_fix(job, recipient),
            )),
            Delivery::Sent { .. }
            | Delivery::Posted { .. }
            | Delivery::Working { .. }
            | Delivery::Deferred(_)
            | Delivery::ToBanto
            | Delivery::Bundled
            | Delivery::Busy { .. }
            | Delivery::AlreadyDone { .. }
            | Delivery::Draft { .. }
            | Delivery::Waiting { .. }
            | Delivery::Limited { .. } => None,
        }
    }
}

/// The fix when the recipient's terminal is down or missing, by the recipient's role (for workers and reviewers, the
/// restart and the discard that the lead runs).
pub fn gone_fix(job: &str, recipient: &str) -> String {
    let (kind, task) = match recipient.split_once(':') {
        Some((k, t)) => (k, Some(t)),
        None => (recipient, None),
    };
    let discard = |t: &str| {
        format!(
            "if not needed, {BIN} cleanup --discard {t} (drops the task; this message is not delivered)"
        )
    };
    match Role::parse(kind, task) {
        Some(Role::Worker(t)) => {
            format!(
                "to continue, {BIN} worker {t} (relaunches the downed worker; the message is recorded and the worker reads it with {BIN} inbox). {}",
                discard(&t)
            )
        }
        Some(Role::Reviewer(t)) => {
            format!(
                "to continue, {BIN} reviewer {t} --again (relaunches the stopped reviewer). {}",
                discard(&t)
            )
        }
        _ => format!("{BIN} reopen {job} (passes unread messages at launch)"),
    }
}

/// The text typed to the recipient (short, readable even when wrapped in `<hc from=…>`; no slash command). At the end it
/// gets the mark [`WAKE_MARK`], which does not depend on the language, and the number of characters (without spaces) of
/// the text before it, so that [`is_own_wake`] can tell it apart whatever the words.
pub fn wake_text(messages: &[(i64, crate::message::MessageKind)]) -> String {
    let list: Vec<String> = messages.iter().map(|(id, k)| format!("{k} {id}")).collect();
    marked(&format!(
        "{}{}{}",
        wake_head(),
        list.join(", "),
        wake_tail()
    ))
}

/// A wake text that bnt types into an agent, with the mark [`WAKE_MARK`] and the count at the end, so that
/// [`is_own_wake`] tells it apart and the banto's UserPromptSubmit does not record it as the user's words
/// (`apprledger::user_prompt`). A text that does not start with [`BIN`] gets `bnt: ` in front (the mark needs it).
/// Every wake builder uses this; the format of the mark is decided only here.
pub fn marked(text: &str) -> String {
    let text = if text.starts_with(BIN) {
        text.to_string()
    } else {
        format!("{BIN}: {text}")
    };
    let n = squeeze(&text).chars().count();
    format!("{text} [{WAKE_MARK} {n}]")
}

/// The mark of the delivery signal (`[bnt:wake <count>]`; count is the number of characters, without spaces, of the
/// signal text before the mark).
pub const WAKE_MARK: &str = "bnt:wake";

/// The head and tail of [`wake_text`].
fn wake_head() -> String {
    format!("{BIN} new message: ")
}

fn wake_tail() -> String {
    format!(". Read it with {BIN} inbox")
}

/// Squeezes out spaces (wrapping can drop spaces, so signals are compared in this form).
fn squeeze(t: &str) -> String {
    t.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The rest after one marked signal at the head of `rest` (`<text><[bnt:wake N]>`, where the text is N characters with
/// spaces squeezed out and starts with [`BIN`]). None when it does not match.
fn strip_marked_wake(rest: &str) -> Option<&str> {
    let open = format!("[{WAKE_MARK}");
    let at = rest.find(&open)?;
    let after = &rest[at + open.len()..];
    let close = after.find(']')?;
    let n: usize = after[..close].parse().ok()?;
    let text = &rest[..at];
    (text.chars().count() == n && text.starts_with(BIN)).then(|| &after[close + 1..])
}

/// Whether the text in the input box is made only of bnt's own signals ([`wake_text`]; one or more; they may be wrapped
/// in `<hc from=…>…</hc>`). Spaces can be dropped by wrapping, so it compares with them squeezed out. For a signal with
/// the mark [`WAKE_MARK`], the count of the mark decides where its text starts (the words are not read). A text without
/// the mark is not a signal.
pub fn is_own_wake(input: &str) -> bool {
    let squeezed = squeeze(input);
    let mut rest = squeezed.as_str();
    if rest.is_empty() {
        return false;
    }
    while !rest.is_empty() {
        if rest.starts_with("<hcfrom=") {
            let Some(end) = rest.find('>') else {
                return false;
            };
            rest = &rest[end + 1..];
        }
        let Some(r) = strip_marked_wake(rest) else {
            return false;
        };
        rest = r.strip_prefix("</hc>").unwrap_or(r);
    }
    true
}

/// Copies hc's state, known at `asked` ([`context::AskedAt`]), into terms.status with that time (only when it changed
/// and the stored status was known or written before it).
pub fn store_status(
    conn: &Connection,
    term: &str,
    peer: Peer,
    asked: context::AskedAt,
) -> Res<bool> {
    context::set_status(
        conn,
        term,
        peer.into(),
        context::StatusWrite::Changed(asked),
    )
}

/// The terminals that show and status print whose ledger state (terms.status) has not ended but which hc says ended or
/// does not know (when the watcher missed an hc event or was not running). Their state is read as gone when printed; the
/// ledger is not written (the JSON of show and status only reads; the watcher and delivery copy into the ledger). With
/// `job`, the terminals of that job, else of the jobs that have not ended (`only` narrows to one). Empty when hc cannot be
/// used or does not answer (printed as in the ledger).
pub fn gone_terms(
    l: &mut Ledger,
    env: &Env,
    job: Option<&str>,
    only: Option<&str>,
) -> std::collections::HashSet<String> {
    let names: Vec<String> = l
        .read(|tx| {
            let mut stmt = tx.prepare(&format!(
                "SELECT t.name FROM terms t JOIN jobs r ON r.name=t.job
                  WHERE t.status IS NOT '{gone}'
                    AND CASE WHEN ?1 IS NOT NULL THEN t.job=?1 ELSE r.state<>'done' AND (?2 IS NULL OR t.job=?2) END
                  ORDER BY t.name",
                gone = context::TermStatus::Gone
            ))?;
            let v = stmt
                .query_map(params![job, only], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(v)
        })
        .unwrap_or_default();
    if names.is_empty() {
        return Default::default();
    }
    let Ok(path) = hc::hc_path(env) else {
        return Default::default();
    };
    hc::gone_among(&path, &names)
        .unwrap_or_default()
        .into_iter()
        .collect()
}

fn record_all(
    l: &mut Ledger,
    messages: &[(i64, crate::message::MessageKind)],
    peer: Option<Peer>,
    d: &Delivery,
) -> Res<()> {
    l.write_quiet(|tx| {
        for (id, _) in messages {
            message::record_delivery(tx, *id, peer.map(Peer::word), d.attempt())?;
        }
        Ok(())
    })
}

/// Records a delivery that gave up on the lock, for the messages still undelivered. The delivery that holds the lock may
/// record its `sent` at any time, so the look and the rows are one write: no `busy` row comes after that `sent`.
fn record_busy(l: &mut Ledger, messages: &[(i64, MessageKind)], d: &Delivery) -> Res<()> {
    l.write_quiet(|tx| {
        for (id, _) in unsent_in(tx, messages)? {
            message::record_delivery(tx, id, None, d.attempt())?;
        }
        Ok(())
    })
}

/// The path of the delivery lock per recipient (characters of the terminal name other than letters, digits, `-` and `_`
/// become `_`).
pub(crate) fn deliver_lock_path(root: &Path, term: &str) -> PathBuf {
    let safe: String = term
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    root.join(names::LOCKS_DIR).join(format!("deliver-{safe}"))
}

/// Takes the delivery lock of the recipient (waits until a running delivery ends).
pub(crate) fn deliver_lock(root: &Path, term: &str) -> Res<File> {
    let path = deliver_lock_path(root, term);
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let f = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    f.lock()?;
    Ok(f)
}

/// Takes the delivery lock of the recipient without waiting; None when it is held.
pub(crate) fn try_deliver_lock(root: &Path, term: &str) -> Res<Option<File>> {
    let path = deliver_lock_path(root, term);
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let f = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Takes the delivery lock of the recipient, trying again until `max` has passed while it is held; None when it was held
/// all the time. A free lock is taken without a pause.
fn retry_deliver_lock(env: &Env, root: &Path, term: &str, max: Duration) -> Res<Option<File>> {
    if let Some(f) = try_deliver_lock(root, term)? {
        return Ok(Some(f));
    }
    // the test door after a first try that found it held (`BANTO_DEV_LOCK_HELD`, only with `BANTO_DEV=1`)
    if !max.is_zero()
        && env.dev_enabled()
        && let Some(h) = env.banto("DEV_LOCK_HELD")
    {
        crate::sys::dev_hold(Path::new(&h));
    }
    let end = Instant::now() + max;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        std::thread::sleep(LOCK_RETRY_POLL.min(left));
        if let Some(f) = try_deliver_lock(root, term)? {
            return Ok(Some(f));
        }
    }
}

/// Delivers all unread messages to one recipient at once. While holding the recipient's lock it drops the ones already
/// read or delivered, sends, records, then lets the lock go. When the target terminal has an SDK conversation, it uses
/// [`sdk::deliver`] (POST /input on the socket) instead of hc send. Messages to the banto are delivered only to an SDK
/// host (a terminal banto is woken by the watcher; `job` is not read).
pub fn deliver_to(
    l: &mut Ledger,
    env: &Env,
    job: &str,
    recipient: &str,
    messages: &[(i64, crate::message::MessageKind)],
) -> Res<Delivery> {
    deliver_inner(l, env, job, recipient, messages, false)
}

fn deliver_inner(
    l: &mut Ledger,
    env: &Env,
    job: &str,
    recipient: &str,
    messages: &[(i64, crate::message::MessageKind)],
    nudge: bool,
) -> Res<Delivery> {
    let banto = recipient == "banto";
    let target = if banto {
        l.read(|tx| context::banto_term(tx))?.map(|t| (t, None))
    } else {
        l.read(|tx| context::latest_term(tx, recipient, Some(job)))?
            .map(|t| (t.name, t.status))
    };
    // a lead row only when the job matches (even when an sdk job used the same terminal name before, the terminal's job is
    // delivered through hc)
    let conv = match &target {
        Some((t, _)) => l
            .read(|tx| sdk::sdk_conv(tx, t))?
            .filter(|c| c.job.is_none() || c.job.as_deref() == Some(job)),
        None => None,
    };
    if banto && conv.is_none() && !nudge {
        // when neither a watcher nor an SDK host can take it, keep an incident instead of staying quiet (it shows in status;
        // the message stays unread, and after register the watcher or the host's idle delivers it). A failure to keep it does
        // not change the delivery result (a lock wait or low space does not fail the post)
        let _ = l.write_quiet(|tx| context::note_banto_unreachable(tx));
        return Ok(Delivery::ToBanto);
    }
    let Some((term, stored)) = target else {
        let d = Delivery::Gone { term: None };
        record_all(l, messages, None, &d)?;
        return Ok(d);
    };
    let retry = if banto {
        let ms = env
            .banto("LOCK_RETRY_MS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(BANTO_LOCK_RETRY_MS);
        Duration::from_millis(ms)
    } else {
        Duration::ZERO
    };
    let Some(_lock) = retry_deliver_lock(env, &l.root, &term, retry)? else {
        let d = Delivery::Busy { term };
        record_busy(l, messages, &d)?;
        return Ok(d);
    };
    // whether the recipient's wait is waiting for messages; looked at before the reread (wait records the delivery before
    // it lets the lock go, so when the lock is free here, the reread below sees wait's record; a wait at its limit reads
    // once more and records inside this delivery lock, before it lets its lock go). When no wait holds it, the look
    // shares it until this delivery ends, so no wait begins between the look and the push (a banto has no wait for
    // messages: its wait has no job)
    let look = if banto {
        None
    } else {
        Some(wait::share_wait_lock(&l.root, job, recipient)?)
    };
    // do not send messages that were read or delivered while waiting for the lock (after the previous delivery sent and
    // recorded them)
    let messages = unsent(l, messages)?;
    if messages.is_empty() {
        return Ok(Delivery::AlreadyDone { term });
    }
    let messages = messages.as_slice();
    if matches!(look, Some(wait::WaitLook::Waiting)) {
        let d = Delivery::Waiting { term };
        record_all(l, messages, None, &d)?;
        return Ok(d);
    }
    // an agent stopped on its usage limit gets nothing (neither hc send nor an SDK input) until its next normal turn
    // clears the mark
    if let Some(role) = Role::from_addr(recipient) {
        let of_job = (!banto).then_some(job);
        if l.read(|tx| crate::alarm::is_limited(tx, &role, of_job))? {
            let d = Delivery::Limited { term };
            record_all(l, messages, None, &d)?;
            return Ok(d);
        }
    }
    if let Some(c) = &conv {
        let d = sdk::deliver(l, env, c, messages)?;
        record_all(l, messages, None, &d)?;
        return Ok(d);
    }
    let path = match hc::check(l, env) {
        Ok(info) => info.path,
        Err(f) => {
            let d = Delivery::Deferred(format!("hc unavailable: {}", f.msg));
            record_all(l, messages, None, &d)?;
            return Ok(d);
        }
    };
    let agent = l.read(|tx| context::term_pid(tx, &term))?;
    let live = hc::get_state(&path, &term, agent);
    if let Some((p, at)) = live {
        l.write_quiet(|tx| store_status(tx, &term, p, at))?;
    }
    let live = live.map(|(p, _)| p);
    let peer = live.or_else(|| stored.and_then(context::TermStatus::peer));
    let d = match peer {
        None => Delivery::Deferred("hc get did not answer and the ledger has no state".into()),
        Some(Peer::Working) => Delivery::Working { term: term.clone() },
        Some(Peer::Blocked) => Delivery::Blocked { term: term.clone() },
        // an agent that died in its live terminal: nothing is sent into the shell, and the stale notice comes as early
        // as for an ended terminal
        Some(Peer::Gone | Peer::Dead) => Delivery::Gone {
            term: Some(term.clone()),
        },
        // the recipient is a role, started on the kind of the config (a terminal banto is not sent to)
        Some(p @ (Peer::Idle | Peer::Done | Peer::Other)) => {
            let kind = crate::config::Config::load(env).agent_kind(env)?;
            let (d, sent) = send(l, env, &path, &term, p, messages, kind)?;
            record_all(l, &sent, peer, &d)?;
            return Ok(d);
        }
    };
    record_all(l, messages, peer, &d)?;
    Ok(d)
}

/// Of `messages`, the ones still unread and not delivered (a read, a withdrawal or another delivery since they were
/// picked drops them).
fn unsent(l: &mut Ledger, messages: &[(i64, MessageKind)]) -> Res<Vec<(i64, MessageKind)>> {
    l.read(|tx| unsent_in(tx, messages))
}

/// [`unsent`] inside a transaction.
fn unsent_in(conn: &Connection, messages: &[(i64, MessageKind)]) -> Res<Vec<(i64, MessageKind)>> {
    let mut keep = Vec::new();
    for (id, kind) in messages {
        let unread = message::get_message(conn, *id)?
            .is_some_and(|m| m.state == message::MessageState::Unread);
        if unread && !was_sent(conn, *id)? {
            keep.push((*id, *kind));
        }
    }
    Ok(keep)
}

/// Wakes the banto after ui answered a ledger ask (after the commit of `bnt ask answer`). Only an SDK banto (an open conv
/// with surface sdk at the registered terminal; told apart the same way as [`deliver_inner`]) gets the wake text. A
/// terminal banto is not woken (it cannot put asks; unread answers show in its next inbox). A failure keeps the answer's
/// record.
pub fn wake_ask(l: &mut Ledger, env: &Env, id: i64) -> Res<Delivery> {
    Ok(wake_asks(l, env, None, Some(id))?.unwrap_or_else(|| {
        Delivery::Deferred(
            "no ask to wake for (already read, or already woken in this conversation)".into(),
        )
    }))
}

/// The body of [`wake_ask`] and `sdk::after_idle`. `term` is the terminal that reported idle (nothing when it is not the
/// banto's terminal), else the registered banto's terminal. None or deferred when there is no ask to wake for or the
/// banto is not SDK.
pub(crate) fn wake_asks(
    l: &mut Ledger,
    env: &Env,
    term: Option<&str>,
    only: Option<i64>,
) -> Res<Option<Delivery>> {
    if l.read(|tx| context::banto_term(tx))?.is_none() {
        return Ok(Some(Delivery::Gone { term: None }));
    }
    // even when the registration is the conversation's hc address, wake that conversation (the match and the lock use the
    // conversation's terminal name)
    let c = l.read(|tx| crate::ask::banto_sdk_conv(tx))?;
    if term.is_some_and(|t| c.as_ref().is_none_or(|c| t != c.term)) {
        return Ok(None);
    }
    let Some(c) = c else {
        return Ok(Some(Delivery::Deferred(
            "a banto not on the SDK is not woken (it shows in the next inbox)".into(),
        )));
    };
    let banto = c.term.clone();
    if l.read(|tx| crate::ask::to_wake(tx, &c.session_id, only))?
        .is_empty()
    {
        return Ok(None);
    }
    // a banto stopped on its usage limit is not woken: the ask stays un-woken, and the idle after its next normal turn
    // (sdk::after_idle) wakes it
    if l.read(|tx| crate::alarm::is_limited(tx, &Role::Banto, None))? {
        return Ok(Some(Delivery::Limited { term: banto }));
    }
    let Some(_lock) = try_deliver_lock(&l.root, &banto)? else {
        return Ok(Some(Delivery::Busy { term: banto }));
    };
    sdk::pass_asks(l, env, &c, only)
}

/// The recipient's input box (from the `hc read` screen).
enum Input {
    /// empty, text that is not bnt's signal (a person's draft and a Claude Code suggestion cannot be told apart), or a
    /// kind whose screen is not read: send without clearing
    Clear,
    /// only bnt's own signal is left (clear it with ctrl+u, then send)
    OwnWake,
    /// the text between the rules does not start with `❯` (do not clear, do not send)
    Draft,
    /// no input box of the agent on the screen (only a shell is left, or a prompt is up), or the screen cannot be read:
    /// do not send, so that the signal is not typed into a shell (the watcher's redelivery passes it later)
    NoBox,
}

fn input_of(path: &Path, term: &str, kind: crate::agent::AgentKind) -> Input {
    let Some(screen) = hc::read_screen(path, term) else {
        return Input::NoBox;
    };
    match crate::agent::input_box(kind, &screen) {
        crate::agent::InputBox::Text(t) if t.is_empty() => Input::Clear,
        crate::agent::InputBox::Text(t) if is_own_wake(&t) => Input::OwnWake,
        // a person's draft and a Claude Code suggestion (faint text) cannot be told apart in hc read's text, so send without
        // clearing: while a person types, hc waits up to 60 seconds from the last key and pastes after the draft (the person's
        // text stays); a suggestion is replaced by the pasted text
        crate::agent::InputBox::Text(_) => Input::Clear,
        // the `!` of bash mode and the like: do not send, so that it cannot run together with a half-typed command
        crate::agent::InputBox::Unreadable(_) => Input::Draft,
        crate::agent::InputBox::Missing => Input::NoBox,
        crate::agent::InputBox::NotRead => Input::Clear,
    }
}

/// Sends with `--if idle` to an idle recipient, and without `--if` to one whose turn ended (done) or that has no status
/// (hc refuses while it waits for a permission). Before sending it reads the input box: when only bnt's own signal is
/// there it clears it with ctrl+u; when it does not start with `❯`, or there is no input box, it does not send. Other
/// text is not cleared. Right before each hc send it reads the messages again ([`unsent`]): the reader (`bnt inbox`, a
/// wait) does not take the delivery lock, so a message read during the hc calls before (get, read, keys) is not sent.
/// Returns the delivery and the messages to record it for (none when all were read meanwhile).
fn send(
    l: &mut Ledger,
    env: &Env,
    path: &Path,
    term: &str,
    peer: Peer,
    messages: &[(i64, MessageKind)],
    kind: crate::agent::AgentKind,
) -> Res<(Delivery, Vec<(i64, MessageKind)>)> {
    let term = term.to_string();
    match input_of(path, &term, kind) {
        Input::Draft => return Ok((Delivery::Draft { term }, messages.to_vec())),
        Input::NoBox => {
            let d = Delivery::Deferred(format!(
                "the agent's input box is not on the screen of {term} (only a shell, or a prompt)"
            ));
            return Ok((d, messages.to_vec()));
        }
        Input::OwnWake => {
            // send even when the keys cannot be pressed (it is only pasted after the leftover signal; no person's text mixes in)
            let _ = hc::press(path, &term, crate::agent::profile(kind).clear_input_key);
        }
        Input::Clear => {}
    }
    // the test door between the hc calls above and the reread (`BANTO_DEV_DELIVER_HOLD`, only with `BANTO_DEV=1`)
    if env.dev_enabled()
        && let Some(h) = env.banto("DEV_DELIVER_HOLD")
    {
        crate::sys::dev_hold(Path::new(&h));
    }
    let mut messages = unsent(l, messages)?;
    if messages.is_empty() {
        return Ok((Delivery::AlreadyDone { term }, messages));
    }
    let mut out = if peer == Peer::Idle {
        hc::send_if_idle(path, &term, &wake_text(&messages))
    } else {
        hc::send_plain(path, &term, &wake_text(&messages))
    };
    // the turn ended (done) between seeing idle and the send, and so on: read the state again, and when not working, send
    // once without --if (reading the messages again after that hc get)
    if out == SendOutcome::Mismatch && peer == Peer::Idle {
        let agent = l.read(|tx| context::term_pid(tx, &term))?;
        out = match hc::get_peer(path, &term, agent) {
            Some(Peer::Done | Peer::Other) => {
                messages = unsent(l, &messages)?;
                if messages.is_empty() {
                    return Ok((Delivery::AlreadyDone { term }, messages));
                }
                hc::send_plain(path, &term, &wake_text(&messages))
            }
            Some(Peer::Blocked) => SendOutcome::Blocked,
            Some(Peer::Gone | Peer::Dead) => SendOutcome::Gone,
            Some(Peer::Idle | Peer::Working) | None => SendOutcome::Mismatch,
        };
    }
    let d = match out {
        SendOutcome::Sent => Delivery::Sent { term },
        SendOutcome::Mismatch => Delivery::Working { term },
        SendOutcome::Blocked => Delivery::Blocked { term },
        SendOutcome::Gone => Delivery::Gone { term: Some(term) },
        SendOutcome::Failed(why) => Delivery::Deferred(why),
    };
    Ok((d, messages))
}

/// Delivers one posted message (at the end of post). For a working recipient, the look after 3 seconds goes to a child
/// process.
pub fn deliver_posted(l: &mut Ledger, env: &Env, id: i64) -> Res<Delivery> {
    let m = l
        .read(|tx| message::get_message(tx, id))?
        .ok_or_else(|| Fail::internal(format!("posted message {id} not found")))?;
    if m.recipient == "banto" {
        // a bundled (ordinary) info does not wake the banto (the same as the watcher; `message::wakes_banto`). A banto that is
        // not SDK is woken by the watcher
        if !l.read(|tx| message::wakes_banto(tx, m.id, m.kind, &m.body))? {
            return Ok(Delivery::Bundled);
        }
    }
    let d = deliver_to(l, env, &m.job, &m.recipient, &[(m.id, m.kind)])?;
    if matches!(d, Delivery::Working { .. }) {
        // a failure leaves the post a success (the recipient's Stop hook passes it)
        let recheck = env
            .banto("RECHECK_MS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(RECHECK_MS);
        let _ = spawn_redeliver(env, &[id], recheck);
    }
    Ok(d)
}

/// Whether it was delivered (`message::delivered_sql`: a `sent` row and no `returned` row after it). Delivered messages
/// are not delivered again.
pub fn was_sent(conn: &Connection, id: i64) -> Res<bool> {
    Ok(conn
        .query_row(
            concat!(
                "SELECT ",
                message::delivered_sql!(),
                " FROM messages m WHERE m.id=?1"
            ),
            params![id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// The recipient ended its continued turn past the Stop block with `ids` still unread: the wake it got did not make it
/// read them, so each delivered one gets a `returned` row and is undelivered again. It is redelivered only by time
/// ([`Pending::at_once`]), and the stale notice names it once. The Stop hook of a lead, worker or reviewer calls it, and
/// [`hand_back_lost_waits`] for the messages of a wait that was killed.
pub fn hand_back(conn: &Connection, ids: &[i64]) -> Res<()> {
    for id in ids {
        if was_sent(conn, *id)? {
            message::record_delivery(conn, *id, None, Attempt::Returned)?;
        }
    }
    Ok(())
}

/// A wait that was killed before it printed (a `bnt wait` in the background whose shell was killed; Mail.qnt
/// DeadWaitFound): the messages it took are sent ([`wait::WAIT_PEER`]) and unread, and nothing delivers them again.
/// Finds them (the last attempt is the wait's `sent`, at least one watcher minute ago, of a job not held) whose
/// recipient holds no wait lock and is idle in the ledger (terms.status idle or done: its turn ended), and hands them
/// back ([`hand_back`]). Returns their IDs for the caller to redeliver at once, minus those pushed [`REDELIVER_MAX`]
/// times ([`Pending::capped`]: the stale notice names them instead). A recipient that is working or waits is left alone
/// (its print, its Stop hook or its wait reads them).
pub fn hand_back_lost_waits(l: &mut Ledger, now: i64, minute_ms: i64) -> Res<Vec<i64>> {
    let rows: Vec<(i64, String, String)> = l.read(|tx| {
        let mut stmt = tx.prepare(&format!(
            "SELECT m.id, m.job, m.recipient FROM messages m
              WHERE {SENT_UNREAD_WHERE}
                AND (SELECT d.peer_status || ' ' || d.result FROM deliveries d WHERE d.message=m.id
                      ORDER BY d.at DESC, d.rowid DESC LIMIT 1) = ?1
                AND (SELECT max(d.at) FROM deliveries d WHERE d.message=m.id) <= ?2
                AND NOT EXISTS (SELECT 1 FROM jobs r WHERE r.name=m.job AND r.state='{held}')
              ORDER BY m.id",
            held = crate::records::JobState::Held
        ))?;
        let v = stmt
            .query_map(
                params![
                    format!("{} {}", wait::WAIT_PEER, Attempt::Sent),
                    now - minute_ms
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    })?;
    let mut lost = Vec::new();
    for (id, job, recipient) in rows {
        if wait::waiting_for_message(&l.root, &job, &recipient) {
            continue;
        }
        let idle = l
            .read(|tx| context::latest_term(tx, &recipient, Some(&job)))?
            .and_then(|t| t.status)
            .is_some_and(|s| matches!(s, context::TermStatus::Idle | context::TermStatus::Done));
        if idle {
            lost.push(id);
        }
    }
    if lost.is_empty() {
        return Ok(lost);
    }
    l.write_quiet(|tx| hand_back(tx, &lost))?;
    let capped: Vec<i64> = l
        .read(|tx| undelivered(tx, None, None))?
        .into_iter()
        .filter(|p| p.capped())
        .map(|p| p.id)
        .collect();
    lost.retain(|id| !capped.contains(id));
    Ok(lost)
}

/// An undelivered message ([`undelivered`]).
#[derive(Debug, Clone)]
pub struct Pending {
    pub id: i64,
    pub kind: crate::message::MessageKind,
    pub job: String,
    pub recipient: String,
    pub created_at: i64,
    /// the number of attempts (deliveries rows but `busy`, which never reached the recipient's state: it sets neither
    /// the attempts nor the last one, so it moves no redelivery)
    pub attempts: i64,
    /// the number of `sent` attempts (pushes that gave the recipient a turn; [`REDELIVER_MAX`])
    pub sent: i64,
    /// when the last attempt was
    pub last_at: Option<i64>,
    /// the result of the last attempt (deliveries.result)
    pub last_result: Option<Attempt>,
    /// sent but unread, and the recipient's terminal is gone ([`dead_sent`]); never redelivered, only named by the
    /// stale notice
    pub dead_sent: bool,
}

impl Pending {
    /// At the last attempt the recipient's terminal had ended or was missing (`gone`).
    pub fn recipient_gone(&self) -> bool {
        self.dead_sent || self.last_result == Some(Attempt::Gone)
    }

    /// It was pushed [`REDELIVER_MAX`] times and is still undelivered: no path pushes it again on its own. A
    /// [`dead_sent`] message is not capped: it is never pushed, and the stale notice names it as gone.
    pub fn capped(&self) -> bool {
        !self.dead_sent && self.sent >= REDELIVER_MAX
    }

    /// Whether a path that does not wait for the intervals may deliver it now (an idle event, the end of a Stop or of a
    /// bnt call, an SDK host's idle): any undelivered message but one that Stop handed back ([`hand_back`]: its last
    /// attempt is `returned`) before [`next_due`]. An agent that ends its turns without reading is then woken at the
    /// intervals (1, 2, 5, 10, 20 minutes, counting the sent and returned attempts), not at the speed of its turns.
    /// Never for a message past [`REDELIVER_MAX`] ([`next_due`] is None).
    pub fn at_once(&self, now: i64, minute_ms: i64) -> bool {
        next_due(self, minute_ms)
            .is_some_and(|t| self.last_result != Some(Attempt::Returned) || t <= now)
    }
}

/// The messages of a job that has not ended, not to the banto (`m` is the messages alias). Messages to workers and
/// reviewers of discarded tasks (removed_at set by `cleanup --discard` and so on) are left out (nobody is left to
/// deliver to).
macro_rules! open_job_sql {
    () => {
        concat!(
            "m.recipient<>'banto'
   AND EXISTS (SELECT 1 FROM jobs r WHERE r.name=m.job AND r.state<>'",
            crate::lifecycle::done_lit!(),
            "')
   AND NOT EXISTS (SELECT 1 FROM tasks k WHERE k.job=m.job AND k.removed_at IS NOT NULL
     AND m.recipient IN ('worker:' || k.task, 'reviewer:' || k.task))"
        )
    };
}

/// The condition for undelivered (`m` is the messages alias): [`open_job_sql`], no read, not withdrawn (superseded) and
/// no delivered attempt.
pub const UNDELIVERED_WHERE: &str = concat!(
    open_job_sql!(),
    " AND ",
    message::unread_sql!(),
    " AND ",
    message::not_sent_sql!()
);

/// The condition for sent but unread: [`open_job_sql`], no read, not withdrawn, and delivered.
const SENT_UNREAD_WHERE: &str = concat!(
    open_job_sql!(),
    " AND ",
    message::unread_sql!(),
    " AND ",
    message::delivered_sql!()
);

/// Undelivered messages by ID; with `sender` or `job`, only those of that sender or job.
pub fn undelivered(
    conn: &Connection,
    sender: Option<&str>,
    job: Option<&str>,
) -> Res<Vec<Pending>> {
    pending_where(conn, UNDELIVERED_WHERE, sender, job)
}

/// The sent messages still unread whose recipient's terminal is gone (no terminal row, or the latest one ended): no
/// delivery will come and its wait cannot read them, so the stale notice names them once ([`stale_due`]).
pub fn dead_sent(conn: &Connection) -> Res<Vec<Pending>> {
    let mut out = Vec::new();
    for p in pending_where(conn, SENT_UNREAD_WHERE, None, None)? {
        let gone = context::latest_term(conn, &p.recipient, Some(&p.job))?
            .is_none_or(|t| t.status == Some(context::TermStatus::Gone));
        if gone {
            out.push(Pending {
                dead_sent: true,
                ..p
            });
        }
    }
    Ok(out)
}

fn pending_where(
    conn: &Connection,
    cond: &str,
    sender: Option<&str>,
    job: Option<&str>,
) -> Res<Vec<Pending>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT m.id, m.kind, m.job, m.recipient, m.created_at,
           (SELECT count(*) FROM deliveries d WHERE d.message=m.id AND d.result<>'{busy}'),
           (SELECT count(*) FROM deliveries d WHERE d.message=m.id AND d.result='{sent}'),
           (SELECT max(at) FROM deliveries d WHERE d.message=m.id AND d.result<>'{busy}'),
           (SELECT result FROM deliveries d WHERE d.message=m.id AND d.result<>'{busy}' ORDER BY at DESC, rowid DESC LIMIT 1)
         FROM messages m WHERE {cond}
           AND (?1 IS NULL OR m.sender=?1) AND (?2 IS NULL OR m.job=?2)
         ORDER BY m.id",
        sent = Attempt::Sent,
        busy = Attempt::Busy
    ))?;
    let rows = stmt
        .query_map(params![sender, job], |r| {
            Ok(Pending {
                id: r.get(0)?,
                kind: r.get(1)?,
                job: r.get(2)?,
                recipient: r.get(3)?,
                created_at: r.get(4)?,
                attempts: r.get(5)?,
                sent: r.get(6)?,
                last_at: r.get(7)?,
                last_result: r.get(8)?,
                dead_sent: false,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// When the watcher delivers again next: 1 minute after the post without attempts, else 1, 2, 5, 10, 20 minutes after
/// the last attempt (after the nth attempt the nth interval; from the 5th on, every 20 minutes). None (never) once it
/// was pushed [`REDELIVER_MAX`] times ([`Pending::capped`]): the one judgment every path that pushes on its own uses.
pub fn next_due(p: &Pending, minute_ms: i64) -> Option<i64> {
    if p.capped() {
        return None;
    }
    let n = usize::try_from(p.attempts.max(1)).unwrap_or(usize::MAX);
    let gap = REDELIVER_MINUTES[(n - 1).min(REDELIVER_MINUTES.len() - 1)];
    Some(p.last_at.unwrap_or(p.created_at) + gap * minute_ms)
}

/// Whether an undelivered message is past [`STALE_MINUTES`], or past [`GONE_STALE_MINUTES`] when the recipient's
/// terminal had ended at the last attempt (waiting does not deliver it, so tell early).
pub fn is_stale(p: &Pending, now: i64, minute_ms: i64) -> bool {
    let limit = if p.recipient_gone() {
        GONE_STALE_MINUTES
    } else {
        STALE_MINUTES
    };
    now - p.created_at >= limit * minute_ms
}

/// The watcher's "1 minute" in ms ([`MINUTE_MS`]; tests shorten it with `BANTO_WATCH_MINUTE_MS`). The unit of the
/// redelivery intervals and of the stale notice, for the terminal watcher and `bnt sdk tick` alike
pub fn minute_ms(env: &Env) -> i64 {
    env.banto(names::WATCH_MINUTE_MS_VAR)
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(MINUTE_MS)
        .max(1)
}

/// The undelivered message the watcher redelivers and the stale notice looks at: [`undelivered`] minus message to a held
/// job ([`unheld`]). `bnt status` still shows it as undelivered
pub fn watched_undelivered(conn: &Connection) -> Res<Vec<Pending>> {
    unheld(conn, undelivered(conn, None, None)?)
}

/// `list` minus message to a held job (holding is how the banto chose to stop it; reopen hands the unread over at
/// launch)
fn unheld(conn: &Connection, list: Vec<Pending>) -> Res<Vec<Pending>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT name FROM jobs WHERE state='{}'",
        crate::records::JobState::Held
    ))?;
    let held = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
    Ok(list
        .into_iter()
        .filter(|p| !held.contains(&p.job))
        .collect())
}

/// The message the stale notice already woke the banto for: meta [`names::STALE_WOKEN_META`] for the time limits,
/// [`names::CAPPED_WOKEN_META`] for [`REDELIVER_MAX`] (once per message each)
fn stale_woken(conn: &Connection, key: &str) -> Res<std::collections::HashSet<i64>> {
    let v = crate::ledger::meta_get(conn, key)?;
    Ok(v.and_then(|v| serde_json::from_str::<Vec<i64>>(&v).ok())
        .unwrap_or_default()
        .into_iter()
        .collect())
}

/// The message due for the stale notice at `now` ([`watched_undelivered`] and the [`dead_sent`] of jobs not held): one
/// pushed [`REDELIVER_MAX`] times ([`Pending::capped`]) and not yet woken for as such, or another one that [`is_stale`]
/// and not yet woken for
pub fn stale_due(conn: &Connection, now: i64, minute_ms: i64) -> Res<Vec<Pending>> {
    let woken = stale_woken(conn, names::STALE_WOKEN_META)?;
    let capped = stale_woken(conn, names::CAPPED_WOKEN_META)?;
    let mut due = watched_undelivered(conn)?;
    due.extend(unheld(conn, dead_sent(conn)?)?);
    due.sort_by_key(|p| p.id);
    Ok(due
        .into_iter()
        .filter(|p| {
            if p.capped() {
                !capped.contains(&p.id)
            } else {
                is_stale(p, now, minute_ms) && !woken.contains(&p.id)
            }
        })
        .collect())
}

/// A stale notice that is due: the message and the lines to give the banto
#[derive(Debug, Clone)]
pub struct StaleWake {
    pub message: Vec<Pending>,
    pub lines: Vec<String>,
}

/// The stale notice due at `now` ([`stale_due`] and its text, `hook::stale_reason`), or None. The judgment of the
/// terminal watcher and `bnt sdk tick` (`wake::due`); both mark with [`mark_stale_woken`] (`wake::mark`) only after the
/// wake was given (exit 2, Posted).
/// The mark is one meta row, so a change of the banto's kind does not notify again.
pub fn stale_wake(conn: &Connection, now: i64, minute_ms: i64) -> Res<Option<StaleWake>> {
    let due = stale_due(conn, now, minute_ms)?;
    if due.is_empty() {
        return Ok(None);
    }
    let lines = vec![marked(&crate::hook::stale_reason(&due).join("\n"))];
    Ok(Some(StaleWake {
        message: due,
        lines,
    }))
}

/// Remember that the stale notice woke the banto for `message`, under the mark of its kind ([`stale_woken`]; marks of
/// message no longer unread are dropped; a message that is delivered and then handed back keeps its mark, so it is
/// named once)
pub fn mark_stale_woken(conn: &Connection, message: &[Pending]) -> Res<()> {
    let (capped, stale): (Vec<&Pending>, Vec<&Pending>) = message.iter().partition(|p| p.capped());
    mark_woken(conn, names::CAPPED_WOKEN_META, &capped)?;
    mark_woken(conn, names::STALE_WOKEN_META, &stale)
}

fn mark_woken(conn: &Connection, key: &str, message: &[&Pending]) -> Res<()> {
    let mut woken = stale_woken(conn, key)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT m.id FROM messages m WHERE {}",
        message::UNREAD_WHERE
    ))?;
    let live: std::collections::HashSet<i64> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    woken.retain(|id| live.contains(id));
    woken.extend(message.iter().map(|p| p.id));
    let mut list: Vec<i64> = woken.into_iter().collect();
    list.sort();
    crate::ledger::meta_put(conn, key, &serde_json::json!(list).to_string())
}

/// Once at the end of every bnt call: hands the undelivered messages it sent (not to the banto) to a child process and
/// does not wait. Only for bound writers (banto, lead, worker, reviewer). Messages with an attempt within `gap_ms` are
/// skipped. Returns the IDs it handed off.
pub fn spawn_own_pending(l: &mut Ledger, env: &Env, gap_ms: i64) -> Res<Vec<i64>> {
    let ctx = l.read(|tx| context::resolve(tx, env))?;
    let (Some(role), Binding::Bound) = (&ctx.role, &ctx.binding) else {
        return Ok(vec![]);
    };
    let job = match role {
        Role::Banto | Role::Ui => None,
        _ => Some(ctx.job_name()?.to_string()),
    };
    let now = timefmt::now_ms();
    let minute = minute_ms(env);
    let ids: Vec<i64> = l
        .read(|tx| undelivered(tx, Some(&role.addr()), job.as_deref()))?
        .into_iter()
        .filter(|p| p.last_at.is_none_or(|t| now - t >= gap_ms) && p.at_once(now, minute))
        .map(|p| p.id)
        .collect();
    spawn_redeliver(env, &ids, 0)?;
    Ok(ids)
}

/// [`spawn_own_pending`] at the end of the command line (failures are dropped; no ledger is made at a root without one;
/// the ledger lock is waited for only briefly).
pub fn flush_own(env: &Env) {
    let Ok(root) = env.state_root() else { return };
    let Ok(Some(mut l)) = Ledger::open_existing(&root) else {
        return;
    };
    if l.conn
        .busy_timeout(Duration::from_millis(OWN_FLUSH_BUSY_MS))
        .is_err()
    {
        return;
    }
    let _ = spawn_own_pending(&mut l, env, OWN_FLUSH_GAP_MS);
}

/// (job, recipient)
type Group = (String, String);

/// Delivers the undelivered messages again, grouped per recipient (read and delivered ones are skipped; messages to the
/// banto only for an SDK host).
pub fn redeliver(l: &mut Ledger, env: &Env, ids: &[i64]) -> Res<Vec<Delivery>> {
    let mut rows: Vec<MessageRow> = Vec::new();
    for id in ids {
        if let Some(m) = l.read(|tx| message::get_message(tx, *id))?
            && m.state == message::MessageState::Unread
            && !l.read(|tx| was_sent(tx, *id))?
        {
            rows.push(m);
        }
    }
    let mut groups: Vec<(Group, Vec<(i64, MessageKind)>)> = Vec::new();
    for m in rows {
        // messages to the banto are grouped into one across jobs (the recipient does not depend on the job; for a banto that
        // is not SDK, deliver_to leaves it to the watcher)
        let job = if m.recipient == "banto" {
            String::new()
        } else {
            m.job.clone()
        };
        let key = (job, m.recipient.clone());
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => v.push((m.id, m.kind)),
            None => groups.push((key, vec![(m.id, m.kind)])),
        }
    }
    let mut out = Vec::new();
    for ((job, recipient), messages) in groups {
        out.push(deliver_to(l, env, &job, &recipient, &messages)?);
    }
    Ok(out)
}

/// Hands the redelivery to a child process and does not wait (`bnt hook redeliver`). Its stdin and stdout are closed and
/// it gets its own process group (it does not hold on to the hook's output pipe).
pub fn spawn_redeliver(env: &Env, ids: &[i64], delay_ms: u64) -> Res<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut c = crate::sys::bnt_cmd(env)?;
    c.args(["hook", "redeliver", "--delay-ms", &delay_ms.to_string()])
        .args(ids.iter().map(i64::to_string));
    let child = crate::sys::spawn_detached(env, &mut c, crate::sys::Detach::Group)?;
    trace_redeliver(env, &format!("spawn {}", child.id()));
    Ok(())
}

/// For tests: a file that gets one line per redelivery child it started (`spawn <pid>`) and ended (`done <pid>`)
/// (`BANTO_DEV_REDELIVER_LOG` works only with `BANTO_DEV=1`). Tests check "not sent" only after every child ended (no
/// fixed wait). Write failures are dropped. Several processes append to the same file, so the text and the newline go in
/// one write (`writeln!` splits them into two writes, and lines of two writers mix as in "72465done 72465").
pub fn trace_redeliver(env: &Env, line: &str) {
    use std::io::Write as _;
    if !env.dev_enabled() {
        return;
    }
    let Some(path) = env.banto("DEV_REDELIVER_LOG") else {
        return;
    };
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(format!("{line}\n").as_bytes());
    }
}

/// The body of `bnt hook redeliver` (waits, then delivers again).
pub fn run_redeliver(env: &Env, ids: &[i64], delay_ms: u64) -> Res<()> {
    std::thread::sleep(Duration::from_millis(delay_ms));
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(());
    };
    redeliver(&mut l, env, ids)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_text_is_recognized() {
        let one = wake_text(&[(16, MessageKind::Answer)]);
        assert!(one.starts_with(&format!("{BIN} new message: ")), "{one}");
        assert!(is_own_wake(&one));
        let two = wake_text(&[(1, MessageKind::Answer), (2, MessageKind::Request)]);
        assert!(is_own_wake(&two));
        // two signals left, the hc wrap, spaces dropped by wrapping
        assert!(is_own_wake(&format!("{one}{two}")));
        assert!(is_own_wake(&format!("<hc from=\"t1 lead\">{one}</hc>")));
        assert!(is_own_wake(&one.replace(' ', "")));
        // with the mark the words do not matter (the count is the characters, without spaces, of the text before the mark)
        assert!(is_own_wake(
            "bnt message: answer 3. read with bnt inbox [bnt:wake 35]"
        ));
    }

    #[test]
    fn marked_text_of_any_form_is_recognized() {
        // a text that does not start with bnt, and one of several lines (the stale and rewake wakes)
        assert!(is_own_wake(&marked("The user answered these asks:\n- a1")));
        assert!(is_own_wake(&marked(&format!("{BIN} undelivered:\n- 2"))));
    }

    #[test]
    fn other_text_is_a_draft() {
        let one = wake_text(&[(16, MessageKind::Answer)]);
        for t in [
            "",
            "hello",
            "read the bnt messages and go on",
            &format!("{one} and also"),
            &format!("wait{one}"),
            &format!("{BIN} messages: something. read with {BIN} inbox"),
        ] {
            assert!(!is_own_wake(t), "{t}");
        }
    }
}
