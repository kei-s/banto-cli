//! The ground of auto-merge: why GitHub may merge a PR by itself, and what happens when that reason ends. The design is
//! in docs/decisions/20270102-auto-merge-off-when-its-ground-ends.md, the model in spec/ApprovalModel.qnt.
//!
//! - **Ground** ([`lost`]): the job did not end without success, and the merge needs no approval or its approval is
//!   still the one that counts
//! - **Intent** ([`Step::begin`]): the automerge event [`OP_ENABLING`], written right before each gh call that turns
//!   auto-merge on, so that the ledger knows of it also when bnt dies before its record. A later automerge event ends it
//!   (its key [`ENDS`] has the seq)
//! - **May be on** ([`may_be_on`]): `jobs.pr_head` is set, or an intent is open
//! - **Left on** ([`left_on`]): may be on, without a ground. The turn-offs, `bnt next`, a hold and the background reader
//!   (`heldpr`) all ask it, and [`turn_off`] is the one way off

use std::collections::BTreeSet;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::askall;
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::ext::gh::{PrState, gh_bin, pr_view};
use crate::ext::git::same_sha;
use crate::flow::{self, EV_AUTOMERGE, Unfinished, Watch};
use crate::ledger::Ledger;
use crate::lifecycle::{self, Outcome};
use crate::mergeask::{self, GO_BY_USER, MergeAsk, STEP_STOPPED};
use crate::message;
use crate::names::{self, BIN};
use crate::records::{self, JobFull, JobState};
use crate::{approval, sys, timefmt};

/// The op of an intent.
pub const OP_ENABLING: &str = "enabling";
/// The op of the event that ends the intents of a step whose gh call turned nothing on.
pub const OP_NOT_ENABLED: &str = "not-enabled";
/// The key of an automerge event with the intents it ends (their seqs).
const ENDS: &str = "ends";

/// What a merge step rests on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Basis {
    /// the merge approval it needs (None: it needs none)
    pub needs: Option<i64>,
    /// the user's own approval that covers it, needed or not
    pub by_user: Option<i64>,
}

impl Basis {
    /// What the merge step with the automerge event `step` rested on.
    fn of(conn: &Connection, job: &str, step: &Value) -> Res<Basis> {
        let approve = step["approve"].as_i64();
        if step["op"] == OP_ENABLING {
            return Ok(Basis {
                needs: approve,
                by_user: step[GO_BY_USER].as_i64(),
            });
        }
        // a go row says that nobody had to ask, and which approval covers the merge anyway
        if let Some(go) = step["go"].as_i64() {
            let by_user = conn
                .query_row(
                    "SELECT json_extract(data, ?2) FROM events WHERE seq=?1",
                    params![go, format!("$.{GO_BY_USER}")],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            return Ok(Basis {
                needs: None,
                by_user,
            });
        }
        let by_user = match approve {
            Some(ap)
                if step[STEP_STOPPED] != askall::WHY
                    && crate::delegate::delegated_head(conn, job, ap)?.is_none() =>
            {
                approve
            }
            Some(_) | None => None,
        };
        Ok(Basis {
            needs: approve,
            by_user,
        })
    }
}

/// Why a merge step has no ground (any more).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lost {
    /// the job ended without success
    Ended(Outcome),
    /// the user is asked about everything ([`askall::everything`]), and no approval of the user covers the merge
    AskAll(String),
    /// the merge approval `was` does not count any more: withdrawn, or replaced by `now`
    Approval { was: i64, now: Option<i64> },
    /// somebody turned auto-merge off while the step was on its way to turn it on again
    TurnedOff,
}

impl Lost {
    /// The `why` of the disable event, and the value of [`STEP_STOPPED`].
    pub fn word(&self) -> &'static str {
        match self {
            Lost::Ended(_) => "job-ended",
            Lost::AskAll(_) => askall::WHY,
            Lost::Approval { .. } => "approval-changed",
            Lost::TurnedOff => "turned-off",
        }
    }

    pub fn line(&self) -> String {
        match self {
            Lost::Ended(result) => format!("the job ended with {}", result.label()),
            Lost::AskAll(off) => format!(
                "the user is asked about everything now ({off}), and no approval of the user passed this merge"
            ),
            Lost::Approval { was, now: None } => {
                format!("the merge approval (message {was}) was withdrawn")
            }
            Lost::Approval {
                was,
                now: Some(now),
            } => format!("the merge approval (message {was}) was replaced by message {now}"),
            Lost::TurnedOff => "auto-merge was turned off meanwhile".to_string(),
        }
    }

    /// What the lead does next; `again` is the command of the step.
    pub fn fix(&self, again: &str) -> String {
        match self {
            Lost::Ended(_) => "nothing to do: the job is closed".to_string(),
            Lost::AskAll(_) => format!(
                "ask with {BIN} post question, or a final, that has \"- Approval: merge\". Run {again} again after the --approve merge answer"
            ),
            Lost::Approval { now: None, .. } => format!(
                "with {BIN} post question, ask the banto again for merge approval ({again} after the --approve merge answer comes)"
            ),
            Lost::Approval { now: Some(_), .. } => {
                format!("{again} again (it goes by the new approval)")
            }
            Lost::TurnedOff => format!("{again} when it should be on"),
        }
    }

    /// The refusal of the step; `what` says what became of the merge.
    pub fn fail(&self, what: &str, again: &str) -> Fail {
        Fail::new(
            Code::Guard,
            format!("{}. {what}", self.line()),
            self.fix(again),
        )
    }
}

/// Whether a merge step that rests on `basis` has no ground now. Every merge step asks it in the transaction that writes
/// its intent, its go or its record.
pub fn lost(conn: &Connection, job: &str, basis: Basis) -> Res<Option<Lost>> {
    let r = records::must_job_full(conn, job)?;
    if r.state == JobState::Done {
        match lifecycle::stored_outcome(r.result.as_deref()) {
            Some(o @ (Outcome::Failure | Outcome::Abort)) => return Ok(Some(Lost::Ended(o))),
            Some(Outcome::Success) | None => {}
        }
    }
    let newest = approval::approval(conn, job, "merge")?.map(|a| a.id);
    if let Some(off) = askall::everything(conn, job)?
        && (basis.by_user.is_none() || basis.by_user != newest)
    {
        return Ok(Some(Lost::AskAll(off)));
    }
    Ok(basis
        .needs
        .filter(|_| basis.needs != newest)
        .map(|was| Lost::Approval { was, now: newest }))
}

// ---------------------------------------------------------------- intents

/// An intent that no later event ended.
struct Intent {
    seq: i64,
    head: String,
    basis: Basis,
    /// its process, or the gh it started, still runs
    live: bool,
}

/// The condition on an event `e` that it is an open intent.
const OPEN_INTENT: &str = "e.ev='automerge' AND json_extract(e.data, '$.op')='enabling'
    AND NOT EXISTS(SELECT 1 FROM events x, json_each(x.data, '$.ends') s
                    WHERE x.job=e.job AND x.ev=e.ev AND x.seq>e.seq AND s.value=e.seq)";

fn open_intents(conn: &Connection, root: &Path, job: &str) -> Res<Vec<Intent>> {
    let rows = conn
        .prepare(&format!(
            "SELECT e.seq, e.data FROM events e WHERE e.job=?1 AND {OPEN_INTENT} ORDER BY e.seq"
        ))?
        .query_map(params![job], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(i64, String)>>>()?;
    rows.into_iter()
        .map(|(seq, data)| {
            let d: Value = serde_json::from_str(&data)?;
            Ok(Intent {
                seq,
                head: d["head"].as_str().unwrap_or_default().to_string(),
                basis: Basis::of(conn, job, &d)?,
                live: match d["lock"].as_str() {
                    Some(name) => held(&root.join(names::LOCKS_DIR).join(name))?,
                    None => false,
                },
            })
        })
        .collect()
}

/// Whether somebody holds the lock file of an intent. The gh of a step inherits the lock ([`Step::call`]), so a gh that
/// outlives its bnt counts as running. Two readers at once do not see each other (a shared lock).
fn held(path: &Path) -> Res<bool> {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    match f.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

fn dead(intents: &[Intent]) -> Vec<i64> {
    intents.iter().filter(|i| !i.live).map(|i| i.seq).collect()
}

/// A step that turns auto-merge of a PR on. It holds a lock file while it lives: an intent of a dead step is told from
/// one of a running step by it.
pub struct Step {
    job: String,
    pr: u64,
    head: String,
    via: &'static str,
    basis: Basis,
    /// auto-merge was on in the ledger when the step began: when it is off later, somebody turned it off
    was_on: bool,
    lock: File,
    name: String,
    path: PathBuf,
    /// the last intent of this step, and those of dead steps before it
    open: Vec<i64>,
}

impl Step {
    pub fn new(
        l: &Ledger,
        job: &str,
        pr: u64,
        head: &str,
        via: &'static str,
        basis: Basis,
        was_on: bool,
    ) -> Res<Step> {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "enabling-{}-{}-{}",
            std::process::id(),
            timefmt::now_ms(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let path = l.root.join(names::LOCKS_DIR).join(&name);
        let lock = sys::open_lock(&path)?;
        if !sys::try_lock(&lock)? {
            return Err(Fail::internal(format!("the new lock {name} is taken")));
        }
        Ok(Step {
            job: job.to_string(),
            pr,
            head: head.to_string(),
            via,
            basis,
            was_on,
            lock,
            name,
            path,
            open: Vec::new(),
        })
    }

    pub fn head(&self) -> &str {
        &self.head
    }

    pub fn pr(&self) -> u64 {
        self.pr
    }

    /// Right before a gh call that turns auto-merge on: reads the ground again and writes the intent in one transaction.
    /// Without a ground nothing is written, and the call must not come.
    pub fn begin(&mut self, l: &mut Ledger) -> Res<Option<Lost>> {
        let root = l.root.clone();
        l.write(|tx| {
            if let Some(why) = lost(tx, &self.job, self.basis)? {
                return Ok(Some(why));
            }
            if self.was_on && flow::pr_head(tx, &self.job)?.is_none() {
                return Ok(Some(Lost::TurnedOff));
            }
            // this step's own earlier intent turned nothing on; the intents of dead steps end with this step's record
            let others: Vec<i64> = dead(&open_intents(tx, &root, &self.job)?);
            let mut intent = json!({"op": OP_ENABLING, "pr": self.pr, "head": self.head, "via": self.via,
                "approve": self.basis.needs, "lock": self.name, ENDS: self.open});
            intent[GO_BY_USER] = json!(self.basis.by_user);
            let seq = message::event(tx, Some(&self.job), "lead", EV_AUTOMERGE, &intent)?;
            self.open = others;
            self.open.push(seq);
            Ok(None)
        })
    }

    /// Runs the gh call of the intent. The children it starts hold the lock too, so that a gh that outlives this process
    /// keeps the intent alive.
    pub fn call<T>(&self, f: impl FnOnce() -> Res<T>) -> Res<T> {
        let _passed = sys::pass_to_children(&self.lock)?;
        f()
    }

    /// Ends the intents after GitHub showed that auto-merge is off.
    pub fn give_up(&mut self, l: &mut Ledger) -> Res<()> {
        if self.open.is_empty() {
            return Ok(());
        }
        let data = json!({"op": OP_NOT_ENABLED, "pr": self.pr, "head": self.head, "via": self.via, ENDS: self.open});
        l.write(|tx| message::event(tx, Some(&self.job), "lead", EV_AUTOMERGE, &data).map(|_| ()))?;
        self.open.clear();
        Ok(())
    }

    /// The record after GitHub turned auto-merge on: the go row, pr_head and the event `data`, which ends the intents.
    /// When the ground is gone by now, auto-merge goes off again and the failure of the step is returned: exit 5, or
    /// exit 13 when it may still be on.
    pub fn record(
        self,
        l: &mut Ledger,
        env: &Env,
        r: &JobFull,
        ask: &MergeAsk,
        data: &mut Value,
    ) -> Res<Option<Fail>> {
        data[ENDS] = json!(self.open);
        let gone = l.write(|tx| {
            let gone = mergeask::note_go(
                tx,
                &self.job,
                ask,
                &self.head,
                Some(self.pr),
                self.basis,
                data,
            )?;
            // also when it must go off again: it is on on GitHub now
            flow::put_pr_head(tx, &self.job, Some(&self.head), data)?;
            Ok(gone)
        })?;
        Ok(gone.map(|why| undo(l, env, r, self.pr, self.via, &why)))
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Turns auto-merge off again after a step turned it on without a ground, and returns the failure of the step.
fn undo(l: &mut Ledger, env: &Env, r: &JobFull, n: u64, via: &str, why: &Lost) -> Fail {
    let line = why.line();
    match turn_off(l, env, r, n, via, &off_event(n, via, why)) {
        Ok(off) => match off.or_closed(n) {
            Ok(()) => why.fail(
                &format!("Auto-merge of PR {n} was turned off again"),
                &format!("{BIN} automerge enable"),
            ),
            Err(f) => Fail::new(f.code, format!("{line}, but {}", f.msg), f.fix),
        },
        Err(f) => Fail::new(
            Code::External,
            format!(
                "{line}, but auto-merge of PR {n} could not be turned off again and is still on: {}",
                f.msg
            ),
            format!(
                "{BIN} automerge disable now (GitHub may merge it until then; {BIN} also tries again by itself)"
            ),
        ),
    }
}

// ---------------------------------------------------------------- what may be on

/// The head at which auto-merge (or the serial wait) of the job may be on; None when it is off for sure.
pub fn may_be_on(conn: &Connection, job: &str) -> Res<Option<String>> {
    if let Some(head) = flow::pr_head(conn, job)? {
        return Ok(Some(head));
    }
    Ok(conn
        .query_row(
            &format!(
                "SELECT json_extract(e.data, '$.head') FROM events e WHERE e.job=?1 AND {OPEN_INTENT}
                 ORDER BY e.seq DESC LIMIT 1"
            ),
            params![job],
            |r| r.get(0),
        )
        .optional()?)
}

/// The jobs (`job`, or every one) with a PR whose auto-merge may be on, closed ones too.
pub fn candidates(conn: &Connection, job: Option<&str>) -> Res<Vec<JobFull>> {
    let names = conn
        .prepare(&format!(
            "SELECT name FROM jobs j WHERE pr_url IS NOT NULL AND (?1 IS NULL OR name=?1)
               AND (pr_head IS NOT NULL OR EXISTS(SELECT 1 FROM events e WHERE e.job=j.name AND {OPEN_INTENT}))
             ORDER BY name"
        ))?
        .query_map(params![job], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    names
        .iter()
        .map(|n| records::must_job_full(conn, n))
        .collect()
}

/// A PR that GitHub may merge though the merge has no ground.
#[derive(Debug, Clone)]
pub struct LeftOn {
    pub pr: u64,
    pub why: Lost,
    /// only a merge step that still runs can turn it on; that step sees it at its record and turns it off itself
    pub live: bool,
}

impl LeftOn {
    /// "PR #7 may still merge: <why>, …"
    pub fn line(&self) -> String {
        format!(
            "PR #{} may still merge: {}, and auto-merge is not turned off yet ({BIN} tries again by itself)",
            self.pr,
            self.why.line()
        )
    }
}

/// What the ledger alone says about [`left_on`], with the heads that a carried approval of the user may still cover.
struct Suspect {
    left: LeftOn,
    heads: Vec<String>,
}

fn suspect(conn: &Connection, root: &Path, r: &JobFull) -> Res<Option<Suspect>> {
    let Some(pr) = r.pr_url.as_deref().and_then(flow::pr_number) else {
        return Ok(None);
    };
    let job = r.name.as_str();
    let mut on: Vec<(String, Basis, bool)> = open_intents(conn, root, job)?
        .into_iter()
        .map(|i| (i.head, i.basis, i.live))
        .collect();
    on.extend(recorded(conn, job)?.map(|(head, basis)| (head, basis, false)));
    if on.is_empty() || approval::known_merged(conn, job, pr)? {
        return Ok(None);
    }
    let newest = match approval::approval(conn, job, "merge")? {
        Some(a) => Some(a.head(conn, job)?),
        None => None,
    };
    let mut out: Option<Suspect> = None;
    for (head, basis, live) in on {
        let Some(why) = lost(conn, job, basis)? else {
            continue;
        };
        // a newer approval can cover the head as well
        let counts = match &why {
            Lost::Ended(_) | Lost::TurnedOff => None,
            Lost::AskAll(_) => newest.as_ref().filter(|h| !h.delegated()),
            Lost::Approval { .. } => newest.as_ref(),
        };
        if counts
            .and_then(approval::Head::sha)
            .is_some_and(|h| same_sha(h, &head))
        {
            continue;
        }
        let s = out.get_or_insert(Suspect {
            left: LeftOn { pr, why, live },
            heads: Vec::new(),
        });
        s.left.live &= live;
        s.heads.push(head);
    }
    Ok(out)
}

/// The head at which the ledger has auto-merge, or the serial wait, as on, and what the step that recorded it rested on.
fn recorded(conn: &Connection, job: &str) -> Res<Option<(String, Basis)>> {
    let Some(head) = flow::pr_head(conn, job)? else {
        return Ok(None);
    };
    let data: Option<String> = conn
        .query_row(
            "SELECT data FROM events WHERE job=?1 AND ev=?2 AND json_extract(data, '$.op') IN ('enable', 'carry')
             ORDER BY seq DESC LIMIT 1",
            params![job, EV_AUTOMERGE],
            |r| r.get(0),
        )
        .optional()?;
    let basis = match data {
        Some(d) => Basis::of(conn, job, &serde_json::from_str(&d)?)?,
        None => Basis::default(),
    };
    Ok(Some((head, basis)))
}

/// The PR of job `r` that may still merge without a ground. None when the ledger knows the merge. git may run here (an
/// approval that carries), so the caller holds no ledger transaction.
pub fn left_on(l: &mut Ledger, r: &JobFull) -> Res<Option<LeftOn>> {
    let root = l.root.clone();
    let Some(s) = l.read(|tx| suspect(tx, &root, r))? else {
        return Ok(None);
    };
    if !matches!(s.left.why, Lost::Ended(_)) {
        let mut covered = true;
        for head in &s.heads {
            covered = covered && flow::user_covers(l, r, head)?.is_some();
        }
        if covered {
            return Ok(None);
        }
    }
    Ok(Some(s.left))
}

/// Every job with a PR that is left on, those out that a running merge step turns off itself.
pub fn all_left_on(l: &mut Ledger) -> Res<Vec<(JobFull, LeftOn)>> {
    let mut out = Vec::new();
    for r in l.read(|tx| candidates(tx, None))? {
        if let Some(left) = left_on(l, &r)?.filter(|x| !x.live) {
            out.push((r, left));
        }
    }
    Ok(out)
}

/// The jobs in which the background reader may have something to turn off. It reads only the ledger and the locks, so that
/// the watcher can ask at every tick.
pub fn may_be_left_on(conn: &Connection, root: &Path) -> Res<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for r in candidates(conn, None)? {
        if suspect(conn, root, &r)?.is_some_and(|s| !s.left.live) {
            out.insert(r.name);
        }
    }
    Ok(out)
}

/// The merge that GitHub may make while the job is held though it has no ground ([`left_on`]). A question for it that is
/// already posted changes nothing: GitHub can merge before the answer.
pub fn hold_left_on(l: &mut Ledger, r: &JobFull) -> Res<Option<Unfinished>> {
    Ok(left_on(l, r)?.map(|left| Unfinished {
        msg: format!("{}. The job does not go on hold", left.line()),
        fix: format!(
            "{BIN} automerge disable (GitHub may merge it until then), then {BIN} next. When it keeps failing, tell the banto"
        ),
    }))
}

// ---------------------------------------------------------------- the turn-off

/// The merge step that ran beside a turn-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Running {
    No,
    /// it lost its ground: if it turns auto-merge on, it turns it off again at its record
    GoesOff,
    /// its ground stands (the merge needs no approval, or a newer one allows it): it may leave auto-merge on
    GoesOn,
}

/// How [`turn_off`] ended.
#[must_use = "a PR that was merged before must not be reported as turned off"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Off {
    /// auto-merge is off; `running`: what a merge step that still runs does next
    Done { running: Running },
    /// the PR was merged or closed before: nothing was turned off
    Closed(PrState),
}

impl Off {
    /// For a step that goes on only when auto-merge was turned off: a PR that was merged or closed before is its failure.
    pub fn or_closed(self, n: u64) -> Res<()> {
        match self {
            Off::Done { .. } => Ok(()),
            Off::Closed(state) => Err(Fail::new(
                Code::Guard,
                format!("PR {n} is already {state}"),
                format!("check the next step with {BIN} next, and tell the banto"),
            )),
        }
    }
}

/// The data of the disable event of a turn-off because of `why`.
pub fn off_event(n: u64, via: &str, why: &Lost) -> Value {
    json!({"op": "disable", "pr": n, "via": via, "why": why.word()})
}

/// Turns off the auto-merge of PR `n` of job `r` and writes the automerge event `data`, which clears the record and ends
/// the intents of dead steps. It needs no integration worktree. A serial wait put nothing on GitHub, so only the record
/// goes. On a PR that was merged or closed nothing is turned off: the record of a merged one stays, so that `bnt next`
/// goes on from the merge. When gh fails, the ledger still says that auto-merge may be on ([`left_on`]).
///
/// It may run beside a merge step: which steps are dead is read before the gh call, and a step that wrote an intent or a
/// record after that keeps it.
pub fn turn_off(
    l: &mut Ledger,
    env: &Env,
    r: &JobFull,
    n: u64,
    via: &str,
    data: &Value,
) -> Res<Off> {
    let job = r.name.as_str();
    let ask_all = left_on(l, r)?.is_some_and(|x| matches!(x.why, Lost::AskAll(_)));
    let root = l.root.clone();
    let (intents, serial, newest) = l.read(|tx| {
        Ok((
            open_intents(tx, &root, job)?,
            flow::watch_of(tx, job)? == Watch::Serial,
            newest_step(tx, job)?,
        ))
    })?;
    let live = intents.iter().any(|i| i.live);
    let ends = dead(&intents);
    let gh = gh_bin(env)?;
    let cwd = flow::pr_cwd(r, &l.root);
    let mut view = pr_view(&gh, &cwd, n)?;
    if !view.state.is_closed()
        && !(serial && intents.is_empty())
        && let Err(f) = flow::disable_auto(&gh, &cwd, n)
    {
        // it can be off already (bnt sync turns it off before a push), or the PR was merged just now
        view = pr_view(&gh, &cwd, n)?;
        if !view.state.is_closed() && view.auto_merge != Some(false) {
            return Err(f);
        }
    }
    let clear = |l: &mut Ledger, mut data: Value| {
        data[ENDS] = json!(ends);
        l.write(|tx| {
            if newest_step(tx, job)? != newest {
                return Ok(false);
            }
            flow::put_pr_head(tx, job, None, &data)?;
            if ask_all
                && data["op"] != "stale"
                && !(data["op"] == "disable" && data["why"] == askall::WHY)
            {
                // a hold looks for this event ([`flow::merge_unasked`])
                let data = json!({"op": "disable", "pr": n, "via": via, "why": askall::WHY});
                message::event(tx, Some(job), "lead", EV_AUTOMERGE, &data)?;
            }
            Ok(true)
        })
    };
    match view.state {
        PrState::Merged => {
            if let Some(merge) = &view.merge_commit {
                l.write(|tx| approval::note_merged(tx, job, n, merge, view.head.as_deref()))?;
            }
            Ok(Off::Closed(PrState::Merged))
        }
        PrState::Closed => {
            let was = l.read(|tx| flow::pr_head(tx, job))?;
            clear(l, flow::stale(n, &PrState::Closed, was.as_deref(), via))?;
            Ok(Off::Closed(PrState::Closed))
        }
        PrState::Open | PrState::Other(_) => {
            let cleared = clear(l, data.clone())?;
            let running = if live || !cleared {
                l.read(|tx| running(tx, &root, job))?
            } else {
                Running::No
            };
            Ok(Off::Done { running })
        }
    }
}

/// What the merge steps that still run, or that wrote a record beside a turn-off, do with auto-merge.
fn running(conn: &Connection, root: &Path, job: &str) -> Res<Running> {
    let mut steps: Vec<Basis> = open_intents(conn, root, job)?
        .into_iter()
        .filter(|i| i.live)
        .map(|i| i.basis)
        .collect();
    steps.extend(recorded(conn, job)?.map(|(_, basis)| basis));
    let mut out = Running::No;
    for basis in steps {
        if lost(conn, job, basis)?.is_none() {
            return Ok(Running::GoesOn);
        }
        out = Running::GoesOff;
    }
    Ok(out)
}

/// The newest automerge event in which a merge step turned, or was about to turn, auto-merge on.
fn newest_step(conn: &Connection, job: &str) -> Res<Option<i64>> {
    Ok(conn.query_row(
        "SELECT max(seq) FROM events WHERE job=?1 AND ev=?2
           AND json_extract(data, '$.op') IN ('enable', 'carry', ?3)",
        params![job, EV_AUTOMERGE, OP_ENABLING],
        |r| r.get(0),
    )?)
}

/// The intents that a record of a closed PR ends: every one of a dead step.
pub fn end_dead(conn: &Connection, root: &Path, job: &str, data: &mut Value) -> Res<()> {
    data[ENDS] = json!(dead(&open_intents(conn, root, job)?));
    Ok(())
}

/// [`turn_off`] of what job `name` left on when it ended. The line to print, or None when nothing was left on.
pub fn end_of_job(l: &mut Ledger, env: &Env, name: &str, via: &str) -> Res<Option<String>> {
    let r = l.read(|tx| records::must_job_full(tx, name))?;
    let Some(left) = left_on(l, &r)? else {
        return Ok(None);
    };
    let n = left.pr;
    match turn_off(l, env, &r, n, via, &off_event(n, via, &left.why)) {
        Ok(off) => Ok(Some(off_line(n, &off, &left.why.line()))),
        Err(f) => Err(Fail::new(
            Code::External,
            format!(
                "auto-merge of PR #{n} could NOT be turned off ({}): {}",
                left.why.line(),
                f.msg
            ),
            format!(
                "check gh auth status and the network. {BIN} tries again by itself, and {BIN} next names the PR until then (GitHub may merge it)"
            ),
        )),
    }
}

/// What a turn-off of PR `n` did, for the screen.
pub fn off_line(n: u64, off: &Off, why: &str) -> String {
    match off {
        Off::Done {
            running: Running::No,
        } => format!("PR #{n}: auto-merge turned off ({why})"),
        Off::Done {
            running: Running::GoesOff,
        } => format!(
            "PR #{n}: auto-merge turned off ({why}). A merge step still runs; if it turns auto-merge on, it turns it off again"
        ),
        Off::Done {
            running: Running::GoesOn,
        } => format!(
            "PR #{n}: auto-merge turned off ({why}). A merge step that does not need that approval still runs and may turn it on again"
        ),
        Off::Closed(state) => format!("PR #{n}: already {state}, nothing to turn off ({why})"),
    }
}
