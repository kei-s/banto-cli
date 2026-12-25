//! `bnt status --json --follow`: stays open and prints the whole status as one JSON line when it starts and again each
//! time it changes (the line kinds, the bounds and how a reader connects again: "The status stream" in
//! docs/reference/machine-codes.md).
//!
//! - One ledger connection stays open, but no read transaction (an open one would stop the WAL checkpoint). It sleeps
//!   until the WAL file is written ([`sys::WriteWatch`]), asks SQLite whether another connection committed (`PRAGMA
//!   data_version`), and builds the status again only when one did
//! - The write of the WAL comes before its commit can be seen, and the commit itself (in shared memory) gives no event.
//!   So after a write it looks again every [`SETTLE_STEP_MS`] for [`SETTLE_MS`]
//! - What the WAL does not tell is checked every [`TICK_MS`]: a wake that was missed, the VERIFY slot queue, dead Agent
//!   SDK hosts, the hooks of permission prompts and the lines of `hc events`. A build every [`FULL_MS`] finds the rest
//!   (the alarms that begin by time alone)
//! - A line goes out only when the status differs in something other than the values that move with time ([`stable`])
//! - It ends by itself: the reader closed the pipe, a signal ([`sys::catch_stop_signals`]), or an [`End`]

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::params;
use serde_json::{Value, json};

use crate::context;
use crate::env::Env;
use crate::error::Res;
use crate::hc;
use crate::ledger::Ledger;
use crate::workers::Stray;
use crate::{deliver, jsonout, names, perm, sdk, slotq, sys, timefmt};

/// The key that tells the kinds of lines apart.
pub const STREAM_KEY: &str = "stream";
/// How long it looks for the commit after the WAL was written, and how often (ms).
pub const SETTLE_MS: u64 = 200;
pub const SETTLE_STEP_MS: u64 = 5;
/// How often it looks for a commit when the WAL cannot be watched (ms).
pub const POLL_MS: u64 = 50;
/// The shortest time between two builds (ms): the first change of a burst goes out at once, the next ones together.
pub const GAP_MS: u64 = 100;
/// How often what the WAL does not tell is checked, and the most often hc is asked (ms).
pub const TICK_MS: u64 = 1000;
/// The longest time without a build (ms): an alarm that begins by time alone is on stdout within 30 seconds.
pub const FULL_MS: u64 = 25_000;
/// The longest time without a line (ms).
pub const HEARTBEAT_MS: u64 = 15_000;

/// What hc said for one status.
#[derive(Debug, Clone, Default)]
pub(crate) struct HcSeen {
    /// the terminals that ended or that hc does not know
    pub(crate) gone: HashSet<String>,
    /// None when hc did not answer or was not asked
    pub(crate) strays: Option<Vec<Stray>>,
}

/// How a status gets what hc knows.
#[derive(Debug, Clone, Copy)]
pub(crate) enum HcLook<'a> {
    /// `--no-hc`
    Skip,
    Ask,
    /// what it said a moment ago
    Keep(&'a HcSeen),
}

/// Why the stream ends with an `end` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// the installed bnt is another release now
    ReleaseSwitched,
    /// the ledger is another file now
    LedgerReplaced,
}

impl End {
    fn word(self) -> &'static str {
        match self {
            End::ReleaseSwitched => "release-switched",
            End::LedgerReplaced => "ledger-replaced",
        }
    }
}

/// What the stream started with: the installed release (the target of its symlink) and the ledger file (device, inode).
struct Origin {
    link: Option<PathBuf>,
    release: Option<PathBuf>,
    db: PathBuf,
    file: Option<(u64, u64)>,
}

fn file_id(p: &Path) -> Option<(u64, u64)> {
    std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
}

impl Origin {
    fn of(l: &Ledger, env: &Env) -> Origin {
        let link = env.home().ok().map(|h| h.join(names::BIN_LINK_REL));
        let db = Ledger::db_path(&l.root);
        Origin {
            release: link.as_ref().and_then(|p| std::fs::read_link(p).ok()),
            link,
            file: file_id(&db),
            db,
        }
    }

    /// A missing link or file is not a switch yet: the new one is still to come.
    fn end(&self) -> Option<End> {
        let release = self.link.as_ref().and_then(|p| std::fs::read_link(p).ok());
        if release.is_some() && release != self.release {
            return Some(End::ReleaseSwitched);
        }
        let file = file_id(&self.db);
        (file.is_some() && file != self.file).then_some(End::LedgerReplaced)
    }
}

struct Times {
    gap: Duration,
    tick: Duration,
    full: Duration,
    heartbeat: Duration,
}

impl Times {
    fn of(env: &Env) -> Times {
        let ms = |k: &str, d: u64| {
            Duration::from_millis(env.banto(k).and_then(|v| v.parse().ok()).unwrap_or(d))
        };
        Times {
            gap: ms(names::FOLLOW_GAP_MS_VAR, GAP_MS),
            tick: ms(names::FOLLOW_TICK_MS_VAR, TICK_MS),
            full: ms(names::FOLLOW_FULL_MS_VAR, FULL_MS),
            heartbeat: ms(names::FOLLOW_HEARTBEAT_MS_VAR, HEARTBEAT_MS),
        }
    }
}

/// The status without the values that move with time alone; two statuses with the same rest are the same to a reader.
fn stable(v: &Value) -> Value {
    let mut v = v.clone();
    if let Some(m) = v.as_object_mut() {
        m.remove("generated_at");
        m.remove("timing_ms");
    }
    if let Some(q) = v.get_mut("verify_queue") {
        drop_key(q, "left_ms");
    }
    if let Some(a) = v.get_mut("alarms") {
        // the minutes and the free MB; kind, job, task and since stay
        drop_key(a, "text");
    }
    v
}

fn drop_key(list: &mut Value, key: &str) {
    for x in list.as_array_mut().into_iter().flatten() {
        if let Some(m) = x.as_object_mut() {
            m.remove(key);
        }
    }
}

/// The terminal states of `hc events`, by terminal name. They go over the output only: copying them into the ledger is
/// the work of the watcher and the waits.
struct Live {
    stream: hc::EventStream,
    states: BTreeMap<String, hc::TermState>,
}

impl Live {
    /// Takes the lines that are there. True when the status may have changed.
    fn hear(&mut self, l: &mut Ledger) -> Res<bool> {
        let mut changed = false;
        loop {
            match self.stream.next(Duration::ZERO) {
                hc::Heard::Line(hc::EventLine::Snapshot(ts)) => {
                    self.states = ts
                        .into_iter()
                        .filter_map(|t| Some((t.name.clone()?, t)))
                        .collect();
                    changed = true;
                }
                hc::Heard::Line(hc::EventLine::Change(ts)) => {
                    for t in ts {
                        changed |= self.take(l, t)?;
                    }
                }
                hc::Heard::Line(hc::EventLine::Heartbeat | hc::EventLine::Unreadable) => {}
                hc::Heard::Lost => {
                    self.states.clear();
                    changed = true;
                }
                hc::Heard::Quiet => return Ok(changed),
            }
        }
    }

    /// Takes one change. A line tells the state or the program in front, so the other one stays. True when it is news
    /// about a terminal of the ledger (hc also has terminals of other programs), or about one without a name.
    fn take(&mut self, l: &mut Ledger, mut t: hc::TermState) -> Res<bool> {
        let Some(name) = t.name.clone() else {
            return Ok(true);
        };
        let old = self.states.get(&name);
        if let Some(o) = old {
            t.peer = t.peer.or(o.peer);
            t.fg = t.fg.or(o.fg);
        }
        let news = old.is_none_or(|o| (o.peer, o.fg) != (t.peer, t.fg));
        let known = news
            && l.read(|tx| {
                Ok(tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM terms WHERE name=?1)",
                    params![name],
                    |r| r.get(0),
                )?)
            })?;
        self.states.insert(name, t);
        Ok(known)
    }

    /// Puts the live states over the terminals of `v`. The state of an Agent SDK conversation is in the ledger; hc knows
    /// only whether the terminal of its host ended.
    fn mark(&self, l: &mut Ledger, v: &mut Value) -> Res<()> {
        if self.states.is_empty() {
            return Ok(());
        }
        let peers = l.read(|tx| {
            let mut out = BTreeMap::new();
            for (name, t) in &self.states {
                let Some((p, _)) = t.seen(context::term_pid(tx, name)?) else {
                    continue;
                };
                if p == hc::Peer::Gone || sdk::conv_peer(tx, name)?.is_none() {
                    out.insert(name.as_str(), p);
                }
            }
            Ok(out)
        })?;
        jsonout::mark_states(v, |n| peers.get(n).copied());
        Ok(())
    }
}

/// Writes one line with one write. False when the stream is over: the reader closed, or a signal came while the write
/// waited for the reader.
fn print(out: &mut File, kind: &str, mut v: Value) -> Res<bool> {
    v[STREAM_KEY] = json!(kind);
    let line = format!("{v}\n");
    let mut rest = line.as_bytes();
    while !rest.is_empty() {
        if sys::stop_requested() {
            return Ok(false);
        }
        match out.write(rest) {
            Ok(n) => rest = &rest[n..],
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => return Ok(false),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(true)
}

/// The number SQLite changes when another connection commits (its own commits do not count).
fn data_version(l: &Ledger) -> Res<i64> {
    Ok(l.conn
        .prepare_cached("PRAGMA data_version")?
        .query_row([], |r| r.get(0))?)
}

/// Runs the stream until it ends. `look`: [`HcLook::Skip`] for `--no-hc`; `only`: the job the role sees; `build`: one
/// whole status with what hc said for it.
pub(crate) fn run(
    l: &mut Ledger,
    env: &Env,
    look: HcLook,
    only: Option<&str>,
    mut build: impl FnMut(&mut Ledger, HcLook) -> Res<(Value, HcSeen)>,
) -> Res<()> {
    sys::catch_stop_signals();
    let origin = Origin::of(l, env);
    let times = Times::of(env);
    let mut out = File::from(std::io::stdout().as_fd().try_clone_to_owned()?);
    let hc_path = match look {
        HcLook::Skip => None,
        HcLook::Ask | HcLook::Keep(_) => hc::hc_path(env).ok(),
    };
    let asks_hc = hc_path.is_some();
    // the open ledger has read, so its WAL exists and stays until the connection closes
    let wal = sys::WriteWatch::new(&l.root.join(format!("{}-wal", names::DB_FILE))).ok();
    let mut live = Live {
        stream: hc::EventStream::new(hc_path, None),
        states: BTreeMap::new(),
    };
    let mut seen = HcSeen::default();
    // each tick allows one build to ask hc; a build without it owes one to the next tick
    let (mut may_ask, mut owes_ask) = (true, false);
    let mut sent = Value::Null;
    let mut version = None;
    let mut changed = true;
    let mut built: Option<Instant> = None;
    let mut settle_until = Instant::now();
    let mut ticked = Instant::now();
    let mut printed = Instant::now();
    while !sys::stop_requested() {
        if let Some(end) = origin.end() {
            let mut v = Value::Object(jsonout::head_without_ledger());
            v["reason"] = json!(end.word());
            print(&mut out, "end", v)?;
            return Ok(());
        }
        // read before the build, so a commit during the build is seen by the next look
        let now = Some(data_version(l)?);
        changed |= now != version;
        version = now;
        if ticked.elapsed() >= times.tick {
            ticked = Instant::now();
            may_ask = true;
            changed |= owes_ask || outside_changed(l, env, only, &sent)?;
            // without a live stream, one `hc ls` a tick tells which terminals ended
            if asks_hc && !live.stream.live() {
                changed |= deliver::gone_terms(l, env, None, only) != seen.gone;
            }
        }
        changed |= live.hear(l)?;
        changed |= built.is_some_and(|t| t.elapsed() >= times.full);
        if changed && built.is_none_or(|t| t.elapsed() >= times.gap) {
            changed = false;
            let how = match look {
                HcLook::Skip => HcLook::Skip,
                _ if may_ask => HcLook::Ask,
                _ => HcLook::Keep(&seen),
            };
            owes_ask = matches!(how, HcLook::Keep(_));
            may_ask = false;
            let (mut v, hc_said) = build(l, how)?;
            seen = hc_said;
            live.mark(l, &mut v)?;
            built = Some(Instant::now());
            let rest = stable(&v);
            if rest != sent {
                sent = rest;
                if !print(&mut out, "status", v)? {
                    return Ok(());
                }
                printed = Instant::now();
            }
        }
        if printed.elapsed() >= times.heartbeat {
            let v = Value::Object(jsonout::head_without_ledger());
            if !print(&mut out, "heartbeat", v)? {
                return Ok(());
            }
            printed = Instant::now();
        }
        let wait = if changed {
            times
                .gap
                .saturating_sub(built.map_or(times.gap, |t| t.elapsed()))
        } else if Instant::now() < settle_until {
            Duration::from_millis(SETTLE_STEP_MS)
        } else {
            times.tick.saturating_sub(ticked.elapsed())
        };
        match &wal {
            Some(w) if w.wait(wait) => {
                settle_until = Instant::now() + Duration::from_millis(SETTLE_MS);
            }
            Some(_) => {}
            None => std::thread::sleep(wait.min(Duration::from_millis(POLL_MS))),
        }
    }
    Ok(())
}

/// Whether something that is not in the ledger differs from the status `sent`: the VERIFY slot queue, the permission
/// prompts that wait (the hook of one ended, or its time ran out), or an Agent SDK host that died (it is written as lost
/// here, as status does; our own commit does not change `data_version`).
fn outside_changed(l: &mut Ledger, env: &Env, only: Option<&str>, sent: &Value) -> Res<bool> {
    let mut queue = slotq::status_json(&l.root)?;
    drop_key(&mut queue, "left_ms");
    if queue != sent["verify_queue"] {
        return Ok(true);
    }
    let root = l.root.clone();
    let perms = l.read(|tx| perm::open_json(tx, &root, only, timefmt::now_ms()))?;
    if perms != sent["open_perms"] {
        return Ok(true);
    }
    let before = l.conn.total_changes();
    // an error here is not the end of the stream: the next build tries again and warns
    let lost = sdk::mark_lost_hosts_nowait(l, env).unwrap_or_default();
    Ok(l.conn.total_changes() != before || !lost.unwritten.is_empty())
}
