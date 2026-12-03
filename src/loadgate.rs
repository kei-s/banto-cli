//! The resource gate: the 1-minute load average and the free space for worktrees.
//!
//! - The watcher's "a slot is free" ([`crate::queue::wake_check`]) and the entries that make new terminals or worktrees
//!   (`start`, `start --from-queue`, `queue next`, `worker`) use the same rule, [`judge`]
//! - The load gate acts only when a threshold is set ([`load_max`]: `BANTO_LOAD_MAX` > `[limits] load_max`; by default
//!   there is none). A load average at or above it fails with exit 12; free space below `worktree_min_free_mb` with
//!   exit 11 (load is checked first)
//! - When a value cannot be read, the caller decides with [`OnUnknown`]: the watcher does not wake
//!   ([`OnUnknown::Refuse`]); start and worker let it through ([`OnUnknown::Pass`]; also when statvfs fails, the same as
//!   `workers::check_worktree_space`)
//! - The entries can pass with `--force`. Then one events note (op=gate-force, cmd, why, load, free space, threshold) is
//!   written ([`Reading::forced_event`], inside the caller's transaction)
//! - With a load gate, the watcher wakes only when the load average is below [`wake_load_max`] (the threshold minus a
//!   margin; by default a tenth of the threshold); with none, the load never holds a wake back. When the watcher sees the gate closed (at or above the threshold), or start --from-queue or
//!   queue next is refused by the gate, the wake mark (`queue::WAKE_KEY`) is removed

use std::path::Path;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::Config;
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::ledger::Ledger;
use crate::names;
use crate::steps;
use crate::timefmt;

const MB: u64 = 1024 * 1024;

/// What to do when a value cannot be read (no load average, or statvfs failed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnUnknown {
    /// refuse (the watcher: do not wake)
    Refuse,
    /// let it through (start, worker: the gate does not stop them)
    Pass,
}

/// The values the gate read, and the thresholds.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// the 1-minute load average (None when it cannot be read)
    pub load: Option<f64>,
    /// the load gate threshold (None: no load gate)
    pub load_max: Option<f64>,
    /// the free space of the file system of `at` (MB; None when it cannot be read)
    pub free_mb: Option<u64>,
    /// the free space a worktree needs (MB)
    pub need_mb: u64,
}

/// Why the gate stopped it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Load,
    Space,
}

/// `cmd` of the refusal note: a worker step
pub const CMD_WORKER: &str = "worker";
/// `cmd` of the refusal note: start (with `start --from-queue` and `queue next`)
pub const CMD_START: &str = "start";

impl Why {
    fn word(self) -> &'static str {
        match self {
            Why::Load => "load",
            Why::Space => "space",
        }
    }
}

impl Reading {
    /// The threshold as shown in a line (`off` when there is no load gate).
    fn limit_text(&self) -> String {
        self.load_max.map_or("off".into(), |m| m.to_string())
    }

    /// The line printed on stdout when `--force` passes the gate.
    pub fn forced_line(&self, why: Why) -> String {
        let load = self.load.map_or("unreadable".into(), |x| format!("{x:.2}"));
        let free = self
            .free_mb
            .map_or("unreadable".into(), |x| format!("{x} MB"));
        let what = match why {
            Why::Load => "load average",
            Why::Space => "worktree free space",
        };
        format!(
            "Passed the gate with --force ({what}. Load average {load}, limit {}; free {free}, need {} MB). Recorded in events",
            self.limit_text(),
            self.need_mb
        )
    }

    /// The data of the record (events note) when `--force` passes the gate.
    pub fn forced_event(&self, cmd: &str, why: Why) -> Value {
        json!({
            "op": "gate-force",
            "cmd": cmd,
            "why": why.word(),
            "load": self.load,
            "load_max": self.load_max,
            "free_mb": self.free_mb,
            "need_mb": self.need_mb,
        })
    }
}

impl Reading {
    /// The data of the record (events note, op=[`names::OP_GATE_REFUSE`]) when the gate refuses. `cmd` is [`CMD_WORKER`] or
    /// [`CMD_START`]; `key` is the steps key of the refused step (None for start).
    pub fn refused_event(
        &self,
        cmd: &str,
        why: Why,
        task: Option<&str>,
        key: Option<&str>,
    ) -> Value {
        json!({
            "op": names::OP_GATE_REFUSE,
            "task": task,
            "cmd": cmd,
            "why": why.word(),
            "load": self.load,
            "load_max": self.load_max,
            "free_mb": self.free_mb,
            "need_mb": self.need_mb,
            "key": key,
        })
    }
}

/// A step refused by the gate and not run again yet ([`pending_refusals`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GateWait {
    pub job: String,
    pub task: String,
    pub cmd: String,
    /// load or space
    pub why: String,
    /// when it was refused (epoch ms)
    pub since: i64,
    #[serde(skip)]
    pub seq: i64,
    #[serde(skip)]
    pub data: Value,
}

impl GateWait {
    /// The line of `bnt status` (for example `Gate wait: r1/t1 worker (load 12.30/10, since 22:46)`).
    pub fn line(&self) -> String {
        let d = &self.data;
        let what = if self.why == Why::Space.word() {
            format!(
                "space {}/{} MB",
                d["free_mb"].as_u64().map_or("?".into(), |x| x.to_string()),
                d["need_mb"]
            )
        } else {
            format!(
                "load {}/{}",
                d["load"].as_f64().map_or("?".into(), |x| format!("{x:.2}")),
                d["load_max"].as_f64().map_or("?".into(), |x| x.to_string())
            )
        };
        let at = timefmt::local_minute(self.since);
        let hm = at.get(6..).unwrap_or(&at);
        format!(
            "Gate wait: {}/{} {} ({what}, since {hm})",
            self.job, self.task, self.cmd
        )
    }
}

/// Steps refused by the gate and not run again yet (oldest first, by seq): after the refusal note
/// (op=[`names::OP_GATE_REFUSE`]) there is no start of a step with the same key (ev=[`names::STEP_EVENT`] op=start) and
/// the steps row is todo. Jobs that ended (closing, done) are left out; held jobs are kept, since the lead of a held job
/// also waits for the gate. With `job` None, all jobs. Refusals without a key (start) are not in it.
pub fn pending_refusals(conn: &Connection, job: Option<&str>) -> Res<Vec<GateWait>> {
    let mut st = conn.prepare(&format!(
        "SELECT n.seq, n.at, s.job, s.task, n.data FROM steps s
           JOIN jobs r ON r.name = s.job AND {}
           JOIN events n ON n.job = s.job AND n.ev = 'note'
                AND json_extract(n.data, '$.op') = ?1 AND json_extract(n.data, '$.key') = s.key
          WHERE s.state = ?2 AND (?3 IS NULL OR s.job = ?3)
            AND NOT EXISTS (SELECT 1 FROM events e WHERE e.job = s.job AND e.ev = ?4 AND e.seq > n.seq
                  AND json_extract(e.data, '$.op') = 'start' AND json_extract(e.data, '$.key') = s.key)
          ORDER BY n.seq",
        crate::lifecycle::sql_not_closing("r.state")
    ))?;
    let rows = st.query_map(
        params![
            names::OP_GATE_REFUSE,
            steps::StepState::Todo,
            job,
            names::STEP_EVENT
        ],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        },
    )?;
    let mut out = Vec::new();
    for x in rows {
        let (seq, since, job, task, data) = x?;
        let data: Value = serde_json::from_str(&data).unwrap_or(Value::Null);
        let word = |k: &str| data[k].as_str().unwrap_or("").to_string();
        out.push(GateWait {
            job,
            task,
            cmd: word("cmd"),
            why: word("why"),
            since,
            seq,
            data,
        });
    }
    Ok(out)
}

/// The default time limit of a turn token (ms). The 1-minute load average lags as an exponential average, so this keeps
/// others from running until the load of the rerun step shows in the average (a guess, not measured).
pub const GATE_TURN_MS: i64 = 90_000;

/// The turn token for when the gate opens (meta [`names::GATE_TURN_META`]). `who` is `<job>/<task>`; `seq` is the events
/// seq of the refusal that got the token. A token past its time limit stays as the mark "the turn came up to that
/// refusal" (releasing it sets the limit to 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub who: String,
    pub deadline: i64,
    pub seq: i64,
}

impl Turn {
    fn value(&self) -> String {
        format!("{}:{}:{}", self.who, self.deadline, self.seq)
    }

    fn parse(v: &str) -> Option<Turn> {
        let mut it = v.rsplitn(3, ':');
        let seq = it.next()?.parse().ok()?;
        let deadline = it.next()?.parse().ok()?;
        let who = it.next()?.to_string();
        Some(Turn { who, deadline, seq })
    }

    /// Within its time limit (held).
    pub fn live(&self, now: i64) -> bool {
        self.deadline > now
    }

    fn of(w: &GateWait, deadline: i64) -> Turn {
        Turn {
            who: w.who(),
            deadline,
            seq: w.seq,
        }
    }

    fn is(&self, w: &GateWait) -> bool {
        self.who == w.who() && self.seq == w.seq
    }
}

impl GateWait {
    pub fn who(&self) -> String {
        format!("{}/{}", self.job, self.task)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnPick {
    /// my turn (take the token and run again)
    Mine,
    /// give the token to an earlier refusal (an index into `pending`; do not run. If that waiter is gone, the time limit
    /// passes it on)
    Give(usize),
    /// someone else holds the token (do not run)
    Wait,
}

/// How waiter `me`, which saw the gate open, decides the token (`pending` is the waiting refusals of all jobs in seq
/// order; `cur` is the current token). While a token is within its limit only its holder runs. Otherwise the turn goes
/// to the oldest refusal after the refusal of the previous token (expired: its turn came), or back to the oldest when
/// there is none after it. When that is me, take it; otherwise give it.
pub fn pick_turn(me: &GateWait, pending: &[GateWait], cur: Option<&Turn>, now: i64) -> TurnPick {
    if let Some(c) = cur.filter(|c| c.live(now)) {
        return if c.is(me) {
            TurnPick::Mine
        } else {
            TurnPick::Wait
        };
    }
    let passed = cur.map_or(i64::MIN, |c| c.seq);
    let next = pending
        .iter()
        .position(|p| p.seq > passed)
        .or((!pending.is_empty()).then_some(0));
    match next {
        Some(i) if pending[i].seq == me.seq => TurnPick::Mine,
        Some(i) => TurnPick::Give(i),
        // I am not in the list myself (just run again, and so on): do not run
        None => TurnPick::Wait,
    }
}

fn read_turn(conn: &Connection) -> Res<Option<Turn>> {
    let v = crate::ledger::meta_get(conn, names::GATE_TURN_META)?;
    Ok(v.as_deref().and_then(Turn::parse))
}

fn write_turn(conn: &Connection, t: &Turn) -> Res<()> {
    crate::ledger::meta_put(conn, names::GATE_TURN_META, &t.value())
}

/// The token within its time limit (None when none). The banto watcher's queue wake does not wake while a token is held.
pub fn turn_live(conn: &Connection, now: i64) -> Res<Option<Turn>> {
    Ok(read_turn(conn)?.filter(|t| t.live(now)))
}

/// The lock of the short section that reads and writes the token ([`names::GATE_TURN_LOCK`] under `locks/`; freed when
/// dropped).
fn turn_lock(root: &Path) -> Res<std::fs::File> {
    let p = root.join(names::LOCKS_DIR).join(names::GATE_TURN_LOCK);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&p)?;
    f.lock()?;
    Ok(f)
}

/// Waiter `me`, which saw the gate open, takes the token ([`pick_turn`]; the limit is `now + turn_ms`). True when it is
/// my turn; false when it gave it to another or another holds it (do not run).
pub fn take_turn(l: &mut Ledger, me: &GateWait, now: i64, turn_ms: i64) -> Res<bool> {
    let _k = turn_lock(&l.root)?;
    l.write_quiet(|tx| {
        let all = pending_refusals(tx, None)?;
        let cur = read_turn(tx)?;
        match pick_turn(me, &all, cur.as_ref(), now) {
            TurnPick::Mine => {
                if !cur.as_ref().is_some_and(|c| c.live(now) && c.is(me)) {
                    write_turn(tx, &Turn::of(me, now + turn_ms))?;
                }
                Ok(true)
            }
            TurnPick::Give(i) => {
                write_turn(tx, &Turn::of(&all[i], now + turn_ms))?;
                Ok(false)
            }
            TurnPick::Wait => Ok(false),
        }
    })
}

/// Releases the token of `me` (sets its limit to 0; the mark of how far the turn went stays). Nothing when not held.
pub fn release_turn(l: &mut Ledger, me: &GateWait) -> Res<()> {
    let _k = turn_lock(&l.root)?;
    l.write_quiet(|tx| {
        if let Some(mut t) = read_turn(tx)?.filter(|t| t.is(me)) {
            t.deadline = 0;
            write_turn(tx, &t)?;
        }
        Ok(())
    })
}

/// Whether a waiter takes the gate as open: it passes the resource gate (unreadable counts as closed) and the load
/// average is low enough to wake ([`load_lets_wake`]).
pub fn wake_open(env: &Env, at: &Path) -> bool {
    let r = read(env, at);
    judge(&r, OnUnknown::Refuse).is_none() && load_lets_wake(env, r.load)
}

/// The load gate threshold (`BANTO_LOAD_MAX` > `[limits] load_max`; [`Config::load_max`]). None: no load gate.
pub fn load_max(env: &Env) -> Option<f64> {
    Config::load(env).load_max(env)
}

/// The load average below which the watcher wakes for "a slot is free" ([`load_max`] minus the margin
/// [`Config::wake_load_margin`]). None: no load gate.
pub fn wake_load_max(env: &Env) -> Option<f64> {
    let cfg = Config::load(env);
    let (margin, _) = cfg.wake_load_margin(env)?;
    cfg.load_max(env).map(|max| max - margin)
}

/// Whether the load average `load` lets the watcher wake: with no load gate always; with one, only a readable load
/// below [`wake_load_max`] (so that it does not wake and get refused over and over around the threshold).
pub fn load_lets_wake(env: &Env, load: Option<f64>) -> bool {
    match wake_load_max(env) {
        None => true,
        Some(w) => load.is_some_and(|x| x < w),
    }
}

/// Reads the load average and the free space of `at` (or its nearest existing parent).
pub fn read(env: &Env, at: &Path) -> Reading {
    Reading {
        load: crate::queue::load1(env),
        load_max: load_max(env),
        free_mb: crate::space::free_bytes(at).map(|b| b / MB),
        need_mb: Config::load(env).worktree_min_free_mb(env),
    }
}

/// Why it stops (load first, only with a load gate); None when it passes.
pub fn judge(r: &Reading, unknown: OnUnknown) -> Option<Why> {
    let refuse_unknown = unknown == OnUnknown::Refuse;
    let load_high = match r.load_max {
        None => false,
        Some(max) => r.load.map_or(refuse_unknown, |x| x >= max),
    };
    if load_high {
        return Some(Why::Load);
    }
    if r.free_mb.map_or(refuse_unknown, |f| f < r.need_mb) {
        return Some(Why::Space);
    }
    None
}

/// The failure for too little free space (exit 11). `force` is one way past it (None for a command without `--force`).
pub fn space_fail(at: &Path, free_mb: u64, need_mb: u64, force: Option<&str>) -> Fail {
    let alt = force
        .map(|c| format!(". If urgent, {c} --force (recorded in events)"))
        .unwrap_or_default();
    Fail::new(
        Code::Full,
        format!(
            "free space at {} is {free_mb} MB, below the {need_mb} MB a worktree needs (no worktree created)",
            at.display()
        ),
        format!(
            "free up space, then run the same command again ({bin} cleanup --sweep-done removes build output of finished jobs; banto. {bin} doctor shows what can be removed in its space breakdown. Limit: {}){alt}",
            names::env_var("WORKTREE_MIN_FREE_MB"),
            bin = names::BIN
        ),
    )
}

fn fail(r: &Reading, why: Why, at: &Path, cmd: &str) -> Fail {
    match why {
        Why::Load => Fail::new(
            Code::Gate,
            format!(
                "the 1-minute load average {} is at or over the limit {} (no terminal or worktree created)",
                r.load.map_or("(unreadable)".into(), |x| format!("{x:.2}")),
                r.limit_text()
            ),
            format!(
                "wait for the load to go down (see what runs with {bin} status. Limit: {} or [limits] {}), or if urgent, {cmd} --force (recorded in events)",
                names::env_var(names::LOAD_MAX),
                names::LIMITS_KEY_LOAD_MAX,
                bin = names::BIN
            ),
        ),
        Why::Space => space_fail(at, r.free_mb.unwrap_or(0), r.need_mb, Some(cmd)),
    }
}

/// The gate of an entry. None when it passes; Some when `force` passed it (the caller writes
/// [`Reading::forced_event`] in events); otherwise exit 12 (load) or 11 (space). `cmd` is the command shown in the fix
/// (for example `bnt worker t1`). When a value cannot be read, it passes. When it refuses, it calls `on_refuse` with the
/// values read and the reason before it returns the refusal (the caller writes [`Reading::refused_event`] in events).
pub fn enter_noted(
    env: &Env,
    at: &Path,
    cmd: &str,
    force: bool,
    on_refuse: impl FnOnce(&Reading, Why),
) -> Res<Option<(Reading, Why)>> {
    let r = read(env, at);
    let Some(why) = judge(&r, OnUnknown::Pass) else {
        return Ok(None);
    };
    if force {
        return Ok(Some((r, why)));
    }
    on_refuse(&r, why);
    Err(fail(&r, why, at, cmd))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(load: Option<f64>, free_mb: Option<u64>) -> Reading {
        Reading {
            load,
            load_max: Some(20.0),
            free_mb,
            need_mb: 100,
        }
    }

    fn w(task: &str, seq: i64) -> GateWait {
        GateWait {
            job: "r".into(),
            task: task.into(),
            cmd: CMD_WORKER.into(),
            why: "load".into(),
            since: 0,
            seq,
            data: Value::Null,
        }
    }

    fn turn(task: &str, seq: i64, deadline: i64) -> Turn {
        Turn {
            who: format!("r/{task}"),
            deadline,
            seq,
        }
    }

    #[test]
    fn turn_goes_to_oldest_and_passes_on_after_its_deadline() {
        let all = [w("a", 3), w("b", 5), w("c", 8)];
        let now = 1_000;
        // no token: the oldest, a, has the turn; c only gives it to a
        assert_eq!(pick_turn(&all[0], &all, None, now), TurnPick::Mine);
        assert_eq!(pick_turn(&all[2], &all, None, now), TurnPick::Give(0));
        // while a holds it nobody else takes it (only a runs)
        let held = turn("a", 3, 1_050);
        assert_eq!(pick_turn(&all[0], &all, Some(&held), now), TurnPick::Mine);
        assert_eq!(pick_turn(&all[1], &all, Some(&held), now), TurnPick::Wait);
        assert_eq!(pick_turn(&all[2], &all, Some(&held), now), TurnPick::Wait);
        // a token of another refusal (another seq) is not mine, even for the same task
        assert_eq!(
            pick_turn(&w("a", 9), &all, Some(&held), now),
            TurnPick::Wait
        );
        // once a's token expires, it is b's turn (c gives it to b)
        let gone = turn("a", 3, 999);
        assert_eq!(pick_turn(&all[1], &all, Some(&gone), now), TurnPick::Mine);
        assert_eq!(
            pick_turn(&all[2], &all, Some(&gone), now),
            TurnPick::Give(1)
        );
        // exactly at the limit counts as expired
        let edge = turn("a", 3, now);
        assert_eq!(pick_turn(&all[1], &all, Some(&edge), now), TurnPick::Mine);
        // a released token (limit 0) also marks how far the turn went; after the last one it goes back to the oldest
        let last = turn("c", 8, 0);
        assert_eq!(pick_turn(&all[0], &all, Some(&last), now), TurnPick::Mine);
        assert_eq!(
            pick_turn(&all[1], &all, Some(&last), now),
            TurnPick::Give(0)
        );
    }

    #[test]
    fn judge_orders_load_then_space_and_follows_unknown() {
        for u in [OnUnknown::Pass, OnUnknown::Refuse] {
            assert_eq!(judge(&r(Some(19.9), Some(100)), u), None);
            assert_eq!(judge(&r(Some(20.0), Some(100)), u), Some(Why::Load));
            assert_eq!(judge(&r(Some(19.9), Some(99)), u), Some(Why::Space));
            assert_eq!(judge(&r(Some(30.0), Some(0)), u), Some(Why::Load));
        }
        assert_eq!(judge(&r(None, None), OnUnknown::Pass), None);
        assert_eq!(
            judge(&r(None, Some(100)), OnUnknown::Refuse),
            Some(Why::Load)
        );
        assert_eq!(
            judge(&r(Some(1.0), None), OnUnknown::Refuse),
            Some(Why::Space)
        );
        // with no load gate, the load (high or unreadable) never stops it; the free space still does
        let off = |load, free_mb| Reading {
            load_max: None,
            ..r(load, free_mb)
        };
        for u in [OnUnknown::Pass, OnUnknown::Refuse] {
            assert_eq!(judge(&off(Some(1000.0), Some(100)), u), None);
            assert_eq!(judge(&off(None, Some(100)), u), None);
            assert_eq!(judge(&off(Some(1000.0), Some(99)), u), Some(Why::Space));
        }
    }
}
