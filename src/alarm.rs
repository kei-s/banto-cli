//! The alarms: `alarms[]` of `status --json` and the alarm lines of the text status.
//!
//! - [`collect`] is the one place that decides them. The kind words are `names::ALARM_*`
//! - the UI runs `status --json --all --no-hc` every few seconds, so this stays light: no outside commands (free space
//!   comes from statvfs), and quick_check runs once a day (its result and time are kept in a file under the root). It
//!   runs with `--no-hc` too
//! - when one check cannot read or write, it warns and the others go on (status does not stop)
//! - the time the status of role ui last read is in a file under the root ([`mark_ui_seen`]), not in the ledger
//! - the endless waits ([`answer_wait`], [`banto_down`], [`agent_blocked`], [`agent_limited`], [`agent_dead`]) read only
//!   rows the ledger already has (agent-limited reads the meta marks of `hook::limited`; agent-dead reads the `dead`
//!   that the watcher, a wait or a delivery stored from hc)
//! - some alarms wake the banto, once while they stay, and agent-limited once for each failed turn, with a cap
//!   ([`wakes`], [`wake`], [`mark_woken`]; the reason `wake::WakeReason::Alarm`)

use std::fs;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::context::{Role, TermStatus};
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::ledger::{self, Ledger};
use crate::limits::{FAILED_TURN_WAKE_WINDOW_MS, FAILED_TURN_WAKES_MAX};
use crate::message::UNREAD_WHERE;
use crate::names::{self, BIN};
use crate::timefmt;
use crate::{ask, askrelay, message, perm};

/// The margin after the verify limit (`verify::TIMEOUT_S` or the run's `timeout_s`) before it is reported.
const VERIFY_GRACE_MS: i64 = 300 * 1000;
/// How long the banto may be down while messages to it are unread before it is reported, so a banto restart does not
/// ring.
const BANTO_DOWN_GRACE_MS: i64 = 300 * 1000;
/// Free space: reported when it falls below the worktree gate (`worktree_min_free_mb`) plus this, before the gate stops
/// anything.
const SPACE_MARGIN_MB: u64 = 1024;
/// How long without a read before the screen counts as not reading (ms).
const UI_STALE_MS: i64 = 10 * 60 * 1000;
/// How often quick_check runs again (ms).
const LEDGER_CHECK_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;

const MB: u64 = 1024 * 1024;

/// One alarm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Alarm {
    /// `names::ALARM_*`
    pub kind: &'static str,
    pub job: Option<String>,
    pub task: Option<String>,
    /// The address of the agent it is about (`lead`, `worker:<task>`, ...; None when it is about no agent). Only the
    /// key of its wake mark ([`AlarmKey`]) reads it: the lead and a worker of one job, or a worker and a reviewer of
    /// one task, are different subjects. Not in `status --json`
    #[serde(skip)]
    pub agent: Option<String>,
    /// When it began (epoch ms; None when not known).
    pub since: Option<i64>,
    /// One line that says what it is (after the alarm mark of the text status).
    pub text: String,
}

/// Collects every alarm (for the whole ledger, whatever the role). The caller marks lost SDK conversations first
/// ([`crate::sdk::mark_lost_hosts_nowait`]) and passes the result as `lost` (a lost one that could not be written is
/// still shown as sdk-lost).
pub fn collect(l: &mut Ledger, env: &Env, lost: &crate::sdk::LostScan) -> Vec<Alarm> {
    let now = timefmt::now_ms();
    let cfg = Config::load(env);
    let answer_wait_ms = min_to_ms(cfg.answer_wait_min(env));
    let blocked_ms = min_to_ms(cfg.agent_blocked_min(env));
    let mut out = Vec::new();
    let mut warn = |what: &str, r: Res<Vec<Alarm>>| match r {
        Ok(v) => out.extend(v),
        Err(f) => eprintln!(
            "{BIN}: Warning: cannot check for alarms ({what}): {}",
            f.msg
        ),
    };
    warn(names::ALARM_SDK_LOST, sdk_lost(l, &lost.unwritten));
    warn(names::ALARM_VERIFY_STUCK, verify_stuck(l, now));
    warn(names::ALARM_SPACE_LOW, Ok(space_low(&l.root, &cfg, env)));
    warn(names::ALARM_UI_STALE, Ok(ui_stale(&l.root, now)));
    warn(names::ALARM_LEDGER_CHECK, ledger_check(l, now));
    warn(
        names::ALARM_ANSWER_WAIT,
        answer_wait(l, now, answer_wait_ms),
    );
    warn(names::ALARM_BANTO_DOWN, banto_down(l, now));
    warn(
        names::ALARM_AGENT_BLOCKED,
        agent_blocked(l, now, blocked_ms),
    );
    warn(names::ALARM_AGENT_LIMITED, agent_limited(l, now));
    warn(names::ALARM_AGENT_DEAD, agent_dead(l));
    out
}

/// What the mark of an alarm's wake names: its kind and subject, and for agent-limited the failed turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmKey {
    kind: String,
    job: Option<String>,
    task: Option<String>,
    agent: Option<String>,
    /// When the turn failed (only agent-limited: the other kinds wake once while they stay, and some have no stable
    /// start).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed_at: Option<i64>,
}

impl AlarmKey {
    /// Whether `o` is the same kind and subject, whichever turn failed.
    fn same_subject(&self, o: &AlarmKey) -> bool {
        (&self.kind, &self.job, &self.task, &self.agent) == (&o.kind, &o.job, &o.task, &o.agent)
    }
}

/// One entry of [`names::WOKEN_ALARMS_META`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Woken {
    #[serde(flatten)]
    key: AlarmKey,
    /// When the wake was given (only agent-limited: its wakes are counted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    woken_at: Option<i64>,
}

impl Woken {
    /// Whether the wake counts for the cap of its agent at `now` ([`FAILED_TURN_WAKES_MAX`]).
    fn counts(&self, now: i64) -> bool {
        self.woken_at
            .is_some_and(|at| now - at < FAILED_TURN_WAKE_WINDOW_MS)
    }
}

impl Alarm {
    fn key(&self) -> AlarmKey {
        AlarmKey {
            failed_at: self
                .since
                .filter(|_| self.kind == names::ALARM_AGENT_LIMITED),
            kind: self.kind.to_string(),
            job: self.job.clone(),
            task: self.task.clone(),
            agent: self.agent.clone(),
        }
    }
}

/// The alarms that wake the banto and were not woken for yet: their marks and the lines of the wake text.
#[derive(Debug, Clone)]
pub struct AlarmWake {
    pub keys: Vec<AlarmKey>,
    pub lines: Vec<String>,
}

/// The kinds of alarms that wake the banto. Not the alarms about the banto itself (banto-down, and sdk-lost and
/// agent-limited of the banto, which has no job): a banto that is down or on its limit cannot take the wake. Not
/// ui-stale: the screen may just be closed. Not answer-wait: the banto was woken for the question or final, and the
/// ask rewake (`askrelay::rewake`) covers an answer it does not relay.
const WAKE_KINDS: [&str; 7] = [
    names::ALARM_SDK_LOST,
    names::ALARM_VERIFY_STUCK,
    names::ALARM_SPACE_LOW,
    names::ALARM_LEDGER_CHECK,
    names::ALARM_AGENT_BLOCKED,
    names::ALARM_AGENT_LIMITED,
    names::ALARM_AGENT_DEAD,
];

/// Whether `a` wakes the banto ([`WAKE_KINDS`], and not about the banto itself).
pub fn wakes(a: &Alarm) -> bool {
    let banto =
        [names::ALARM_SDK_LOST, names::ALARM_AGENT_LIMITED].contains(&a.kind) && a.job.is_none();
    WAKE_KINDS.contains(&a.kind) && !banto
}

/// The alarms that wake the banto now ([`wakes`]) and were not woken for ([`mark_woken`]), one per kind and subject.
/// It first drops the marks of alarms that are gone (only those it read before it collected), so the same kind and
/// subject wakes again when it comes back; when that write fails, the next read tries again.
///
/// agent-limited wakes for each failed turn, at most [`FAILED_TURN_WAKES_MAX`] times per agent in any
/// [`FAILED_TURN_WAKE_WINDOW_MS`]: its marks stay that long also when the alarm is gone, and a failure over the cap
/// is due at the first read after a place is free, while it stands.
pub fn wake(l: &mut Ledger, env: &Env) -> Res<Option<AlarmWake>> {
    let now = timefmt::now_ms();
    let marks = l.read(|tx| woken(tx))?;
    let alarms: Vec<Alarm> = collect(l, env, &crate::sdk::LostScan::default())
        .into_iter()
        .filter(wakes)
        .collect();
    let live: Vec<AlarmKey> = alarms.iter().map(Alarm::key).collect();
    let keep = |m: &Woken| live.contains(&m.key) || m.counts(now);
    if !marks.iter().all(keep) {
        let _ = l.write_quiet(|tx| {
            let kept: Vec<Woken> = woken(tx)?
                .into_iter()
                .filter(|m| keep(m) || !marks.contains(m))
                .collect();
            put_woken(tx, &kept)
        });
    }
    let mut keys = Vec::new();
    let mut lines = Vec::new();
    for a in &alarms {
        let k = a.key();
        if marks.iter().any(|m| m.key == k) || keys.contains(&k) {
            continue;
        }
        // 0 for every kind but agent-limited
        let given = marks
            .iter()
            .filter(|m| m.counts(now) && m.key.same_subject(&k))
            .count();
        if given >= FAILED_TURN_WAKES_MAX {
            continue;
        }
        keys.push(k);
        lines.extend(self::lines(std::slice::from_ref(a)));
        if given + 1 == FAILED_TURN_WAKES_MAX {
            let min = FAILED_TURN_WAKE_WINDOW_MS / 60_000;
            lines.push(format!(
                "This is wake {FAILED_TURN_WAKES_MAX} for this agent within {min} min: you are not told of its next failure for up to {min} min, so do not retry at once"
            ));
        }
    }
    // one wake text, marked like every text bnt passes to the banto (not recorded as the user's words)
    let lines = vec![crate::deliver::marked(&lines.join("\n"))];
    Ok((!keys.is_empty()).then_some(AlarmWake { keys, lines }))
}

/// Writes the marks of `w`, given at `now`, so its alarms do not wake the banto again while they stay (agent-limited:
/// for the same failed turn). Only after the wake was given.
pub fn mark_woken(conn: &Connection, w: &AlarmWake, now: i64) -> Res<()> {
    let mut marks = woken(conn)?;
    for k in &w.keys {
        if !marks.iter().any(|m| m.key == *k) {
            marks.push(Woken {
                key: k.clone(),
                woken_at: k.failed_at.map(|_| now),
            });
        }
    }
    put_woken(conn, &marks)
}

/// The marks of the alarms woken for ([`names::WOKEN_ALARMS_META`]; none when unreadable).
fn woken(conn: &Connection) -> Res<Vec<Woken>> {
    Ok(ledger::meta_get(conn, names::WOKEN_ALARMS_META)?
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default())
}

fn put_woken(conn: &Connection, marks: &[Woken]) -> Res<()> {
    if marks.is_empty() {
        ledger::meta_del(conn, names::WOKEN_ALARMS_META)?;
        return Ok(());
    }
    let v = serde_json::to_string(marks).map_err(|e| Fail::internal(e.to_string()))?;
    ledger::meta_put(conn, names::WOKEN_ALARMS_META, &v)
}

/// Minutes of a `[limits]` key to ms (saturating).
fn min_to_ms(min: u64) -> i64 {
    i64::try_from(min)
        .unwrap_or(i64::MAX)
        .saturating_mul(60_000)
}

/// Writes when the status of role ui read (one write; status does not stop when it fails).
pub fn mark_ui_seen(root: &Path) {
    let p = root.join(names::UI_SEEN_FILE);
    if let Err(e) = fs::write(&p, format!("{}\n", timefmt::now_ms())) {
        eprintln!(
            "{BIN}: Warning: cannot write the UI's read mark ({}): {e}",
            p.display()
        );
    }
}

/// When the status of role ui was last read (epoch ms; None when it never was).
pub fn ui_seen(root: &Path) -> Option<i64> {
    read_ms(&root.join(names::UI_SEEN_FILE))
}

/// The lost SDK conversations that still matter: the job is not done (the banto has no job), and no later
/// conversation was made with the same terminal name, role and job (old rows after a remake are not shown). Rows whose
/// session_id is in `unwritten` count as lost too.
fn sdk_lost(l: &mut Ledger, unwritten: &[String]) -> Res<Vec<Alarm>> {
    let unwritten = format!("\n{}\n", unwritten.join("\n"));
    l.read(|tx| {
        let mut st = tx.prepare(&format!(
            "SELECT c.term, c.job, c.role, c.state_at FROM convs c
              WHERE c.surface='{sdk}'
                AND (c.state='{lost}' OR instr(?1, char(10) || c.session_id || char(10)) > 0)
                AND (c.job IS NULL OR EXISTS (SELECT 1 FROM jobs r WHERE r.name=c.job AND r.state<>'done'))
                AND NOT EXISTS (SELECT 1 FROM convs n WHERE n.rowid > c.rowid
                                  AND (n.term=c.term OR (n.role=c.role AND n.job IS c.job)))
              ORDER BY c.rowid",
            sdk = crate::limits::SURFACE_SDK,
            lost = crate::sdk::ConvState::Lost,
        ))?;
        let rows = st
            .query_map(params![unwritten], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .map(|(term, job, role, at)| {
                let fix = if job.is_none() {
                    format!("relaunch: {BIN} banto start --sdk")
                } else {
                    format!("see the state with {BIN} show <job>")
                };
                Alarm {
                    kind: names::ALARM_SDK_LOST,
                    text: format!(
                        "the host of SDK conversation {term} ({role}{}) went down (lost). {fix}",
                        job.as_deref()
                            .map(|r| format!(", job {r}"))
                            .unwrap_or_default()
                    ),
                    job,
                    task: None,
                    agent: Some(role),
                    since: at,
                }
            })
            .collect())
    })
}

/// The last verify of a job that is not done, with no end record, whose lock is still held past the limit plus the
/// margin.
fn verify_stuck(l: &mut Ledger, now: i64) -> Res<Vec<Alarm>> {
    let root = l.root.clone();
    let timeout_s = i64::try_from(crate::verify::TIMEOUT_S)
        .map_err(|_| Fail::internal("verify::TIMEOUT_S does not fit in i64"))?;
    let cands = l.read(|tx| {
        let mut st = tx.prepare(
            "SELECT e.seq, e.job, json_extract(e.data, '$.task'), e.at,
                    coalesce(json_extract(e.data, '$.timeout_s'), ?1)
               FROM events e JOIN jobs r ON r.name=e.job AND r.state<>'done'
              WHERE e.ev='note' AND json_extract(e.data, '$.op')='verify-start'
                AND e.at + coalesce(json_extract(e.data, '$.timeout_s'), ?1) * 1000 + ?2 <= ?3",
        )?;
        let rows = st
            .query_map(params![timeout_s, VERIFY_GRACE_MS, now], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::new();
        for (run, job, task, at, timeout_s) in rows {
            let Some(task) = task else { continue };
            // only the last run of the task with no end record
            let last = crate::verify::last_run(tx, &job, &task)?;
            if last.is_some_and(|x| x.run == run && x.done.is_none()) {
                out.push((job, task, at, timeout_s));
            }
        }
        Ok(out)
    })?;
    let mut out = Vec::new();
    for (job, task, at, timeout_s) in cands {
        if !crate::verify::is_running(&root, &job, &task)? {
            continue;
        }
        out.push(Alarm {
            kind: names::ALARM_VERIFY_STUCK,
            text: format!(
                "verify has run for {} min (job {job}, task {task}; limit {} min). Check with {BIN} show {job} that it is not stuck",
                (now - at) / 60_000,
                timeout_s / 60
            ),
            job: Some(job),
            task: Some(task),
            agent: None,
            since: Some(at),
        });
    }
    Ok(out)
}

/// The free space of the state root fell below the worktree gate plus [`SPACE_MARGIN_MB`] (nothing when statvfs cannot
/// read it).
fn space_low(root: &Path, cfg: &Config, env: &Env) -> Vec<Alarm> {
    let Some(free_mb) = crate::space::free_bytes(root).map(|b| b / MB) else {
        return Vec::new();
    };
    let gate = cfg.worktree_min_free_mb(env);
    let warn_at = gate.saturating_add(SPACE_MARGIN_MB);
    if free_mb >= warn_at {
        return Vec::new();
    }
    let state = if free_mb < gate {
        "is below the worktree gate of"
    } else {
        "is close to the worktree gate of"
    };
    let refuse = if free_mb < gate {
        " (bnt start and worker refuse)"
    } else {
        ""
    };
    vec![Alarm {
        kind: names::ALARM_SPACE_LOW,
        job: None,
        task: None,
        agent: None,
        since: None,
        text: format!(
            "free space under the state root, {free_mb} MB, {state} {gate} MB{refuse}. Delete the target dirs of unneeded worktrees and old releases"
        ),
    }]
}

/// The status mark of the screen (role ui) is older than [`UI_STALE_MS`] (nothing when there has never been a mark).
fn ui_stale(root: &Path, now: i64) -> Vec<Alarm> {
    let Some(at) = ui_seen(root) else {
        return Vec::new();
    };
    if now - at < UI_STALE_MS {
        return Vec::new();
    }
    vec![Alarm {
        kind: names::ALARM_UI_STALE,
        job: None,
        task: None,
        agent: None,
        since: Some(at),
        text: format!(
            "the UI (ui) has not read status for {} min (check that the UI is not stopped)",
            (now - at) / 60_000
        ),
    }]
}

/// The time of a mark file: the epoch ms it holds, else its mtime; None when there is no file.
fn read_ms(p: &Path) -> Option<i64> {
    let text = fs::read_to_string(p).ok()?;
    if let Ok(n) = text.trim().parse::<i64>() {
        return Some(n);
    }
    let m = fs::metadata(p).ok()?.modified().ok()?;
    let d = m.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(d.as_millis()).ok()
}

/// Runs quick_check once a day (the result and time are kept in a file under the root), and reports when the kept result
/// is not ok.
fn ledger_check(l: &mut Ledger, now: i64) -> Res<Vec<Alarm>> {
    let p = l.root.join(names::LEDGER_CHECK_FILE);
    let prev = fs::read_to_string(&p).ok().and_then(|t| {
        let (at, res) = t.trim_end_matches('\n').split_once('\t')?;
        Some((at.parse::<i64>().ok()?, res.to_string()))
    });
    let (at, res) = match prev {
        Some((at, res)) if now - at < LEDGER_CHECK_INTERVAL_MS => (at, res),
        _ => {
            let res: String =
                l.read(|tx| Ok(tx.query_row("PRAGMA quick_check", [], |r| r.get(0))?))?;
            let res = res.replace(['\n', '\t'], " ");
            if let Err(e) = fs::write(&p, format!("{now}\t{res}\n")) {
                eprintln!(
                    "{BIN}: Warning: cannot write the quick_check result ({}): {e}",
                    p.display()
                );
            }
            (now, res)
        }
    };
    if res == "ok" {
        return Ok(Vec::new());
    }
    Ok(vec![Alarm {
        kind: names::ALARM_LEDGER_CHECK,
        job: None,
        task: None,
        agent: None,
        since: Some(at),
        text: format!(
            "the ledger's quick_check is not ok ({res}). Check with {BIN} doctor and decide whether to restore from a backup"
        ),
    }])
}

/// Questions and finals to the banto of a job that is not done, with no answer (not done, not withdrawn) `wait_ms` or
/// more after they were posted, and declaration infos to the banto that it read, whose answered ask is not relayed
/// ([`askrelay::unrelayed`]) `wait_ms` or more after the user answered. One per message (a declaration info is never a
/// question or a final, and only the newest ask on a message can be unrelayed).
fn answer_wait(l: &mut Ledger, now: i64, wait_ms: i64) -> Res<Vec<Alarm>> {
    let (rows, declares) = l.read(|tx| {
        let mut st = tx.prepare(
            "SELECT m.id, m.job, m.kind, m.created_at
               FROM messages m JOIN jobs r ON r.name=m.job AND r.state<>'done'
              WHERE m.kind IN ('question','final') AND m.recipient=?1 AND m.done_at IS NULL AND m.superseded=0
                AND m.created_at + ?2 <= ?3
              ORDER BY m.created_at, m.id",
        )?;
        let rows = st
            .query_map(params![Role::Banto.addr(), wait_ms, now], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut declares = Vec::new();
        for u in askrelay::unrelayed(tx)? {
            let at = u.answered_at.unwrap_or(now);
            if at + wait_ms > now {
                continue;
            }
            let body: Option<String> = tx
                .query_row(
                    "SELECT body FROM messages WHERE id=?1 AND recipient=?2 AND read_at IS NOT NULL",
                    params![u.message, Role::Banto.addr()],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(body) = body
                && message::is_declare(tx, u.message, u.kind, &body)?
            {
                declares.push((u, at));
            }
        }
        Ok((rows, declares))
    })?;
    let questions = rows.into_iter().map(|(id, job, kind, at)| Alarm {
        kind: names::ALARM_ANSWER_WAIT,
        text: format!(
            "{kind} {id} of job {job} has had no answer for {} min. Read it with {BIN} show {id} and answer it with {BIN} post answer {id}",
            timefmt::minutes_since(at, now)
        ),
        job: Some(job),
        task: None,
        agent: None,
        since: Some(at),
    });
    let declares = declares.into_iter().map(|(u, at)| {
        let (ask, id) = (ask::fmt_id(u.ask), u.message);
        Alarm {
            kind: names::ALARM_ANSWER_WAIT,
            text: format!(
                "the user answered ask {ask} on declaration info {id} of job {}, but it has not been relayed for {} min. Read it with {BIN} show {ask} and relay it with {BIN} post answer {id}",
                u.job,
                timefmt::minutes_since(at, now)
            ),
            job: Some(u.job),
            task: None,
            agent: None,
            since: Some(at),
        }
    });
    Ok(questions.chain(declares).collect())
}

/// Messages to the banto are unread and the newest banto terminal is not live (none registered, or its state is gone,
/// lost or closed), both for [`BANTO_DOWN_GRACE_MS`] or more.
fn banto_down(l: &mut Ledger, now: i64) -> Res<Vec<Alarm>> {
    let banto = Role::Banto.addr();
    let (oldest, term) = l.read(|tx| {
        let oldest: Option<i64> = tx.query_row(
            &format!("SELECT min(m.created_at) FROM messages m WHERE m.recipient=?1 AND {UNREAD_WHERE}"),
            params![banto],
            |r| r.get(0),
        )?;
        let term = tx
            .query_row(
                "SELECT name, status, status_at FROM terms WHERE role=?1 ORDER BY rowid DESC LIMIT 1",
                params![banto],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                    ))
                },
            )
            .optional()?;
        Ok((oldest, term))
    })?;
    let Some(oldest) = oldest else {
        return Ok(Vec::new());
    };
    let (what, down_at) = match term {
        None => ("no banto is registered".to_string(), oldest),
        Some((name, status, at)) => {
            let Some(st) = status.as_deref().and_then(TermStatus::read) else {
                return Ok(Vec::new());
            };
            match st {
                TermStatus::Gone | TermStatus::Dead | TermStatus::Lost | TermStatus::Closed => (
                    format!("banto terminal {name} is {st}"),
                    at.unwrap_or(oldest),
                ),
                TermStatus::Idle
                | TermStatus::Working
                | TermStatus::Blocked
                | TermStatus::Done
                | TermStatus::Other => return Ok(Vec::new()),
            }
        }
    };
    let since = oldest.max(down_at);
    if now - since < BANTO_DOWN_GRACE_MS {
        return Ok(Vec::new());
    }
    Ok(vec![Alarm {
        kind: names::ALARM_BANTO_DOWN,
        job: None,
        task: None,
        agent: None,
        since: Some(since),
        text: format!(
            "messages to the banto are unread and {what} ({} min). Start it with {BIN} banto start --sdk, or run {BIN} banto register in the banto's terminal",
            timefmt::minutes_since(since, now)
        ),
    }])
}

/// The lead of a job that is not done, or a worker or reviewer that owes its lead a report
/// ([`crate::wait::unreported_workers`]), whose agent died while its terminal stayed live (terms.status `dead`,
/// [`crate::hc::Peer::Dead`]). Nothing waiting on it would end, so the banto is woken to relaunch it.
fn agent_dead(l: &mut Ledger) -> Res<Vec<Alarm>> {
    l.read(|tx| {
        let mut st = tx.prepare(
            "SELECT t.name, t.job, t.role, t.status_at
               FROM terms t JOIN jobs r ON r.name=t.job AND r.state<>'done'
              WHERE t.status=?1
              ORDER BY t.status_at, t.rowid",
        )?;
        let rows = st
            .query_map(params![TermStatus::Dead], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::new();
        for (term, job, role, at) in rows {
            let Some(role) = Role::from_addr(&role) else {
                continue;
            };
            let fix = match &role {
                Role::Lead => format!("{BIN} reopen {job}"),
                Role::Worker(task) => format!("the lead runs {BIN} worker {task}"),
                Role::Reviewer(task) => format!("the lead runs {BIN} reviewer {task} --again"),
                Role::Banto | Role::Ui => continue,
            };
            let awaited = match &role {
                Role::Lead => true,
                Role::Worker(_) | Role::Reviewer(_) => crate::wait::unreported_workers(tx, &job)?
                    .values()
                    .any(|a| a.term == term),
                Role::Banto | Role::Ui => false,
            };
            if !awaited {
                continue;
            }
            out.push(Alarm {
                kind: names::ALARM_AGENT_DEAD,
                text: format!(
                    "the agent of {} of job {job} is not running (terminal {term} is left with only the shell). Relaunch it: {fix}",
                    role.addr()
                ),
                task: role.task().map(str::to_string),
                agent: Some(role.addr()),
                job: Some(job),
                since: at,
            });
        }
        Ok(out)
    })
}

/// A lead, worker or reviewer of a job that is not done blocked for `wait_ms` or more: its terminal state is blocked (a
/// permission prompt), or a worker's last report is BLOCKED or NEEDS_CONTEXT, nothing was sent to or from that worker
/// after it, and its task is neither merged nor removed.
fn agent_blocked(l: &mut Ledger, now: i64, wait_ms: i64) -> Res<Vec<Alarm>> {
    let (terms, reports, open) = l.read(|tx| {
        let mut st = tx.prepare(
            "SELECT t.name, t.job, t.role, t.status_at
               FROM terms t JOIN jobs r ON r.name=t.job AND r.state<>'done'
              WHERE t.status=?1 AND t.status_at + ?2 <= ?3
              ORDER BY t.status_at, t.rowid",
        )?;
        let terms = st
            .query_map(params![TermStatus::Blocked, wait_ms, now], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut st = tx.prepare(
            "SELECT m.job, m.sender, m.body, m.created_at
               FROM messages m JOIN jobs r ON r.name=m.job AND r.state<>'done'
              WHERE m.kind='report' AND m.superseded=0 AND m.created_at + ?1 <= ?2
                AND EXISTS (SELECT 1 FROM tasks t WHERE t.job=m.job AND ?3 || t.task=m.sender
                              AND t.removed_at IS NULL AND t.merged_at IS NULL)
                AND NOT EXISTS (SELECT 1 FROM messages n WHERE n.job=m.job AND n.id > m.id
                                  AND (n.sender=m.sender OR n.recipient=m.sender))
              ORDER BY m.created_at, m.id",
        )?;
        let reports = st
            .query_map(
                params![wait_ms, now, Role::Worker(String::new()).addr()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((terms, reports, perm::waiting(tx, None, now)?))
    })?;
    let mut out = Vec::new();
    for (term, job, role, at) in terms {
        let Some(role) = Role::from_addr(&role) else {
            continue;
        };
        match role {
            Role::Lead | Role::Worker(_) | Role::Reviewer(_) => {}
            Role::Banto | Role::Ui => continue,
        }
        let screen = match open.iter().find(|p| p.term == term) {
            Some(p) => format!(" or on the screen ({})", p.label()),
            None => String::new(),
        };
        out.push(Alarm {
            kind: names::ALARM_AGENT_BLOCKED,
            text: format!(
                "{} of job {job} has waited on a permission prompt for {} min (terminal {term}). Answer it there{screen}, or see {BIN} show {job}",
                role.addr(),
                timefmt::minutes_since(at, now)
            ),
            task: role.task().map(str::to_string),
            agent: Some(role.addr()),
            job: Some(job),
            since: Some(at),
        });
    }
    for (job, sender, body, at) in reports {
        let Some(Role::Worker(task)) = Role::from_addr(&sender) else {
            continue;
        };
        let Some(status) =
            crate::workers::report_status(&body).filter(|s| crate::workers::is_question(s))
        else {
            continue;
        };
        out.push(Alarm {
            kind: names::ALARM_AGENT_BLOCKED,
            text: format!(
                "worker {task} of job {job} reported {status} {} min ago and has no answer. The lead answers with {BIN} post rework {task}; see {BIN} show {job}",
                timefmt::minutes_since(at, now)
            ),
            job: Some(job),
            task: Some(task),
            agent: Some(sender),
            since: Some(at),
        });
    }
    Ok(out)
}

/// The error type (`error` of the StopFailure input) of a usage limit.
const LIMIT_ERROR: &str = "rate_limit";

/// Whether a mark with this `error` holds its agent: only a usage limit, after which Claude Code goes on by itself and
/// before whose end a new turn only fails again. After any other error nothing goes on by itself, so a message is the
/// retry (docs/decisions/20261225-hold-only-usage-limit.md).
pub(crate) fn holds(error: &str) -> bool {
    error == LIMIT_ERROR
}

/// The head of the meta key of every mark of a failed turn (`<head><role addr>[:<job>]`).
fn limited_head() -> String {
    format!("{}:", names::AGENT_LIMITED_META)
}

/// The meta key of the mark of a failed turn of `role` in `job` (None for the banto), which `hook::limited` writes and
/// removes.
pub(crate) fn limited_key(role: &Role, job: Option<&str>) -> String {
    match job {
        Some(job) => format!("{}{}:{job}", limited_head(), role.addr()),
        None => format!("{}{}", limited_head(), role.addr()),
    }
}

/// The usage-limit mark of the agent of `role` in `job` (None for the banto): the value of its mark when it [`holds`].
/// None without a mark, or when the turn ended on another error.
pub fn limit_mark(conn: &Connection, role: &Role, job: Option<&str>) -> Res<Option<String>> {
    Ok(
        ledger::meta_get(conn, &limited_key(role, job))?.filter(|v| {
            serde_json::from_str::<serde_json::Value>(v)
                .is_ok_and(|m| m["error"].as_str().is_some_and(holds))
        }),
    )
}

/// Whether the agent of `role` in `job` (None for the banto) has the usage-limit mark ([`limit_mark`]): its turn ended on
/// a usage limit and it has had no normal turn since. Delivery sends nothing to it while this is true, and the
/// banto gets no ask wake (`deliver::wake_asks`), tick wake (`sdk::tick_wake`) or free-slot wake (`sdk::queue_wake`).
pub fn is_limited(conn: &Connection, role: &Role, job: Option<&str>) -> Res<bool> {
    Ok(limit_mark(conn, role, job)?.is_some())
}

/// A role whose turn ended on a usage limit or an API error (the meta marks [`names::AGENT_LIMITED_META`] of
/// `hook::limited`), with no normal turn after it: the banto, or a lead, worker or reviewer of a job that is not done
/// (a worker or reviewer only while its task is neither removed nor merged).
fn agent_limited(l: &mut Ledger, now: i64) -> Res<Vec<Alarm>> {
    let head = limited_head();
    let rows = l.read(|tx| {
        let mut st = tx.prepare(
            "SELECT json_extract(m.value, '$.role'), json_extract(m.value, '$.job'),
                    json_extract(m.value, '$.error'), json_extract(m.value, '$.at')
               FROM meta m
              WHERE substr(m.key, 1, length(?1))=?1
                AND (json_extract(m.value, '$.job') IS NULL
                     OR EXISTS (SELECT 1 FROM jobs r WHERE r.name=json_extract(m.value, '$.job') AND r.state<>'done'))
                AND ((substr(json_extract(m.value, '$.role'), 1, length(?2))<>?2
                      AND substr(json_extract(m.value, '$.role'), 1, length(?3))<>?3)
                     OR EXISTS (SELECT 1 FROM tasks t WHERE t.job=json_extract(m.value, '$.job')
                                  AND json_extract(m.value, '$.role') IN (?2 || t.task, ?3 || t.task)
                                  AND t.removed_at IS NULL AND t.merged_at IS NULL))
              ORDER BY json_extract(m.value, '$.at'), m.key",
        )?;
        let rows = st
            .query_map(
                params![
                    head,
                    Role::Worker(String::new()).addr(),
                    Role::Reviewer(String::new()).addr()
                ],
                |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })?;
    let mut out = Vec::new();
    for (role, job, error, at) in rows {
        let Some(role) = Role::from_addr(&role) else {
            continue;
        };
        let min = timefmt::minutes_since(at, now);
        let text = match (&role, &job) {
            (Role::Banto, _) => format!(
                "the banto stopped on an API error ({error}) {min} min ago and has not gone on. When the usage limit resets (or the error is fixed), type to the banto in its terminal, or start it again with {BIN} banto start --sdk"
            ),
            (Role::Lead | Role::Worker(_) | Role::Reviewer(_), Some(job)) if holds(&error) => {
                format!(
                    "{} of job {job} stopped on an API error ({error}) {min} min ago and has not gone on. When the usage limit resets (or the error is fixed), type to it in its terminal; see {BIN} show {job}",
                    role.addr()
                )
            }
            (Role::Lead | Role::Worker(_) | Role::Reviewer(_), Some(job)) => format!(
                "{} of job {job} stopped on an API error ({error}) {min} min ago and does not go on by itself. A message reaches it and starts it again (after the fix, when a person must fix the error): {}; see {BIN} show {job}",
                role.addr(),
                restart_hand(&role, job)
            ),
            (Role::Lead | Role::Worker(_) | Role::Reviewer(_), None) | (Role::Ui, _) => continue,
        };
        out.push(Alarm {
            kind: names::ALARM_AGENT_LIMITED,
            task: role.task().map(str::to_string),
            agent: Some(role.addr()),
            job,
            since: Some(at),
            text,
        });
    }
    Ok(out)
}

/// How a message starts the agent of `role` again after an error that does not hold it ([`holds`]).
fn restart_hand(role: &Role, job: &str) -> String {
    let lead = format!("echo 'go on' | {BIN} post request {job}");
    match role {
        Role::Worker(task) => {
            format!("its lead runs echo 'go on' | {BIN} post rework {task} (tell the lead: {lead})")
        }
        Role::Reviewer(task) => {
            format!("its lead runs {BIN} reviewer {task} --again (tell the lead: {lead})")
        }
        Role::Lead | Role::Banto | Role::Ui => lead,
    }
}

/// The lines of the text status (one per alarm).
pub fn lines(alarms: &[Alarm]) -> Vec<String> {
    alarms
        .iter()
        .map(|a| format!("Alarm: {}", a.text))
        .collect()
}
