//! `bnt sync` (lead), the check before auto-merge, and carrying approvals.
//!
//! - sync: takes `origin/<base>` into the integration branch with a **merge** (no rebase, no force push), runs the job's
//!   VERIFY again in the integration worktree, and when there is a PR, pushes normally and writes the head in the same
//!   form as `bnt pr create` (`ev=pr`)
//! - sync during auto-merge (jobs.pr_head is set): nothing when not behind. When behind: take in → VERIFY →
//!   `gh pr merge --disable-auto` → push → check that the approval carries ([`carry`]) → when it does, turn auto-merge on
//!   again with the new head (events automerge op=carry). When it does not carry, auto-merge stays off, pr_head is
//!   cleared (op=refuse) and final is asked again. Auto-merge is turned off before the push, so an unapproved head is
//!   never on auto-merge, not even for a moment. When GitHub has not caught up with the push, the turning on is tried
//!   again a few times ([`flow::enable_auto_retrying`]), each time after a new look at the delegation of a
//!   carried delegated approval, and at the approval and pr_head in the ledger. The checks right before a merge
//!   ([`flow::merge_checks`]) run before it is turned on; when they refuse, it stays off (op=disable) and the approval
//!   stays valid for `bnt automerge enable`
//! - On a conflict the merge is aborted, the integration worktree is put back, and the guidance says to resolve it in a
//!   worker's task worktree (exit 13; during auto-merge it is not turned off and nothing is pushed)
//! - Carrying approvals ([`carry`]): when the way from the approved head to the current head is a chain of merges made
//!   only by sync's take-in (no conflict; VERIFY passed at the current head; pushed by sync), the earlier
//!   `--approve merge` approval stands. The chain is checked with git, not the ledger. When the chain does not reach (a
//!   take-in with a resolved conflict, for example), it still carries if the approved head is an ancestor, the current
//!   head was pushed by sync and passed VERIFY, and the changed lines of the PR (+/- lines from the merge-base) are the
//!   same as at approval
//! - `bnt automerge enable` turns it on even when the head is behind the base or another job in the same repo is on
//!   auto-merge (GitHub's branch rules decide and keep the merge order; a wait returns BEHIND when GitHub shows it)

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::askall::Asks;
use crate::config::Config;
use crate::context::Ctx;
use crate::env::Env;
use crate::error::{Code, Fail, Reason, Res};
use crate::ext::gh::PrState;
use crate::ext::git::{git, git_ok, is_ancestor, rev, same_sha};
use crate::flow::{self, Enabled, short};
use crate::ground::{self, Basis, Lost, Off, Running, Step, left_on, may_be_on, turn_off};
use crate::ledger::Ledger;
use crate::mergeask;
use crate::names::{self, BIN};
use crate::records::{self, JobFull};
use crate::verify;
use crate::workers::{self, INTEGRATION};

/// The remote it takes in from (the same as the push target of `bnt pr create`).
pub const REMOTE: &str = "origin";

#[derive(Debug, Clone, Default)]
pub struct SyncOut {
    /// the `origin/<base>` taken in
    pub upstream: String,
    /// caught up with the base and nothing to push (nothing was done)
    pub up_to_date: bool,
    /// the merge commit of the take-in (when this run made one)
    pub merged: Option<String>,
    /// the integration head (when it ended)
    pub head: String,
    /// the line about preparing the integration worktree
    pub prepared: Option<String>,
    /// the line of the VERIFY result
    pub verify: Option<String>,
    /// the URL of the PR pushed to (None without a PR)
    pub pushed: Option<String>,
    /// a merge approval (an answer with `--approve merge`) exists (the guidance after the push then says automerge enable)
    pub approved: bool,
    /// what happened after a sync during auto-merge turned it off and pushed (None when not on auto-merge)
    pub automerge: Option<AutoSync>,
}

/// After the push of a sync during auto-merge.
#[derive(Debug, Clone)]
pub enum AutoSync {
    /// the approval carried and auto-merge is on again (at the current head when the config needs no approval)
    Reenabled {
        pr: u64,
        method: String,
        /// the output lines of what carried (empty when the config needs no approval)
        lines: Vec<String>,
    },
    /// the approval does not carry, so auto-merge stays off (pr_head cleared too); final is asked again
    Refused { why: String },
}

/// `bnt sync` (lead): waits for its VERIFY up to `BANTO_VERIFY_RETURN_MS` ([`verify::RETURN_MS`] by default).
pub fn sync(l: &mut Ledger, env: &Env, ctx: &Ctx) -> Res<SyncOut> {
    let max = Duration::from_millis(
        env.banto("VERIFY_RETURN_MS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(verify::RETURN_MS),
    );
    sync_in(l, env, ctx, max)
}

/// [`sync`] that waits for its VERIFY up to `verify_max` (`bnt land` gives zero: it returns with exit 16 while the
/// VERIFY child runs, and land watches the child and the messages itself).
pub fn sync_in(l: &mut Ledger, env: &Env, ctx: &Ctx, verify_max: Duration) -> Res<SyncOut> {
    ctx.require_role(&[crate::context::RoleKind::Lead], &format!("{BIN} sync"))?;
    let job = ctx.job_name()?.to_string();
    let r = l.read(|tx| records::must_job_full(tx, &job))?;
    sync_job(l, env, &r, verify_max)
}

fn sync_job(l: &mut Ledger, env: &Env, r: &JobFull, verify_max: Duration) -> Res<SyncOut> {
    let job = r.name.clone();
    let (repo, int) = flow::git_target(r)?;
    // a serial merge wait has no auto-merge on GitHub, so nothing is turned off and on; after the push the wait is cleared
    // (bnt automerge enable carries the approval and waits again)
    let (mut watch, maybe_on) =
        l.read(|tx| Ok((flow::watch_of(tx, &job)?, may_be_on(tx, &job)?.is_some())))?;
    let iwt = flow::integration_wt(&l.root, r, false)?;
    flow::enable_rerere(&repo)?;
    let base = r
        .base
        .clone()
        .unwrap_or_else(|| crate::limits::BASE_DEFAULT.to_string());
    let upstream = format!("{REMOTE}/{base}");
    let mut out = SyncOut {
        upstream: upstream.clone(),
        ..SyncOut::default()
    };
    let dirty = git_ok(
        &iwt,
        &["status", "--porcelain", "--untracked-files=no"],
        "status (integration)",
    )?;
    if !dirty.stdout.trim().is_empty() {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "the integration worktree {} has uncommitted changes",
                iwt.display()
            ),
            "do not work in the integration worktree. Check the changes, clean them up, then run the same command again",
        ));
    }
    // while the VERIFY of the previous sync (or verify --integration) runs, nothing is taken into that worktree
    if verify::is_running(&l.root, &r.name, INTEGRATION)? {
        return Err(Fail::new(
            Code::Later,
            format!(
                "the integration verify is running (log {}). Nothing was merged in or pushed",
                verify::log_path(&l.root, &r.name, INTEGRATION).display()
            ),
            format!(
                "wait for it to end ({}), then {BIN} sync again (if an earlier merge-in is still in the integration branch, it merges in again on top or pushes)",
                crate::wait::bg_step("--integration")
            ),
        ));
    }
    let f = git(&iwt, &["fetch", REMOTE])?;
    if !f.ok() {
        return Err(Fail::new(
            Code::External,
            format!("git fetch {REMOTE} failed: {}", f.why()),
            "check the network and credentials, then run the same command again",
        ));
    }
    let up = rev(&iwt, &format!("refs/remotes/{upstream}"))?.ok_or_else(|| {
        Fail::new(
            Code::External,
            format!("no {upstream} (cannot read it after the fetch)"),
            format!("check the job's base ({base}) and the remote {REMOTE} ({BIN} show)"),
        )
    })?;
    let before = head_of(&iwt)?;
    let behind = !is_ancestor(&iwt, &up, "HEAD")?;
    let remote = rev(&iwt, &format!("refs/remotes/{REMOTE}/{int}"))?;
    // when taking in or pushing during auto-merge, check first that the PR is open (before anything changes)
    let moves = behind || !remote.as_deref().is_some_and(|x| same_sha(x, &before));
    if moves
        && maybe_on
        && let Some(n) = not_to_keep(l, r, &watch)?
    {
        // the push must not meet an auto-merge that nothing allows, or that a dead step left without a record
        let data = json!({"op": "disable", "via": "sync", "why": "no-record", "pr": n});
        match turn_off(l, env, r, n, "sync", &data)? {
            Off::Done {
                running: Running::GoesOff | Running::GoesOn,
            } => {
                return Err(Fail::new(
                    Code::Later,
                    format!(
                        "a step that turns auto-merge of PR {n} on still runs. Nothing was merged in or pushed"
                    ),
                    format!("wait for it to end, then {BIN} sync again"),
                ));
            }
            Off::Done {
                running: Running::No,
            }
            | Off::Closed(PrState::Closed | PrState::Open | PrState::Other(_)) => {
                watch = flow::Watch::Off;
            }
            Off::Closed(PrState::Merged) => {
                return Err(closed_under_auto(n, &PrState::Merged));
            }
        }
    }
    let serial_on = watch == flow::Watch::Serial;
    let auto = if watch == flow::Watch::Auto && moves {
        let n = flow::pr_number_of(r)?;
        let gh = crate::ext::gh::gh_bin(env)?;
        let (st, _) = flow::pr_state(&gh, &iwt, n)?;
        if st != PrState::Open {
            // the record of the closed PR (pr_head) is kept: next reads the merged phase from pr_head
            return Err(closed_under_auto(n, &st));
        }
        Some((gh, n))
    } else {
        None
    };
    if behind {
        let msg = format!("Merge {upstream} into {int}");
        let m = git(&iwt, &["merge", "--no-ff", "--no-edit", "-m", &msg, &up])?;
        if !m.ok() {
            return Err(conflict_fail(&iwt, &m, &before, &base, &int));
        }
        let h = head_of(&iwt)?;
        if !is_ancestor(&iwt, &up, &h)? {
            return Err(Fail::internal(format!(
                "merged in, but {upstream} ({}) is not in the integration branch",
                short(&up)
            )));
        }
        out.merged = Some(h);
    }
    let head = head_of(&iwt)?;
    out.head = head.clone();
    let pr_url = r.pr_url.clone();
    let pushed_already = remote.as_deref().is_some_and(|x| same_sha(x, &head));
    // without a PR nothing is pushed, so it is "caught up" only when the integration VERIFY passed at the current HEAD
    let verified_now = pr_url.is_none() && passed_at(l, &r.name, &head)?;
    if !behind && (pushed_already || verified_now) {
        out.up_to_date = true;
        return Ok(out);
    }
    // run VERIFY again in the integration worktree (no push until it passes)
    let (prepared, line) = run_verify(
        l,
        env,
        r,
        &iwt,
        &before,
        behind,
        pr_url.is_some(),
        verify_max,
    )?;
    out.prepared = prepared;
    out.verify = Some(line);
    let Some(url) = pr_url else {
        return Ok(out);
    };
    // during auto-merge, turn it off before the push (an unapproved head is never on auto-merge)
    if let Some((gh, n)) = &auto {
        flow::disable_auto(gh, &iwt, *n)?;
    }
    // no force: when the remote moved ahead, this fails
    let push = git(&iwt, &["push", "-u", REMOTE, &int])?;
    if !push.ok() {
        let mut msg = format!("git push failed: {}", push.why());
        if let Some((_, n)) = &auto {
            auto_off(l, &job, *n, "push-failed")?;
            msg.push_str(&format!(". Auto-merge was disabled (PR {n})"));
        }
        return Err(Fail::new(
            Code::External,
            msg,
            format!(
                "if the remote {int} has moved ahead, {BIN} sync again (no force push; the merge-in stays in the integration branch){}",
                if auto.is_some() {
                    format!(
                        ". Once pushed, {BIN} automerge enable (if only merged in, the approval carries over)"
                    )
                } else {
                    String::new()
                }
            ),
        ));
    }
    // the hints for carrying the approval (`carry`): the remote head before the push, the base taken in, VERIFY passed.
    // enable does not trust them; it checks with git
    let extra = json!({"from": remote, "base": up, "verified": true});
    l.write(|tx| {
        flow::pr_event(tx, &job, &url, &head, false, Some("sync"), Some(extra)).map(|_| ())
    })?;
    out.pushed = Some(url);
    if serial_on {
        auto_off(l, &job, flow::pr_number_of(r)?, "serial-sync")?;
    }
    out.approved = l
        .read(|tx| crate::approval::approval(tx, &job, "merge"))?
        .is_some();
    if let Some((gh, n)) = &auto {
        out.automerge = Some(reenable(l, env, r, &iwt, gh, *n, &base, &head)?);
    }
    Ok(out)
}

fn closed_under_auto(n: u64, st: &PrState) -> Fail {
    Fail::new(
        Code::Guard,
        format!("PR {n} under auto-merge is not open ({st}). Nothing was merged in or pushed"),
        format!("check the next step with {BIN} next (if merged: install and cleanup)"),
    )
}

/// The PR whose auto-merge goes off for good before sync pushes: it is left on ([`ground::left_on`]), or only the
/// intent of a step without a record says that it may be on.
fn not_to_keep(l: &mut Ledger, r: &JobFull, watch: &flow::Watch) -> Res<Option<u64>> {
    if *watch == flow::Watch::Off {
        return flow::pr_number_of(r).map(Some);
    }
    Ok(left_on(l, r)?.map(|x| x.pr))
}

/// Writes in the ledger that auto-merge was turned off (clears pr_head; for a stop before turning it on again).
fn auto_off(l: &mut Ledger, job: &str, n: u64, why: &str) -> Res<()> {
    l.write(|tx| {
        flow::put_pr_head(
            tx,
            job,
            None,
            &json!({"op": "disable", "via": "sync", "why": why, "pr": n}),
        )?;
        Ok(())
    })
}

/// After a sync during auto-merge turned it off and pushed: when the approval carries, turns it on again with the new
/// head; otherwise it stays off and pr_head is cleared. The carry rule is the same as `bnt automerge enable`
/// ([`carry`]).
#[allow(clippy::too_many_arguments)]
fn reenable(
    l: &mut Ledger,
    env: &Env,
    r: &JobFull,
    iwt: &Path,
    gh: &Path,
    n: u64,
    base: &str,
    head: &str,
) -> Res<AutoSync> {
    let job = r.name.as_str();
    let was = l.read(|tx| flow::pr_head(tx, job))?;
    let cfg = Config::load(env);
    let (merge, head_of_approval, known, asks) = l.read(|tx| {
        let m = crate::approval::approval(tx, job, "merge")?;
        let h = m.as_ref().map(|a| a.head(tx, job)).transpose()?;
        let known = flow::known_visibility(tx, job)?;
        Ok((m, h, known, Asks::read(tx, &cfg, Some(job))?))
    })?;
    let at = mergeask::At::Merge {
        delegated: head_of_approval
            .as_ref()
            .is_some_and(crate::approval::Head::delegated),
    };
    let ask = mergeask::judge(env, &asks, r, iwt, head, at, || known);
    let needs = ask.needed();
    let again = format!("{BIN} automerge enable");
    let pushed_off = format!(
        "\nPushed head {}; auto-merge was disabled before the push and stays off",
        short(head)
    );
    if merge.is_none()
        && let Some(mut f) = ask.refusal("enabling auto-merge", &again)
    {
        auto_off(l, job, n, mergeask::WHY)?;
        f.msg.push_str(&pushed_off);
        return Err(f);
    }
    // the head the approval is bound to (for a delegated approval, the head kept in the approval's events; the same
    // carry as for buttons). Read as bound only when the merge needs the approval; otherwise the pushed head, which
    // the carry events keep as `from`
    let bound = head_of_approval.filter(|_| needs);
    let approved = match (&merge, &bound) {
        (_, Some(b)) => b.sha().map(str::to_string),
        (Some(a), None) => l.read(|tx| a.pushed(tx, job))?,
        (None, None) => None,
    };
    let approval = merge.map(|a| a.id);
    let delegated = bound.as_ref().is_some_and(crate::approval::Head::delegated);
    let carried: std::result::Result<Option<Carry>, String> = if !needs {
        Ok(None)
    } else {
        match (approval, approved.as_deref()) {
            (None, _) => Err("no merge approval (--approve merge answer) in the ledger".into()),
            (Some(ap), None) if delegated => {
                Err(format!("the delegated approval (message {ap}) has no head"))
            }
            (Some(ap), None) => Err(format!(
                "no PR head pushed before the approval (message {ap}) in the ledger"
            )),
            (Some(ap), Some(_)) if delegated && ask.user_only() => {
                Err(ask.delegated_why(ap).unwrap_or_default())
            }
            (Some(_), Some(a)) if same_sha(a, head) => Ok(None),
            (Some(_), Some(a)) => {
                carry_approval(l, env, r, iwt, base, a, head, delegated).map(Some)
            }
        }
    };
    // the approval does not count at the pushed head: clears pr_head, and final is asked again
    let refuse = |l: &mut Ledger, why: String| -> Res<AutoSync> {
        l.write(|tx| {
            flow::put_pr_head(
                tx,
                job,
                None,
                &json!({"op": "refuse", "why": "head-changed", "via": "sync", "approve": approval,
                       "approved": approved, "head": head, "disabled": true, "carry": why, "pr": n}),
            )?;
            Ok(())
        })?;
        Ok(AutoSync::Refused { why })
    };
    let c = match carried {
        Ok(c) => c,
        Err(why) => return refuse(l, why),
    };
    // the approval stands: bnt automerge enable carries it once the checks pass
    if let Err(mut f) = flow::merge_checks(l, env, r, iwt, head, &ask, &again) {
        auto_off(l, job, n, flow::checks_why(&f))?;
        f.msg.push_str(&pushed_off);
        return Err(f);
    }
    let method = match l.read(|tx| flow::automerge_method(tx, job))? {
        Some(m) => m,
        None => flow::precheck(gh, iwt, base, None)?.method,
    };
    let basis = Basis {
        needs: approval.filter(|_| needs),
        by_user: if needs {
            approval.filter(|_| !delegated)
        } else {
            flow::user_covers(l, r, head)?
        },
    };
    let carried_delegated = delegated && c.is_some();
    let look = |l: &mut Ledger| {
        // a change in the ledger wins over the end of the delegation
        if l.read(|tx| ground::lost(tx, job, basis))?.is_some() {
            return Ok(None);
        }
        // the delegation can end in the wait
        let covered = if carried_delegated {
            still_delegated(env, r)
        } else {
            Ok(())
        };
        if let Err(mut f) = mergeask::question_gate(l, r, &ask, head, &again) {
            auto_off(l, job, n, flow::checks_why(&f))?;
            f.msg.push_str(&pushed_off);
            return Err(f);
        }
        covered.err().map(|why| refuse(l, why)).transpose()
    };
    let mut step = Step::new(l, job, n, head, "sync", basis, true)?;
    let (retries, despite) = match flow::enable_auto_retrying(
        l, env, &mut step, gh, iwt, &method, look,
    )? {
        Enabled::On { retries, despite } => (retries, despite),
        Enabled::Off { last, tries } => {
            auto_off(l, job, n, "enable-failed")?;
            let left = if l.read(|tx| may_be_on(tx, job))?.is_some() {
                "it may still be on"
            } else {
                "left disabled"
            };
            let tries = match tries {
                1 => String::new(),
                t => format!(" after {t} tries"),
            };
            return Err(Fail::new(
                Code::External,
                format!(
                    "could not enable auto-merge again at the pushed head {} ({left}){tries}: {}",
                    short(head),
                    last.msg
                ),
                format!(
                    "check gh auth status and the network, then {BIN} automerge enable (if only merged in, the approval carries over)"
                ),
            ));
        }
        Enabled::Stopped(refused) => return Ok(refused),
        // the approval still stands, so final is not asked again
        Enabled::Lost(Lost::TurnedOff) => {
            return Err(Fail::new(
                Code::Guard,
                format!(
                    "pushed, but auto-merge of PR {n} was turned off while sync ran (left disabled)"
                ),
                format!("{BIN} automerge enable when it should be on"),
            ));
        }
        Enabled::Lost(why) => {
            if l.read(|tx| flow::pr_head(tx, job))?.is_some() {
                auto_off(l, job, n, why.word())?;
            }
            return Ok(AutoSync::Refused { why: why.line() });
        }
    };
    let from = c.as_ref().map(|c| c.from.clone()).or(approved).or(was);
    let mut data = json!({"op": "carry", "via": "sync", "approve": approval, "from": from, "head": head,
                   "method": method, "pr": n, "carried": c.as_ref().map(Carry::json),
                   "retries": retries});
    if let Some(f) = step.record(l, env, r, &ask, &mut data)? {
        if f.code != Code::Guard {
            return Err(f);
        }
        return Ok(AutoSync::Refused { why: f.msg });
    }
    // GitHub turned it on though gh failed: the ledger has it as on, and the error still fails sync
    if let Some(f) = despite {
        return Err(flow::enabled_despite(&f, head));
    }
    let lines = c.map(|c| c.lines(base)).unwrap_or_default();
    // record the wraps of the subjects in the carry lines (git-commit-subject), so that lines the lead copies into post
    // info get wrapped
    crate::external::record_wraps(&l.root, job, &lines.join("\n"));
    Ok(AutoSync::Reenabled {
        pr: n,
        method,
        lines,
    })
}

fn head_of(dir: &Path) -> Res<String> {
    Ok(git_ok(dir, &["rev-parse", "HEAD"], "rev-parse")?
        .stdout
        .trim()
        .to_string())
}

/// The take-in merge failed: abort and put it back; for a conflict, the guidance to let a worker resolve it (exit 13).
fn conflict_fail(
    iwt: &Path,
    m: &crate::ext::proc::Ran,
    before: &str,
    base: &str,
    int: &str,
) -> Fail {
    let files = git(iwt, &["diff", "--name-only", "--diff-filter=U"])
        .map(|r| {
            r.stdout
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let started = git(iwt, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok_and(|r| r.ok());
    let aborted = !started || git(iwt, &["merge", "--abort"]).is_ok_and(|r| r.ok());
    let clean = git(iwt, &["status", "--porcelain", "--untracked-files=no"])
        .is_ok_and(|r| r.ok() && r.stdout.trim().is_empty());
    let same = head_of(iwt).is_ok_and(|h| h == before);
    let back = match (started, aborted && clean && same) {
        (true, true) => "aborted and restored",
        (false, true) => "the integration branch did not change",
        (_, false) => "cannot confirm it was restored (see git status)",
    };
    if files.is_empty() {
        return Fail::new(
            Code::External,
            format!(
                "git refused to merge in {REMOTE}/{base} (not a conflict: {}). {back}",
                m.why()
            ),
            format!(
                "check and fix the git config (user.name, user.email and so on) and the integration worktree (git -C {} status), then run {BIN} sync again",
                iwt.display()
            ),
        );
    }
    let list = files.join(" ");
    Fail::new(
        Code::External,
        format!("merging in {REMOTE}/{base} conflicted ({list}). {back}"),
        format!(
            "have the worker run git fetch {REMOTE} && git merge {REMOTE}/{base} in the task worktree, resolve the conflicts ({list}), pass verify and report (echo 'Merge in {REMOTE}/{base} with git merge (no rebase), resolve the conflicts ({list}), pass verify, then report' | {BIN} post rework <task>. If the task was cleaned up, start a new task with {BIN} worker). After checking, {BIN} merge <task> into the integration branch {int}, then {BIN} sync again"
        ),
    )
    .with_reason(Reason::SyncConflict)
}

/// Runs the integration VERIFY and waits. When it passes, (the prepare line, the result line). When there is a
/// command for all tests ([`crate::repofile::integration_run`]) and the integration verify passed at the integration
/// head before the take-in (`before`), only the task VERIFY runs, with phase sync and `before` as the base to compare
/// with (the PR's CI checks everything). Otherwise the same as `bnt verify --integration`.
#[allow(clippy::too_many_arguments)]
fn run_verify(
    l: &mut Ledger,
    env: &Env,
    r: &JobFull,
    iwt: &Path,
    before: &str,
    merged_now: bool,
    has_pr: bool,
    max: Duration,
) -> Res<(Option<String>, String)> {
    let left = match (merged_now, has_pr) {
        (true, true) => "the merge-in commit stays in the integration branch. Not pushed",
        (true, false) => "the merge-in commit stays in the integration branch (no PR, so no push)",
        (false, true) => "not pushed",
        (false, false) => "no PR, so no push",
    };
    let after = if has_pr {
        format!(
            "once it passes, {BIN} sync again (if base has not moved, it pushes without merging in again; if it has, it merges in again on top)"
        )
    } else {
        format!("once it passes, push and create the PR with {BIN} pr create (no new merge-in)")
    };
    let tasks = l.read(|tx| records::list_tasks(tx, &r.name))?;
    let cfg = Config::load(env);
    let full = crate::repofile::integration_run(&cfg, r).map_err(|mut f| {
        f.msg.push_str(&format!(". {left}"));
        f
    })?;
    let narrow = full.is_some() && merged_now && passed_at(l, &r.name, before)?;
    let phase = if narrow {
        verify::Phase {
            scope: names::VERIFY_SCOPE_SYNC,
            base: Some(before.to_string()),
            full: false,
        }
    } else {
        verify::Phase {
            full: full.is_some(),
            ..verify::Phase::of(INTEGRATION)
        }
    };
    let Some(cmd) = verify::integration_cmd(full.as_deref().filter(|_| !narrow), &tasks) else {
        return Err(Fail::new(
            Code::Guard,
            format!("no VERIFY to run on the integration branch (no tasks). {left}"),
            format!("first copy the brief with {BIN} worker <task>"),
        ));
    };
    let prepared = workers::prepare_integration(env, l, r, iwt)?;
    let root = l.root.clone();
    let log = verify::log_path(&root, &r.name, INTEGRATION);
    if verify::is_running(&root, &r.name, INTEGRATION)? {
        return Err(Fail::new(
            Code::Later,
            format!("the integration verify is running. {left}"),
            format!(
                "wait for it to end ({}); {after}",
                crate::wait::bg_step("--integration")
            ),
        ));
    }
    let head = workers::tree_state(iwt).map(|(h, _)| h);
    // idempotent: no run when it already passed at the same HEAD (a previous sync returned before it finished waiting)
    if let Some(h) = &head
        && passed_at(l, &r.name, h)?
    {
        return Ok((
            prepared,
            format!(
                "VERIFY passed (integration; already passed at the same HEAD {})",
                short(h)
            ),
        ));
    }
    let plan = verify::Plan {
        job: r.name.clone(),
        task: INTEGRATION.into(),
        cmd,
        cwd: iwt.to_path_buf(),
        head,
        timeout_s: cfg.verify_timeout_s(env),
        step: None,
    };
    // without a free VERIFY slot, do not run (record the run that did not happen, so that wait --integration can wait for a
    // slot)
    if let Some(line) = verify::refuse_if_busy(l, env, r.kind, "lead", &plan, &phase)? {
        return Err(Fail::new(
            Code::Later,
            format!("no free VERIFY slot ({line}; the integration VERIFY did not run). {left}"),
            format!(
                "join the slot queue ({}); once you have the slot, {BIN} sync again (no new merge-in)",
                crate::wait::bg_step("--integration")
            ),
        ));
    }
    let run = l.write(|tx| verify::start_tx_in(tx, "lead", &plan, &phase))?;
    let mut child = verify::spawn(env, run)?;
    verify::wait_spawned(l, &mut child, &r.name, INTEGRATION, run)?;
    match verify::wait_done(l, &r.name, INTEGRATION, run, max)? {
        None => Err(Fail::new(
            Code::Later,
            format!(
                "the integration verify did not end in {} s (still running; log {}). {left}",
                max.as_secs(),
                log.display()
            ),
            format!(
                "wait for it to end ({}); {after}",
                crate::wait::bg_step("--integration")
            ),
        )),
        Some(d) if d.busy => Err(Fail::new(
            Code::Later,
            format!("{}. {left}", verify::result_line(INTEGRATION, &d)),
            format!(
                "join the slot queue ({}); once you have the slot, {BIN} sync again (no new merge-in)",
                crate::wait::bg_step("--integration")
            ),
        )),
        Some(d) => match verify::result_fail(INTEGRATION, &d, &log) {
            Some(f) => Err(Fail::new(
                f.code,
                format!("{}. {left}", f.msg),
                format!(
                    "{}. To fix it, fix it in a worker task, then {BIN} merge <task> → {BIN} sync",
                    f.fix
                ),
            )),
            None => Ok((prepared, verify::result_line(INTEGRATION, &d))),
        },
    }
}

/// Whether the last integration VERIFY passed at `head` (a timeout or a run with uncommitted changes is not a pass).
fn passed_at(l: &mut Ledger, job: &str, head: &str) -> Res<bool> {
    let last = l.read(|tx| verify::last_run(tx, job, INTEGRATION))?;
    Ok(last.and_then(|x| x.done).is_some_and(|d| {
        d.rc == Some(0) && !d.timed_out && !d.dirty && d.head.as_deref() == Some(head)
    }))
}

/// The most steps a carry follows (a longer chain does not carry).
pub const CARRY_MAX_STEPS: usize = 20;
/// The most taken-in commits listed in the output (with more: the count and this many from the top).
pub const CARRY_LIST_MAX: usize = 5;

/// How a carry compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CarryHow {
    /// a chain of take-in merges without conflicts from the approved head to the current head
    Chain,
    /// the "changed lines of the PR" ([`pr_lines`]) are the same at the approved head and the current head (take-ins with
    /// resolved conflicts included)
    Diff,
}

impl CarryHow {
    pub fn as_str(self) -> &'static str {
        match self {
            CarryHow::Chain => "chain",
            CarryHow::Diff => "diff",
        }
    }
}

/// What carried the approval.
#[derive(Debug, Clone)]
pub struct Carry {
    pub how: CarryHow,
    /// for a carry by equal changed lines, how many lines were compared (`+` and `-` lines; 0 for a chain)
    pub changed: usize,
    /// the approved head
    pub from: String,
    /// the head it carried to (the current PR head)
    pub to: String,
    /// the merge commits of the take-ins it carried over (oldest first). For a carry by equal changed lines, the commits from
    /// the approved head to the current head that are not in the base (merges with resolved conflicts and so on; oldest
    /// first)
    pub steps: Vec<String>,
    /// how many base commits were taken in (the take-in merge commits themselves do not count)
    pub commits: usize,
    /// the first taken-in commits (`short SHA subject`, newest first, at most [`CARRY_LIST_MAX`])
    pub list: Vec<String>,
}

impl Carry {
    pub fn json(&self) -> Value {
        let mut v = json!({"how": self.how.as_str(), "from": self.from, "to": self.to, "steps": self.steps,
                           "commits": self.commits, "list": self.list});
        if self.how == CarryHow::Diff {
            v["changed"] = json!(self.changed);
            v["match"] = json!(self.matched());
        }
        v
    }

    /// The form for a carry by equal changed lines ("changed lines from the merge-base are the same (N lines)").
    pub fn matched(&self) -> String {
        format!(
            "changed lines since merge-base match ({} lines)",
            self.changed
        )
    }

    /// The output lines (the lead tells the banto with an info).
    pub fn lines(&self, base: &str) -> Vec<String> {
        let first = match self.how {
            CarryHow::Chain => format!(
                "Approval carried over (approved head → new head): {} → {} ({} merge-ins by {BIN} sync only; git confirmed each was a conflict-free merge-in only; VERIFY passed at the new head)",
                short(&self.from),
                short(&self.to),
                self.steps.len()
            ),
            CarryHow::Diff => format!(
                "Approval carried over (approved head → new head): {} → {} (compared by: {}. Includes a merge-in with resolved conflicts, but the PR's changed lines are the same as at approval. The new head passed VERIFY at the {BIN} sync push)",
                short(&self.from),
                short(&self.to),
                self.matched()
            ),
        };
        let mut v = vec![first];
        let more = if self.commits > self.list.len() {
            format!("; first {}", self.list.len())
        } else {
            String::new()
        };
        v.push(format!(
            "Merged-in {REMOTE}/{base} commits: {}{more}:",
            self.commits
        ));
        // subjects are outside text (they include other people's PR subjects): the list becomes one wrap (carried.list of the
        // events stays JSON)
        v.extend(
            crate::external::wrap(
                crate::names::EXTERNAL_FROM_GIT_COMMIT_SUBJECT,
                &self.list.join("\n"),
            )
            .lines()
            .map(str::to_string),
        );
        v.push(format!(
            "Tell: with {BIN} post info, tell the banto the approval carried over (the heads above and the merged-in commits)"
        ));
        v
    }
}

/// The check after the carry of a delegated approval ([`crate::delegate::recheck_carried`]: range, expiry and approval
/// core), with the config and the date of now.
fn still_delegated(env: &Env, r: &JobFull) -> std::result::Result<(), String> {
    crate::delegate::recheck_carried(&Config::load(env), r, &crate::delegate::today())
        .map_err(|w| format!("the PR's changed lines can carry over, but {w}"))
}

/// [`carry`], plus for a delegated approval (`delegated`) the check after the carry ([`still_delegated`]). Used by
/// `bnt automerge enable` and the re-entry of sync.
#[allow(clippy::too_many_arguments)]
pub fn carry_approval(
    l: &mut Ledger,
    env: &Env,
    r: &JobFull,
    iwt: &Path,
    base: &str,
    approved: &str,
    head: &str,
    delegated: bool,
) -> std::result::Result<Carry, String> {
    let c = carry(l, iwt, &r.name, base, approved, head)?;
    if delegated {
        still_delegated(env, r)?;
    }
    Ok(c)
}

/// Checks whether the approval carries from the approved head `approved` to the current PR head `head`: first [`chain`]
/// (a chain of take-ins only), and when that does not reach, [`same_pr_lines`] (equal changed lines of the PR). Err with
/// both reasons when neither holds.
pub fn carry(
    l: &mut Ledger,
    iwt: &Path,
    job: &str,
    base: &str,
    approved: &str,
    head: &str,
) -> std::result::Result<Carry, String> {
    let why = match chain(l, iwt, job, base, approved, head) {
        Ok(c) => return Ok(c),
        Err(w) => w,
    };
    same_pr_lines(l, iwt, job, base, approved, head).map_err(|w| format!("{why}. {w}"))
}

/// Checks that the PR head changed from the approved head `approved` to the current head `head` only by take-ins of
/// `bnt sync`. For the head of each step: a merge with two parents, the first parent is the previous step's head, the
/// second parent is an ancestor of `origin/<base>`, and `git merge-tree --write-tree <first> <second>` gives the head's
/// tree without conflicts. Only the last head (the current PR head) must in addition have passed the integration VERIFY
/// and have the push record of sync (`ev=pr`, `via=sync`); the steps in between need not have been pushed (a chain with
/// take-ins stacked after an earlier sync returned halfway). Err with the reason when it does not hold.
fn chain(
    l: &mut Ledger,
    iwt: &Path,
    job: &str,
    base: &str,
    approved: &str,
    head: &str,
) -> std::result::Result<Carry, String> {
    let upstream = format!("refs/remotes/{REMOTE}/{base}");
    let mut steps = Vec::new();
    let mut cur = full(iwt, head)?;
    let from = full(iwt, approved)?;
    while cur != from {
        if steps.len() >= CARRY_MAX_STEPS {
            return Err(format!(
                "not reached after {CARRY_MAX_STEPS} steps back from the approved head"
            ));
        }
        let at = short(&cur);
        let parents = out(iwt, &["rev-list", "--parents", "-n", "1", &cur])?;
        let ps: Vec<&str> = parents.split_whitespace().skip(1).collect();
        let [p1, p2] = ps.as_slice() else {
            return Err(format!(
                "head {at} is not a merge-in merge ({} parents)",
                ps.len()
            ));
        };
        let anc = git(iwt, &["merge-base", "--is-ancestor", p2, &upstream]).map_err(|f| f.msg)?;
        if !anc.ok() {
            return Err(format!(
                "the second parent {} of head {at} is not in {REMOTE}/{base}",
                short(p2)
            ));
        }
        let mt = git(iwt, &["merge-tree", "--write-tree", p1, p2]).map_err(|f| f.msg)?;
        if !mt.ok() {
            return Err(format!(
                "the merge-in at head {at} ({} and {}) conflicts (not a chain of merge-ins only)",
                short(p1),
                short(p2)
            ));
        }
        let tree = mt.stdout.lines().next().unwrap_or("").trim().to_string();
        let have = out(iwt, &["rev-parse", &format!("{cur}^{{tree}}")])?;
        if tree.is_empty() || tree != have {
            return Err(format!(
                "the content of head {at} differs from the merge-in result (has changes other than the merge-in)"
            ));
        }
        // the push and the VERIFY pass are needed only at the last head (the PR head). Steps in between (take-ins not pushed
        // because an earlier sync returned before VERIFY ended) only get the git checks above. The last head contains all of
        // them, so its VERIFY checks the content after the approval
        if steps.is_empty() {
            let (synced, verified) = l
                .read(|tx| Ok((synced_at(tx, job, &cur)?, verified_at(tx, job, &cur)?)))
                .map_err(|f| f.msg)?;
            if !synced {
                return Err(format!("head {at} is not a head pushed by {BIN} sync"));
            }
            if !verified {
                return Err(format!("integration VERIFY has not passed at head {at}"));
            }
        }
        steps.push(cur.clone());
        cur = p1.to_string();
    }
    if steps.is_empty() {
        return Err("head is the same as the approved head".into());
    }
    steps.reverse();
    let log = out(
        iwt,
        &["log", "--format=%H %h %s", &format!("{from}..{head}")],
    )?;
    let picked: Vec<String> = log
        .lines()
        .filter_map(|x| x.split_once(' '))
        .filter(|(h, _)| !steps.iter().any(|s| s == h))
        .map(|(_, rest)| rest.to_string())
        .collect();
    Ok(Carry {
        how: CarryHow::Chain,
        changed: 0,
        from,
        to: steps.last().cloned().unwrap_or_default(),
        commits: picked.len(),
        list: picked.into_iter().take(CARRY_LIST_MAX).collect(),
        steps,
    })
}

/// The comparison when the chain does not reach: it carries when the approved head is an ancestor of the current head,
/// the current head was pushed by sync and passed the integration VERIFY, and the "changed lines of the PR"
/// ([`pr_lines`]) are the same at both heads (also for a head that includes a take-in with resolved conflicts). Err when
/// it does not hold (when the changed lines differ, the first file that differs).
fn same_pr_lines(
    l: &mut Ledger,
    iwt: &Path,
    job: &str,
    base: &str,
    approved: &str,
    head: &str,
) -> std::result::Result<Carry, String> {
    let upstream = format!("refs/remotes/{REMOTE}/{base}");
    let from = full(iwt, approved)?;
    let to = full(iwt, head)?;
    let at = short(&to);
    if from == to {
        return Err("head is the same as the approved head".into());
    }
    let anc = git(iwt, &["merge-base", "--is-ancestor", &from, &to]).map_err(|f| f.msg)?;
    if !anc.ok() {
        return Err(format!(
            "the approved head {} is not an ancestor of head {at}",
            short(&from)
        ));
    }
    let (synced, verified) = l
        .read(|tx| Ok((synced_at(tx, job, &to)?, verified_at(tx, job, &to)?)))
        .map_err(|f| f.msg)?;
    if !synced {
        return Err(format!("head {at} is not a head pushed by {BIN} sync"));
    }
    if !verified {
        return Err(format!("integration VERIFY has not passed at head {at}"));
    }
    let old = pr_lines(iwt, &from, &upstream)?;
    let new = pr_lines(iwt, &to, &upstream)?;
    if let Some(f) = first_diff(&old, &new) {
        return Err(format!(
            "the PR's changed lines differ from the approval ({f})"
        ));
    }
    let changed = new
        .iter()
        .map(|f| f.lines.iter().filter(|x| x.body).count())
        .sum();
    // the base commits taken in (not in the approved head, in the base) and the rest (resolved merges and so on)
    let in_base = out(iwt, &["rev-list", &upstream, &format!("^{from}")])?;
    let in_base: std::collections::HashSet<&str> = in_base.lines().collect();
    let log = out(iwt, &["log", "--format=%H %h %s", &format!("{from}..{to}")])?;
    let mut picked = Vec::new();
    let mut steps = Vec::new();
    for (h, rest) in log.lines().filter_map(|x| x.split_once(' ')) {
        if in_base.contains(h) {
            picked.push(rest.to_string());
        } else {
            steps.push(h.to_string());
        }
    }
    steps.reverse();
    Ok(Carry {
        how: CarryHow::Diff,
        changed,
        from,
        to,
        commits: picked.len(),
        list: picked.into_iter().take(CARRY_LIST_MAX).collect(),
        steps,
    })
}

/// One changed line of the PR.
#[derive(Debug, PartialEq, Eq)]
struct PrLine {
    text: String,
    /// a `+` or `-` line (not the `---` and `+++` of a file heading)
    body: bool,
}

/// The changed lines of the PR for one file.
#[derive(Debug, PartialEq, Eq)]
struct PrFile {
    path: String,
    lines: Vec<PrLine>,
}

/// The "changed lines of the PR": the per-file headings (`diff --git`, mode, new/deleted file, `---`, `+++`) and the `+`
/// and `-` lines (with binary content and `\ No newline` lines), in order, of `git diff --no-ext-diff --no-textconv
/// --no-renames --binary -U0 <merge-base(x, upstream)> x`. The `@@` and `index` lines are not compared (so a change of
/// line numbers or context still matches).
fn pr_lines(iwt: &Path, x: &str, upstream: &str) -> std::result::Result<Vec<PrFile>, String> {
    let mb = out(iwt, &["merge-base", x, upstream])?;
    let r = git(
        iwt,
        &[
            "-c",
            "core.quotePath=true",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--no-color",
            "--binary",
            "-U0",
            &mb,
            x,
        ],
    )
    .map_err(|f| f.msg)?;
    if !r.ok() {
        return Err(format!("git diff failed: {}", r.why()));
    }
    Ok(parse_pr_lines(&r.stdout))
}

fn parse_pr_lines(diff: &str) -> Vec<PrFile> {
    let mut v: Vec<PrFile> = Vec::new();
    let mut in_head = false;
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            // take P from `a/P b/P` (both sides are the same with --no-renames)
            let n = rest.len().saturating_sub(1) / 2;
            let half = rest.get(..n).unwrap_or(rest);
            let path = half
                .strip_prefix("a/")
                .or_else(|| half.strip_prefix("\"a/"))
                .unwrap_or(half)
                .trim_end_matches('"')
                .to_string();
            v.push(PrFile {
                path,
                lines: vec![PrLine {
                    text: line.to_string(),
                    body: false,
                }],
            });
            in_head = true;
            continue;
        }
        let Some(f) = v.last_mut() else { continue };
        if line.starts_with("@@") {
            in_head = false;
            continue;
        }
        if in_head && line.starts_with("index ") {
            continue;
        }
        let head_line = in_head && (line.starts_with("--- ") || line.starts_with("+++ "));
        if head_line {
            f.lines.push(PrLine {
                text: line.to_string(),
                body: false,
            });
            continue;
        }
        let body = !in_head && (line.starts_with('+') || line.starts_with('-'));
        f.lines.push(PrLine {
            text: line.to_string(),
            body,
        });
    }
    v
}

/// The first file that differs (None when they are the same).
fn first_diff(old: &[PrFile], new: &[PrFile]) -> Option<String> {
    let n = old.len().max(new.len());
    (0..n).find_map(|i| match (old.get(i), new.get(i)) {
        (Some(a), Some(b)) if a == b => None,
        (Some(a), Some(b)) if a.path != b.path => Some(a.path.clone().min(b.path.clone())),
        (Some(a), _) => Some(a.path.clone()),
        (None, Some(b)) => Some(b.path.clone()),
        (None, None) => None,
    })
}

fn out(dir: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let r = git(dir, args).map_err(|f| f.msg)?;
    if !r.ok() {
        return Err(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or(""),
            r.why()
        ));
    }
    Ok(r.stdout.trim().to_string())
}

/// The full SHA (Err when it cannot be read).
fn full(dir: &Path, sha: &str) -> std::result::Result<String, String> {
    out(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{sha}^{{commit}}"),
        ],
    )
    .map_err(|_| format!("head {} is not in the repo", short(sha)))
}

/// Whether that head has sync's push record (`ev=pr`, `via=sync`).
fn synced_at(tx: &Connection, job: &str, head: &str) -> Res<bool> {
    Ok(tx
        .query_row(
            "SELECT 1 FROM events WHERE job=?1 AND ev='pr' AND json_extract(data, '$.via')='sync'
               AND json_extract(data, '$.head')=?2 LIMIT 1",
            params![job, head],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Whether the integration VERIFY passed at that head (a timeout or a run with uncommitted changes is not a pass).
pub(crate) fn verified_at(tx: &Connection, job: &str, head: &str) -> Res<bool> {
    Ok(tx
        .query_row(
            "SELECT 1 FROM events WHERE job=?1 AND ev='note' AND json_extract(data, '$.op')='verify-done'
               AND json_extract(data, '$.task')=?2 AND json_extract(data, '$.rc')=0
               AND json_extract(data, '$.head')=?3
               AND coalesce(json_extract(data, '$.timed_out'), 0)=0
               AND coalesce(json_extract(data, '$.dirty'), 0)=0 LIMIT 1",
            params![job, INTEGRATION, head],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}
