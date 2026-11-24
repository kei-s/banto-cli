//! The alarms: `alarms[]` of `status --json` and the alarm lines of the text status.
//!
//! - [`collect`] is the one place that decides them. The kind words are `names::ALARM_*`
//! - the UI runs `status --json --all --no-hc` every few seconds, so this stays light: no outside commands (free space
//!   comes from statvfs), and quick_check runs once a day (its result and time are kept in a file under the root). It
//!   runs with `--no-hc` too
//! - when one check cannot read or write, it warns and the others go on (status does not stop)
//! - the time the status of role ui last read is in a file under the root ([`mark_ui_seen`]), not in the ledger

use std::fs;
use std::path::Path;

use rusqlite::params;
use serde::Serialize;

use crate::config::Config;
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::ledger::Ledger;
use crate::names::{self, BIN};
use crate::timefmt;

/// The margin after the verify limit (`verify::TIMEOUT_S` or the run's `timeout_s`) before it is reported.
const VERIFY_GRACE_MS: i64 = 300 * 1000;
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
    warn(names::ALARM_SPACE_LOW, Ok(space_low(&l.root, env)));
    warn(names::ALARM_UI_STALE, Ok(ui_stale(&l.root, now)));
    warn(names::ALARM_LEDGER_CHECK, ledger_check(l, now));
    out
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
            since: Some(at),
        });
    }
    Ok(out)
}

/// The free space of the state root fell below the worktree gate plus [`SPACE_MARGIN_MB`] (nothing when statvfs cannot
/// read it).
fn space_low(root: &Path, env: &Env) -> Vec<Alarm> {
    let Some(free_mb) = crate::space::free_bytes(root).map(|b| b / MB) else {
        return Vec::new();
    };
    let gate = Config::load(env).worktree_min_free_mb(env);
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
        since: None,
        text: format!(
            "free space under the state root, {free_mb} MB, {state} {gate} MB{refuse}. Delete the target dirs of unneeded worktrees and old releases"
        ),
    }]
}

/// The status mark of the screen (role ui) is older than [`UI_STALE_MS`] (nothing when there has never been a mark).
fn ui_stale(root: &Path, now: i64) -> Vec<Alarm> {
    let p = root.join(names::UI_SEEN_FILE);
    let Some(at) = read_ms(&p) else {
        return Vec::new();
    };
    if now - at < UI_STALE_MS {
        return Vec::new();
    }
    vec![Alarm {
        kind: names::ALARM_UI_STALE,
        job: None,
        task: None,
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
        since: Some(at),
        text: format!(
            "the ledger's quick_check is not ok ({res}). Check with {BIN} doctor and decide whether to restore from a backup"
        ),
    }])
}

/// The lines of the text status (one per alarm).
pub fn lines(alarms: &[Alarm]) -> Vec<String> {
    alarms
        .iter()
        .map(|a| format!("Alarm: {}", a.text))
        .collect()
}
