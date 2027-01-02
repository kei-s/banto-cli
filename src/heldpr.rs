//! The PRs of held jobs waiting on auto-merge (state held with a pr_head and a pr_url): bnt reads them with gh
//! ([`refresh`]), judges the change ([`judge`]) and wakes the banto once per reason ([`wake`], [`mark_woken`]) so the
//! banto runs `bnt reopen <job>` and the lead takes it on from `bnt next`. A merged PR is reopened by [`refresh`]
//! itself ([`lifecycle::reopen_launch`]); it wakes the banto only when that reopen fails. The terminal watcher and `bnt sdk tick` both
//! call these through `wake` (`wake::due`, `wake::mark`); both read in a child, `bnt hook held-pr` ([`spawn_read`]), so gh never holds them. What was read and what
//! was woken for sits in one meta row ([`names::HELD_PR_META`]); the ledger's schema does not change. The marks of the
//! wakes belong to one hold ([`hold_round`]): held again after a reopen, the job wakes again for the same reason, and
//! one hold wakes at most [`HELD_PR_WAKES_MAX`] times.
//!
//! The same child also reads PRs of done jobs that GitHub may merge without an approval ([`done_targets`]), only to write
//! the end of the PR in the ledger for the digest: that wakes nobody and changes no job.
//!
//! And it turns off the auto-merge of every job, closed ones too, that is left on without a ground ([`retry_left_on`]):
//! a turn-off whose gh failed, or a step that died. While gh keeps failing, the banto is woken ([`LEFT_ON`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Child;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::context::{Binding, Ctx, Role};
use crate::deliver;
use crate::env::Env;
use crate::error::Res;
use crate::ext::gh::{self, PrState, PrView};
use crate::flow::{self, PrChange, Watch};
use crate::ground;
use crate::ledger::{self, Ledger};
use crate::lifecycle;
use crate::limits::{
    BASE_DEFAULT, DONE_PR_READ_MINUTES, DONE_PR_READ_MS, HELD_PR_STALLED_MINUTES, HELD_PR_WAKES_MAX,
};
use crate::message;
use crate::names::{self, BIN};
use crate::records::JobState;
use crate::timefmt;

/// The reason word when gh could not read the PR for [`deliver::STALE_MINUTES`].
pub const UNREADABLE: &str = "unreadable";

/// The reason word when the PR was read ready with auto-merge on ([`PrView::ready_on_auto`]) for
/// [`HELD_PR_STALLED_MINUTES`] and GitHub still did not merge it.
pub const STALLED: &str = "stalled";

/// The reason word when gh failed [`LEFT_ON_FAILS`] times in a row to turn off an auto-merge that has no ground.
pub const LEFT_ON: &str = "left-on";

/// The failures in a row after which the banto is told (`TELL` in spec/ApprovalModel.qnt).
const LEFT_ON_FAILS: u32 = 2;

/// What the reader keeps of a job whose auto-merge it could not turn off yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Left {
    pr: u64,
    /// why the merge has no ground
    why: String,
    /// the failures in a row, and the last error
    fails: u32,
    line: String,
    /// the banto was woken for this run of failures
    told: bool,
    /// the wakes while the auto-merge stays left on (at most [`HELD_PR_WAKES_MAX`])
    wakes: u32,
    /// the time of the last try (ms)
    tried: i64,
}

impl Left {
    /// Not to be tried at `now`: the banto knows of it (or is told no more), so the tries come only every
    /// [`DONE_PR_READ_MINUTES`]. The gh quota is shared by every job on the machine.
    fn rests(&self, now: i64, minute_ms: i64) -> bool {
        (self.told || self.wakes >= HELD_PR_WAKES_MAX)
            && now - self.tried < DONE_PR_READ_MINUTES * minute_ms
    }
}

/// A held or done job and its PR that bnt reads.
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

/// A run of reads that all showed the PR ready ([`PrView::ready_on_auto`]), in one hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ready {
    /// The first read of the run (ms).
    pub since: i64,
    /// The hold round ([`hold_round`]) of the run.
    pub round: Option<i64>,
    /// The banto was woken for this run ([`STALLED`]). It is not in [`Seen::woken`], which a read with no change clears.
    #[serde(default)]
    pub told: bool,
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
    /// The current run of ready reads (None after a read that worked and was not ready; a failed read keeps it).
    #[serde(default)]
    pub ready: Option<Ready>,
    /// The reason word the banto was last woken for ([`STALLED`] is in [`Ready::told`]).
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

    /// The run of ready reads when it is of `round` and lasted [`HELD_PR_STALLED_MINUTES`] up to the last read. A failed
    /// last read gives None: it does not show the PR ready.
    fn stall(&self, round: Option<i64>, minute_ms: i64) -> Option<&Ready> {
        let at = self.read_at.filter(|_| self.fail_since.is_none())?;
        self.ready
            .as_ref()
            .filter(|r| r.round == round && at - r.since >= HELD_PR_STALLED_MINUTES * minute_ms)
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
        PrChange::AutoOff => "auto-off",
        PrChange::Feedback(..) => "feedback",
        PrChange::Ready => "ready",
    }
}

/// The change bnt wakes the banto for (None: keep waiting): [`PrView::change_in`] with the job's way of waiting
/// ([`flow::watch_of`]; Off counts as auto-merge), the same judgment as `bnt wait --pr`. With it, whether the PR is
/// ready ([`PrView::ready_on_auto`]).
pub fn judge(conn: &Connection, job: &str, view: &PrView) -> Res<(Option<PrChange>, bool)> {
    let w = match flow::watch_of(conn, job)? {
        Watch::Off | Watch::Auto => Watch::Auto,
        Watch::Serial => Watch::Serial,
    };
    Ok((view.change_in(&w), view.ready_on_auto(&w)))
}

fn cwd_of(t: &Target, root: &Path) -> PathBuf {
    t.repo
        .as_deref()
        .map(Path::new)
        .filter(|p| p.is_dir())
        .unwrap_or(root)
        .to_path_buf()
}

fn load_left(conn: &Connection) -> Res<BTreeMap<String, Left>> {
    Ok(ledger::meta_get(conn, names::LEFT_ON_META)?
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default())
}

fn store_left(conn: &Connection, m: &BTreeMap<String, Left>) -> Res<()> {
    if m.is_empty() {
        ledger::meta_del(conn, names::LEFT_ON_META)?;
        return Ok(());
    }
    ledger::meta_put(conn, names::LEFT_ON_META, &json!(m).to_string())
}

/// Turns off every auto-merge that is left on ([`ground::all_left_on`]). A failure is counted for the wake ([`wake`]);
/// the next run tries again, or a later one once the banto was woken ([`Left::rests`]). Nothing left on, no gh.
fn retry_left_on(l: &mut Ledger, env: &Env) -> Res<()> {
    let before = l.read(|tx| load_left(tx))?;
    let (now, minute_ms) = (timefmt::now_ms(), deliver::minute_ms(env));
    let mut after = BTreeMap::new();
    for (r, left) in ground::all_left_on(l)? {
        let was = before.get(&r.name).cloned().unwrap_or_default();
        if was.rests(now, minute_ms) {
            after.insert(r.name, was);
            continue;
        }
        let data = ground::off_event(left.pr, names::HOOK_HELD_PR, &left.why);
        let done = ground::turn_off(l, env, &r, left.pr, names::HOOK_HELD_PR, &data);
        let row = match done {
            Err(f) => Left {
                pr: left.pr,
                why: left.why.line(),
                fails: was.fails + 1,
                line: crate::external::inline(&f.msg),
                tried: now,
                ..was
            },
            // a call that worked starts the count again; the row goes once nothing is left on
            Ok(_) if ground::left_on(l, &r)?.is_some() => Left {
                fails: 0,
                told: false,
                tried: now,
                ..was
            },
            Ok(_) => continue,
        };
        after.insert(r.name, row);
    }
    if after == before {
        return Ok(());
    }
    l.write_quiet(|tx| {
        // a wake can have been marked during the gh calls
        for (job, now) in load_left(tx)? {
            if let Some(row) = after.get_mut(&job)
                && row.fails > 0
            {
                row.told |= now.told;
                row.wakes = row.wakes.max(now.wakes);
            }
        }
        store_left(tx, &after)
    })
}

/// Read the PRs of the targets that are due with gh, one `gh pr view` and one `gh pr checks` per target ([`gh::pr_watch`]), and record each result as it comes. A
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
        let mut view = match &gh {
            Ok(gh) => gh::pr_watch(gh, &cwd_of(t, &l.root), t.pr, &mut Default::default()).ok(),
            Err(_) => None,
        };
        if let Some(v) = view.as_mut() {
            flow::note_checks(l, &t.job, v)?;
        }
        n += 1;
        let judged = match &view {
            Some(v) => Some(l.read(|tx| judge(tx, &t.job, v))?),
            None => None,
        };
        // a merged PR: bnt reopens the job itself and the lead takes it on; the job is no longer a target, so `store`
        // drops its mark and no wake comes. When reopen refuses (the lead's agent runs, hc does not answer), the merge
        // stays a reason and wakes the banto as before
        if matches!(judged, Some((Some(PrChange::Merged), _)))
            && reopen_merged(l, env, &t.job).is_ok()
        {
            l.write_quiet(|tx| store(tx, load(tx)?))?;
            continue;
        }
        l.write_quiet(|tx| {
            let mut m = load(tx)?;
            let s = m.entry(t.job.clone()).or_default();
            s.read_at = Some(now);
            if let Some((c, ready)) = &judged {
                s.fail_since = None;
                let round = hold_round(tx, &t.job)?;
                let run = s.ready.take().filter(|r| r.round == round);
                s.ready = ready.then(|| {
                    run.unwrap_or(Ready {
                        since: now,
                        round,
                        told: false,
                    })
                });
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
        agents: Vec::new(),
    };
    lifecycle::reopen_launch(env, l, &ctx, job, None)?;
    Ok(())
}

/// The PRs of the jobs closed in the last [`DONE_PR_READ_MS`] that the digest would list if GitHub merged them, and whose
/// end the ledger does not know ([`crate::digest::unasked_open`]).
fn done_targets(conn: &Connection, now: i64) -> Res<Vec<Target>> {
    let jobs = conn
        .prepare(
            "SELECT name, repo, base FROM jobs
              WHERE state=?1 AND closed_at>=?2 AND pr_url IS NOT NULL ORDER BY name",
        )?
        .query_map(params![JobState::Done, now - DONE_PR_READ_MS], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<Vec<(String, Option<String>, Option<String>)>>>()?;
    let mut out = Vec::new();
    for (job, repo, base) in jobs {
        for pr in crate::digest::unasked_open(conn, &job)? {
            out.push(Target {
                job: job.clone(),
                pr,
                repo: repo.clone(),
                base: base.clone().unwrap_or_else(|| BASE_DEFAULT.to_string()),
            });
        }
    }
    Ok(out)
}

/// When each PR of [`done_targets`] was last read (ms), by [`done_key`].
fn done_read(conn: &Connection) -> Res<BTreeMap<String, i64>> {
    Ok(ledger::meta_get(conn, names::DONE_PR_META)?
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default())
}

fn done_key(t: &Target) -> String {
    format!("{}#{}", t.job, t.pr)
}

/// The PR of a done job to read now: of those not read for [`DONE_PR_READ_MINUTES`], the one read longest ago.
fn done_due(conn: &Connection, now: i64, minute_ms: i64) -> Res<Option<Target>> {
    let read = done_read(conn)?;
    Ok(done_targets(conn, now)?
        .into_iter()
        .map(|t| (read.get(&done_key(&t)).copied(), t))
        .filter(|(at, _)| at.is_none_or(|at| now - at >= DONE_PR_READ_MINUTES * minute_ms))
        .min_by_key(|(at, _)| *at)
        .map(|(_, t)| t))
}

/// Read one PR of a done job ([`done_due`]) and write its merge or its close in the ledger. One per run, so that a slow
/// gh does not hold back the next read of the held jobs for long. A failed read writes only its time.
fn refresh_done(l: &mut Ledger, env: &Env) -> Res<usize> {
    let now = timefmt::now_ms();
    let Some(t) = l.read(|tx| done_due(tx, now, deliver::minute_ms(env)))? else {
        return Ok(0);
    };
    let view = gh::gh_bin(env)
        .and_then(|gh| gh::pr_view(&gh, &cwd_of(&t, &l.root), t.pr))
        .ok();
    l.write_quiet(|tx| {
        if let Some(v) = &view {
            let head = v.head.as_deref();
            match (&v.state, &v.merge_commit) {
                (PrState::Merged, Some(merge)) => {
                    crate::approval::note_merged(tx, &t.job, t.pr, merge, head)?;
                }
                (PrState::Closed, _) => flow::note_closed(tx, &t.job, t.pr, head)?,
                // open, or a merge whose commit gh does not show yet
                (PrState::Merged | PrState::Open | PrState::Other(_), _) => {}
            }
        }
        let mut read = done_read(tx)?;
        read.insert(done_key(&t), now);
        let live: Vec<String> = done_targets(tx, now)?.iter().map(done_key).collect();
        read.retain(|k, _| live.contains(k));
        if read.is_empty() {
            ledger::meta_del(tx, names::DONE_PR_META)?;
            return Ok(());
        }
        ledger::meta_put(tx, names::DONE_PR_META, &json!(read).to_string())
    })?;
    Ok(1)
}

/// [`retry_left_on`], [`refresh`], then [`refresh_done`], holding the reader's lock (`locks/held-pr`, [`names::HELD_PR_LOCK`]); when another reader holds it, read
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
    retry_left_on(l, env)?;
    Ok(refresh(l, env, tick_ms)? + refresh_done(l, env)?)
}

/// Whether [`retry_left_on`] has something to do: an auto-merge to try now, or a row to drop because it is off.
fn left_due(conn: &Connection, env: &Env) -> Res<bool> {
    let rows = load_left(conn)?;
    let on = ground::may_be_left_on(conn, &env.state_root()?)?;
    let (now, minute_ms) = (timefmt::now_ms(), deliver::minute_ms(env));
    Ok(rows.keys().any(|job| !on.contains(job))
        || on
            .iter()
            .any(|job| !rows.get(job).is_some_and(|x| x.rests(now, minute_ms))))
}

/// Spawn the reader `bnt hook held-pr` and do not wait (its own process group, null stdio; gh can take up to its
/// timeout per PR). None when there is no held target, no PR of a done job is due and no auto-merge that is left on is due (no child, no gh). The terminal watcher and `bnt sdk tick` both call
/// this; the result reaches the ledger and the next judgment ([`wake`]) picks it up.
pub fn spawn_read(conn: &Connection, env: &Env) -> Res<Option<Child>> {
    if targets(conn)?.is_empty()
        && done_due(conn, timefmt::now_ms(), deliver::minute_ms(env))?.is_none()
        && !left_due(conn, env)?
    {
        return Ok(None);
    }
    let mut c = crate::sys::bnt_cmd(env)?;
    c.args(["hook", names::HOOK_HELD_PR]);
    Ok(Some(crate::sys::spawn_detached(
        env,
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
/// banto was last woken for in the current hold ([`hold_round`]); or [`STALLED`] ([`Seen::stall`]), once per run of ready
/// reads. Nothing once that hold has woken [`HELD_PR_WAKES_MAX`] times. The last wake of a hold says no more come.
///
/// Also due: an auto-merge that the reader could not turn off ([`LEFT_ON`]), once per run of failures.
pub fn wake(conn: &Connection, now: i64, minute_ms: i64) -> Res<Option<HeldWake>> {
    let mut items = Vec::new();
    let mut lines = Vec::new();
    for (job, left) in load_left(conn)? {
        if left.fails < LEFT_ON_FAILS
            || left.told
            || left.wakes >= HELD_PR_WAKES_MAX
            || ground::may_be_on(conn, &job)?.is_none()
        {
            continue;
        }
        lines.push(deliver::marked(&format!(
            "{BIN} job {job} PR #{}: GitHub may still merge it, and gh failed {} times in a row to turn its auto-merge off ({}). Last error: {} → check gh auth status and the network ({BIN} tries again every {DONE_PR_READ_MINUTES} minutes; {BIN} next names the PR until it is off)",
            left.pr, left.fails, left.why, left.line
        )));
        items.push((job, LEFT_ON.to_string()));
    }
    let m = load(conn)?;
    for t in if m.is_empty() {
        Vec::new()
    } else {
        targets(conn)?
    } {
        let Some(s) = m.get(&t.job) else { continue };
        let round = hold_round(conn, &t.job)?;
        let (woken, wakes) = s.marks(round);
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
            _ if s.stall(round, minute_ms).is_some_and(|r| !r.told) => (
                STALLED.to_string(),
                format!(
                    "the PR is ready and auto-merge is on, but GitHub has not merged it for {HELD_PR_STALLED_MINUTES} min"
                ),
            ),
            _ => continue,
        };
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
        lines.push(deliver::marked(&format!(
            "{BIN} held job {} PR #{}: {line} → {BIN} reopen {} (the lead takes it on from {BIN} next){last}",
            t.job, t.pr, t.job
        )));
        items.push((t.job, reason));
    }
    Ok((!items.is_empty()).then_some(HeldWake { items, lines }))
}

/// Remember that the banto was woken for `items` in the current hold (one events note per job; one more,
/// [`names::OP_HELD_PR_CAPPED`], when the hold reaches [`HELD_PR_WAKES_MAX`]). Write it only after the wake was given
/// (exit 2, Posted).
pub fn mark_woken(conn: &Connection, items: &[(String, String)], actor: &str) -> Res<()> {
    let mut m = load(conn)?;
    let mut lefts = load_left(conn)?;
    for (job, reason) in items {
        let mut capped = false;
        if reason == LEFT_ON {
            if let Some(x) = lefts.get_mut(job) {
                x.told = true;
                x.wakes += 1;
            }
        } else if let Some(s) = m.get_mut(job) {
            let round = hold_round(conn, job)?;
            let (woken, wakes) = s.marks(round);
            s.woken = if reason == STALLED {
                let woken = woken.map(str::to_string);
                if let Some(r) = s.ready.as_mut() {
                    r.told = true;
                }
                woken
            } else {
                Some(reason.clone())
            };
            s.round = round;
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
    if items.iter().any(|(_, reason)| reason == LEFT_ON) {
        store_left(conn, &lefts)?;
    }
    store(conn, m)
}

/// Whether the banto was last woken for `job` because its PR stalled ([`STALLED`]) and auto-merge was not turned on
/// again after it (no automerge enable or carry). Read from events: the row of [`names::HELD_PR_META`] goes with the hold.
pub fn told_stalled(conn: &Connection, job: &str) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM events w
            WHERE w.seq=(SELECT max(seq) FROM events
                          WHERE job=?1 AND ev='note' AND json_extract(data, '$.op')=?2)
              AND json_extract(w.data, '$.reason')=?3
              AND NOT EXISTS(SELECT 1 FROM events a
                              WHERE a.job=?1 AND a.ev=?4 AND a.seq > w.seq
                                AND json_extract(a.data, '$.op') IN ('enable', 'carry')))",
        params![job, names::OP_HELD_PR_WAKE, STALLED, flow::EV_AUTOMERGE],
        |r| r.get(0),
    )?)
}
