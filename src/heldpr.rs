//! The PRs of held jobs waiting on auto-merge (state held with a pr_head and a pr_url): bnt reads them with gh
//! ([`refresh`]), judges the change ([`judge`]) and wakes the banto once per reason ([`wake`], [`mark_woken`]) so the
//! banto runs `bnt reopen <job>` and the lead takes it on from `bnt next`. A merged PR is reopened by [`refresh`]
//! itself ([`lifecycle::reopen_launch`]); it wakes the banto only when that reopen fails. The terminal watcher and `bnt sdk tick` both
//! call these through `wake` (`wake::due`, `wake::mark`); both read in a child, `bnt hook held-pr` ([`spawn_read`]), so gh never holds them. What was read and what
//! was woken for sits in one meta row ([`names::HELD_PR_META`]); the ledger's schema does not change. The marks of the
//! wakes belong to one hold ([`hold_round`]): held again after a reopen, the job wakes again for the same reason, and
//! one hold wakes at most [`HELD_PR_WAKES_MAX`] times.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Child;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::context::{Binding, Ctx, Role};
use crate::deliver;
use crate::env::Env;
use crate::error::Res;
use crate::ext::gh::{self, PrView};
use crate::flow::{self, PrChange, Watch};
use crate::ledger::{self, Ledger};
use crate::lifecycle;
use crate::limits::{BASE_DEFAULT, HELD_PR_WAKES_MAX};
use crate::message;
use crate::names::{self, BIN};
use crate::records::JobState;
use crate::timefmt;

/// The reason word when gh could not read the PR for [`deliver::STALE_MINUTES`].
pub const UNREADABLE: &str = "unreadable";

/// A held job whose PR bnt watches.
#[derive(Debug, Clone)]
pub struct Target {
    pub job: String,
    pub pr: u64,
    pub repo: Option<String>,
    pub base: String,
}

/// The targets: state held, pr_head set (auto-merge was enabled) and a PR URL with a number. A job held after pr create
/// while it waits for the merge approval has no pr_head and is not a target.
pub fn targets(conn: &Connection) -> Res<Vec<Target>> {
    let mut st = conn.prepare(
        "SELECT name, pr_url, repo, base FROM jobs
          WHERE state=?1 AND pr_head IS NOT NULL AND pr_url IS NOT NULL AND pr_url != ''
          ORDER BY name",
    )?;
    let rows = st
        .query_map(params![JobState::Held], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(job, url, repo, base)| {
            Some(Target {
                job,
                pr: flow::pr_number(&url)?,
                repo,
                base: base.unwrap_or_else(|| BASE_DEFAULT.to_string()),
            })
        })
        .collect())
}

/// What bnt last read of one job's PR.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    /// The last read (ms; ok or failed). Gives the interval between reads.
    #[serde(default)]
    pub read_at: Option<i64>,
    /// The first failed read of the current run of failures (None after a read that worked).
    #[serde(default)]
    pub fail_since: Option<i64>,
    /// The reason word of the last read that worked (None: nothing changed).
    #[serde(default)]
    pub reason: Option<String>,
    /// Its one-line description.
    #[serde(default)]
    pub line: Option<String>,
    /// The reason word the banto was last woken for.
    #[serde(default)]
    pub woken: Option<String>,
    /// The hold round ([`hold_round`]) `woken` and `wakes` belong to. A different round (held again after a reopen)
    /// means no mark.
    #[serde(default)]
    pub round: Option<i64>,
    /// The times the banto was woken during that round.
    #[serde(default)]
    pub wakes: u32,
}

impl Seen {
    /// The reason woken for and the wakes, counted only when they belong to `round`.
    fn marks(&self, round: Option<i64>) -> (Option<&str>, u32) {
        if self.round == round {
            (self.woken.as_deref(), self.wakes)
        } else {
            (None, 0)
        }
    }
}

/// The hold round of `job`: the seq of the last transition to held in events (None when none is recorded). Each hold
/// writes a new one, so a job reopened and held again has a new round.
pub fn hold_round(conn: &Connection, job: &str) -> Res<Option<i64>> {
    Ok(conn.query_row(
        "SELECT max(seq) FROM events WHERE job=?1 AND ev=?2 AND json_extract(data, '$.to')=?3",
        params![job, names::EV_TRANSITION, JobState::Held],
        |r| r.get::<_, Option<i64>>(0),
    )?)
}

fn load(conn: &Connection) -> Res<BTreeMap<String, Seen>> {
    Ok(ledger::meta_get(conn, names::HELD_PR_META)?
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default())
}

/// Write the map back, keeping only the current targets (a job reopened, closed or with pr_head cleared drops out;
/// holding it again starts afresh).
fn store(conn: &Connection, mut m: BTreeMap<String, Seen>) -> Res<()> {
    let live: Vec<String> = targets(conn)?.into_iter().map(|t| t.job).collect();
    m.retain(|k, _| live.contains(k));
    if m.is_empty() {
        ledger::meta_del(conn, names::HELD_PR_META)?;
        return Ok(());
    }
    ledger::meta_put(conn, names::HELD_PR_META, &json!(m).to_string())
}

/// The reason word of a change.
fn word(c: &PrChange) -> &'static str {
    match c {
        PrChange::Merged => "merged",
        PrChange::Closed => "closed",
        PrChange::Behind => "behind",
        PrChange::Dirty => "dirty",
        PrChange::ChecksFailed(_) => "checks-failed",
        PrChange::ChangesRequested(_) => "changes-requested",
        PrChange::AutoOff => "auto-off",
        PrChange::Feedback(..) => "feedback",
        PrChange::Ready => "ready",
    }
}

/// The required checks recorded when auto-merge was enabled (the `required` of the last automerge enable or carry that
/// has one). None when none is recorded (older records) or the list is empty.
pub fn recorded_required(conn: &Connection, job: &str) -> Res<Option<Vec<String>>> {
    let data: Option<String> = conn
        .query_row(
            "SELECT data FROM events WHERE job=?1 AND ev=?2
               AND json_extract(data, '$.op') IN ('enable', 'carry')
               AND json_extract(data, '$.required') IS NOT NULL
             ORDER BY seq DESC LIMIT 1",
            params![job, flow::EV_AUTOMERGE],
            |r| r.get(0),
        )
        .optional()?;
    let v: Value = data
        .and_then(|d| serde_json::from_str(&d).ok())
        .unwrap_or(Value::Null);
    let list: Vec<String> = v
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    Ok((!list.is_empty()).then_some(list))
}

/// Whether the base requires the branch to be up to date (strict) for its required checks, as recorded at automerge
/// enable (`strict` of the last enable or carry that has one). None when not recorded or not known.
pub fn recorded_strict(conn: &Connection, job: &str) -> Res<Option<bool>> {
    Ok(conn
        .query_row(
            "SELECT json_extract(data, '$.strict') FROM events WHERE job=?1 AND ev=?2
               AND json_extract(data, '$.op') IN ('enable', 'carry')
               AND json_extract(data, '$.strict') IS NOT NULL
             ORDER BY seq DESC LIMIT 1",
            params![job, flow::EV_AUTOMERGE],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten()
        .map(|v| v != 0))
}

/// Whether the failed-check entry (`<name> (<conclusion>)`, [`PrView::failed_checks`]) is the check `name`.
fn is_check(entry: &str, name: &str) -> bool {
    entry
        .strip_prefix(&crate::external::inline(name))
        .is_some_and(|rest| rest.starts_with(" ("))
}

/// The change bnt wakes the banto for (None: keep waiting). [`PrView::change_in`] with the job's way of waiting
/// ([`flow::watch_of`]), where a failed check counts only when it is a required one: the serial wait's checks, else the
/// required checks recorded at automerge enable ([`recorded_required`]), else every failed check. BEHIND counts only
/// when the base is known to be strict ([`recorded_strict`]): without strict, auto-merge goes on while behind, and the
/// base moving would wake the banto again and again.
pub fn judge(conn: &Connection, job: &str, view: &PrView) -> Res<Option<PrChange>> {
    let w = flow::watch_of(conn, job)?;
    let required = match &w {
        Watch::Serial(r, _) if !r.is_empty() => Some(r.clone()),
        Watch::Off | Watch::Auto | Watch::Serial(..) => recorded_required(conn, job)?,
    };
    let mut v = view.clone();
    if v.merge_state == "BEHIND" && recorded_strict(conn, job)? != Some(true) {
        v.merge_state.clear();
    }
    if let Some(r) = required {
        v.failed_checks
            .retain(|f| r.iter().any(|name| is_check(f, name)));
    }
    let w = if w == Watch::Off { Watch::Auto } else { w };
    Ok(v.change_in(&w))
}

fn cwd_of(t: &Target, root: &Path) -> PathBuf {
    t.repo
        .as_deref()
        .map(Path::new)
        .filter(|p| p.is_dir())
        .unwrap_or(root)
        .to_path_buf()
}

/// Read the PRs of the targets that are due with gh, one `gh pr view` per target, and record each result as it comes. A
/// target is due when its last read is at least half of `tick_ms` ago: the callers (the watcher's tick, the SDK host's
/// tick) come once per `tick_ms`, and the half keeps a read that started a little late from being skipped. No target,
/// no gh. A failed read (gh missing, an error, a timeout) changes nothing but the times. Returns the number of reads.
pub fn refresh(l: &mut Ledger, env: &Env, tick_ms: u64) -> Res<usize> {
    let ts = l.read(|tx| targets(tx))?;
    if ts.is_empty() {
        if l.read(|tx| ledger::meta_get(tx, names::HELD_PR_META))?
            .is_some()
        {
            l.write_quiet(|tx| store(tx, load(tx)?))?;
        }
        return Ok(0);
    }
    let gap = i64::try_from(tick_ms / 2).unwrap_or(i64::MAX);
    let seen = l.read(|tx| load(tx))?;
    let gh = gh::gh_bin(env);
    let mut n = 0;
    for t in &ts {
        let now = timefmt::now_ms();
        if seen
            .get(&t.job)
            .and_then(|s| s.read_at)
            .is_some_and(|at| now - at < gap)
        {
            continue;
        }
        let view = match &gh {
            Ok(gh) => gh::pr_view(gh, &cwd_of(t, &l.root), t.pr).ok(),
            Err(_) => None,
        };
        n += 1;
        let change = match &view {
            Some(v) => Some(l.read(|tx| judge(tx, &t.job, v))?),
            None => None,
        };
        // a merged PR: bnt reopens the job itself and the lead takes it on; the job is no longer a target, so `store`
        // drops its mark and no wake comes. When reopen refuses (the lead's agent runs, hc does not answer), the merge
        // stays a reason and wakes the banto as before
        if matches!(change, Some(Some(PrChange::Merged))) && reopen_merged(l, env, &t.job).is_ok() {
            l.write_quiet(|tx| store(tx, load(tx)?))?;
            continue;
        }
        l.write_quiet(|tx| {
            let mut m = load(tx)?;
            let s = m.entry(t.job.clone()).or_default();
            s.read_at = Some(now);
            if let Some(c) = &change {
                s.fail_since = None;
                s.reason = c.as_ref().map(|c| word(c).to_string());
                s.line = c.as_ref().map(|c| c.line(&t.base));
                if s.reason.is_none() {
                    // the trouble went away: a new one wakes again
                    s.woken = None;
                }
            } else {
                s.fail_since = s.fail_since.or(Some(now));
            }
            store(tx, m)
        })?;
    }
    Ok(n)
}

/// Reopen a held job whose PR merged, as the banto's `bnt reopen <job>` does ([`lifecycle::reopen_launch`]), with bnt
/// as the banto. The config is checked first, as `bnt reopen` does.
fn reopen_merged(l: &mut Ledger, env: &Env, job: &str) -> Res<()> {
    crate::config::Config::load(env).require_sound("reopen")?;
    let ctx = Ctx {
        role: Some(Role::Banto),
        job: None,
        term: None,
        binding: Binding::Bound,
    };
    lifecycle::reopen_launch(env, l, &ctx, job, None)?;
    Ok(())
}

/// [`refresh`] holding the reader's lock (`locks/held-pr`, [`names::HELD_PR_LOCK`]); when another reader holds it, read
/// nothing. `bnt hook held-pr` runs this.
pub fn read_locked(l: &mut Ledger, env: &Env, tick_ms: u64) -> Res<usize> {
    let path = l.root.join(names::LOCKS_DIR).join(names::HELD_PR_LOCK);
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let f = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    match f.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(0),
        Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    refresh(l, env, tick_ms)
}

/// Spawn the reader `bnt hook held-pr` and do not wait (its own process group, null stdio; gh can take up to its
/// timeout per PR). None when there is no target (no child, no gh). The terminal watcher and `bnt sdk tick` both call
/// this; the result reaches the ledger and the next judgment ([`wake`]) picks it up.
pub fn spawn_read(conn: &Connection, env: &Env) -> Res<Option<Child>> {
    if targets(conn)?.is_empty() {
        return Ok(None);
    }
    let mut c = crate::sys::bnt_cmd(env)?;
    c.args(["hook", names::HOOK_HELD_PR]);
    Ok(Some(crate::sys::spawn_detached(
        &mut c,
        crate::sys::Detach::Group,
    )?))
}

/// A wake due for held jobs' PRs: the (job, reason word) pairs and the lines for the banto.
#[derive(Debug, Clone)]
pub struct HeldWake {
    pub items: Vec<(String, String)>,
    pub lines: Vec<String>,
}

/// The wake due at `now` (None if none): for each target, the reason of the last read that worked, or [`UNREADABLE`]
/// once reads have failed for [`deliver::STALE_MINUTES`] (in `minute_ms` units), when it differs from the reason the
/// banto was last woken for in the current hold ([`hold_round`]) and that hold has woken fewer than
/// [`HELD_PR_WAKES_MAX`] times. The last wake of a hold says no more come.
pub fn wake(conn: &Connection, now: i64, minute_ms: i64) -> Res<Option<HeldWake>> {
    let m = load(conn)?;
    if m.is_empty() {
        return Ok(None);
    }
    let mut items = Vec::new();
    let mut lines = Vec::new();
    for t in targets(conn)? {
        let Some(s) = m.get(&t.job) else { continue };
        let (reason, line) = match (&s.reason, &s.line) {
            (Some(r), Some(l)) => (r.clone(), l.clone()),
            _ if s
                .fail_since
                .is_some_and(|f| now - f >= deliver::STALE_MINUTES * minute_ms) =>
            {
                (
                    UNREADABLE.to_string(),
                    format!(
                        "cannot read the PR for {} min (check gh auth status and the network)",
                        deliver::STALE_MINUTES
                    ),
                )
            }
            _ => continue,
        };
        let (woken, wakes) = s.marks(hold_round(conn, &t.job)?);
        if woken == Some(reason.as_str()) || wakes >= HELD_PR_WAKES_MAX {
            continue;
        }
        let last = if wakes + 1 >= HELD_PR_WAKES_MAX {
            format!(
                " (wake {HELD_PR_WAKES_MAX} of {HELD_PR_WAKES_MAX} for this hold: no more wakes until it is held again; see {BIN} status)"
            )
        } else {
            String::new()
        };
        lines.push(format!(
            "{BIN} held job {} PR #{}: {line} → {BIN} reopen {} (the lead takes it on from {BIN} next){last}",
            t.job, t.pr, t.job
        ));
        items.push((t.job, reason));
    }
    Ok((!items.is_empty()).then_some(HeldWake { items, lines }))
}

/// Remember that the banto was woken for `items` in the current hold (one events note per job; one more,
/// [`names::OP_HELD_PR_CAPPED`], when the hold reaches [`HELD_PR_WAKES_MAX`]). Write it only after the wake was given
/// (exit 2, Posted).
pub fn mark_woken(conn: &Connection, items: &[(String, String)], actor: &str) -> Res<()> {
    let mut m = load(conn)?;
    for (job, reason) in items {
        let mut capped = false;
        if let Some(s) = m.get_mut(job) {
            let round = hold_round(conn, job)?;
            let (_, wakes) = s.marks(round);
            s.round = round;
            s.woken = Some(reason.clone());
            s.wakes = wakes + 1;
            capped = s.wakes == HELD_PR_WAKES_MAX;
        }
        message::event(
            conn,
            Some(job),
            actor,
            "note",
            &json!({"op": names::OP_HELD_PR_WAKE, "reason": reason}),
        )?;
        if capped {
            message::event(
                conn,
                Some(job),
                actor,
                "note",
                &json!({"op": names::OP_HELD_PR_CAPPED, "wakes": HELD_PR_WAKES_MAX}),
            )?;
        }
    }
    store(conn, m)
}
