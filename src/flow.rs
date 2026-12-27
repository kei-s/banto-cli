//! The lead's tools for integration and PRs: `bnt merge`, `bnt cleanup`, `bnt pr create`, `bnt automerge enable|disable`.
//!
//! - Outside commands (git, gh, hc) run outside the transaction, and their results go into the ledger in short
//!   transactions
//! - gh is `BANTO_GH_BIN` (the fake in tests), else `gh` on PATH. hc is `BANTO_HC_BIN` ([`crate::hc::hc_path`])
//! - An operation still on the always-ask list (`src/config.rs`) is refused (exit 5) without the banto's typed approval
//!   (`post answer <ID> --approve …`) in the ledger. A merge also needs it when the change hits an exception
//!   ([`crate::mergeask`])

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::askall::{self, Asks};
use crate::config::Config;
use crate::context::Ctx;
use crate::env::Env;
use crate::error::{Code, Fail, Reason, Res};
use crate::exceptions::Visibility;
use crate::ext::gh::{FEEDBACK_KINDS, PrState, PrView, gh_bin, gh_json, gh_ok, pr_view};
use crate::ext::git::{branch_head, git, git_ok, is_ancestor, is_git, rev, same_sha};
use crate::ext::proc::{gh_timeout, run_ext};
use crate::launch;
use crate::ledger::Ledger;
use crate::mergeask;
use crate::message;
use crate::names::{self, BIN};
use crate::records::{self, JobFull, TaskRow};
use crate::steps;
use crate::timefmt;

/// The folder name of the integration worktree (`jobs/<job>/wt/<this>`; task names have no `_`, so they never clash).
pub const INTEGRATION_DIR: &str = "_integration";

pub const ASK_PR: &str = "pr-create";
pub const ASK_MERGE: &str = "main-merge";
pub const ASK_DISCARD: &str = "data-delete";
/// Every decision that is no other item: while it is not asked, `bnt post` takes only a question or final with a reason.
pub const ASK_OTHER: &str = "other-decisions";

pub(crate) const EV_MERGE: &str = "merge";
pub const EV_CLEANUP: &str = "cleanup";
pub(crate) const EV_PR: &str = "pr";
pub const EV_AUTOMERGE: &str = "automerge";

/// The head of the job's integration branch (None without an integration branch, a git repository or the branch).
pub fn integration_head(r: &JobFull) -> Option<String> {
    let (repo, branch) = git_target(r).ok()?;
    branch_head(&repo, &branch).ok().flatten()
}

/// The job's repo and integration branch (only for kind repo or machine with git; otherwise exit 5).
pub fn git_target(r: &JobFull) -> Res<(PathBuf, String)> {
    let (Some(repo), Some(int)) = (r.repo.as_deref(), r.branch.as_deref()) else {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "job {} is kind {} and has no integration branch",
                r.name, r.kind
            ),
            "integration and PRs are only for jobs of kind repo or machine (git). Put the results in reports/",
        ));
    };
    let repo = PathBuf::from(repo);
    if !is_git(&repo) {
        return Err(Fail::new(
            Code::Guard,
            format!("repo {} is not a git repo", repo.display()),
            "check the job's repo (bnt show)",
        ));
    }
    Ok((repo, int.to_string()))
}

/// A kind machine job whose repo is not a git repository (for example `~/.config/example`). No integration branch or
/// worktree is made, and `bnt merge` only records the check without integrating. It has no sync, pr, automerge or
/// install.
pub fn is_nogit_machine(r: &JobFull) -> bool {
    r.kind == crate::records::JobKind::Machine
        && r.repo.as_deref().is_some_and(|p| !is_git(Path::new(p)))
}

/// Where the worker of a machine job outside git puts its copy from before the change (`jobs/<job>/backup/<task>`).
pub fn nogit_backup_dir(root: &Path, job: &str, task: &str) -> PathBuf {
    launch::job_dir(root, job)
        .join(names::JOB_BACKUP_DIR)
        .join(task)
}

/// The worktree that has the integration branch open (None when none).
fn worktree_of_branch(repo: &Path, branch: &str) -> Res<Option<PathBuf>> {
    let list = git_ok(repo, &["worktree", "list", "--porcelain"], "worktree list")?;
    let want = format!("branch refs/heads/{branch}");
    let mut cur: Option<&str> = None;
    for line in list.stdout.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            cur = Some(p);
        } else if line == want
            && let Some(p) = cur
        {
            return Ok(Some(PathBuf::from(p)));
        }
    }
    Ok(None)
}

/// Makes the integration branch (jobs.branch) from the base when missing (no checkout). Returns its name.
pub fn ensure_integration_branch(repo: &Path, r: &JobFull) -> Res<String> {
    let int = r.branch.clone().ok_or_else(|| {
        Fail::new(
            Code::Guard,
            format!(
                "job {} is kind {} and has no integration branch",
                r.name, r.kind
            ),
            "integration is only for jobs of kind repo or machine (git)",
        )
    })?;
    if branch_head(repo, &int)?.is_none() {
        let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
        let from = base_start_point(repo, base)?;
        git_ok(
            repo,
            &["branch", &int, &from],
            "branch (integration branch)",
        )?;
    }
    enable_rerere(repo)?;
    Ok(int)
}

/// The start point of the integration branch. `git fetch origin <base>` updates only the remote-tracking ref (the local
/// base and the work tree do not move). When the local base is contained in `origin/<base>` (behind or equal), the tip of
/// `origin/<base>`; when the local base has commits that origin lacks (ahead or diverged), the local base. When the fetch
/// fails (no remote, offline), the local base. Making it from the local base prints a warning on stderr (nothing stops).
fn base_start_point(repo: &Path, base: &str) -> Res<String> {
    use crate::sync::REMOTE;
    let upstream = format!("{REMOTE}/{base}");
    let refspec = format!("+refs/heads/{base}:refs/remotes/{upstream}");
    let fetched = match git(repo, &["fetch", "-q", REMOTE, &refspec]) {
        Ok(f) if f.ok() => Ok(()),
        Ok(f) => Err(f.why()),
        Err(e) => Err(e.msg.clone()),
    };
    if let Err(why) = fetched {
        eprintln!(
            "Warning: git fetch {REMOTE} {base} failed ({}). Creating the integration branch from the local {base} (it may be old)",
            why.trim()
        );
        return Ok(base.to_string());
    }
    let rev = |r: &str| -> Res<Option<String>> {
        let o = git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{r}^{{commit}}"),
            ],
        )?;
        Ok(o.ok().then(|| o.stdout.trim().to_string()))
    };
    let Some(up) = rev(&format!("refs/remotes/{upstream}"))? else {
        eprintln!(
            "Warning: cannot read {upstream} after the fetch. Creating the integration branch from the local {base}"
        );
        return Ok(base.to_string());
    };
    let Some(local) = rev(&format!("refs/heads/{base}"))? else {
        // no local branch for the base (a tag or SHA base, or the branch was never made)
        return Ok(if rev(base)?.is_some() {
            base.to_string()
        } else {
            up
        });
    };
    if is_ancestor(repo, &local, &up)? {
        return Ok(up);
    }
    let count = |range: String| -> Res<String> {
        Ok(
            git_ok(repo, &["rev-list", "--count", &range], "rev-list --count")?
                .stdout
                .trim()
                .to_string(),
        )
    };
    let ahead = count(format!("{up}..{local}"))?;
    let behind = count(format!("{local}..{up}"))?;
    eprintln!(
        "Warning: the local {base} is {ahead} commits ahead of and {behind} commits behind {upstream} (it has commits not in origin). Creating the integration branch from the local {base}"
    );
    Ok(base.to_string())
}

/// Turns on rerere for the repo (the integration and worker worktrees share the repo's config, so resolutions are
/// remembered and reused by the take-ins of `bnt sync` and `bnt merge`). An explicit setting of the repo is kept.
pub fn enable_rerere(repo: &Path) -> Res<()> {
    let r = git(repo, &["config", "--get", "rerere.enabled"])?;
    if r.code == Some(1) {
        git_ok(
            repo,
            &["config", "rerere.enabled", "true"],
            "config rerere.enabled",
        )?;
    }
    Ok(())
}

/// The integration worktree: the worktree that has the integration branch open, else `jobs/<job>/wt/_integration`. With
/// `create`, it is made when missing (and the integration branch from the base when that is missing too).
pub fn integration_wt(root: &Path, r: &JobFull, create: bool) -> Res<PathBuf> {
    let (repo, int) = git_target(r)?;
    if let Some(p) = worktree_of_branch(&repo, &int)? {
        return Ok(p);
    }
    let path = crate::workers::wt_dir(root, &r.name).join(INTEGRATION_DIR);
    if !create {
        return Err(Fail::new(
            Code::Guard,
            format!("no integration worktree (branch {int})"),
            format!("first merge with {BIN} merge <task>"),
        ));
    }
    ensure_integration_branch(&repo, r)?;
    std::fs::create_dir_all(crate::workers::wt_dir(root, &r.name))?;
    git_ok(
        &repo,
        &["worktree", "add", "-q", &path.display().to_string(), &int],
        "worktree add (integration)",
    )?;
    Ok(path)
}

/// The task's branch: tasks.branch, which `bnt worker` writes with the worktree. None before a worker made one (and for a
/// job without git).
pub fn task_branch(t: &TaskRow) -> Option<&str> {
    t.branch.as_deref().filter(|b| !b.is_empty())
}

fn must_task(conn: &Connection, job: &str, task: &str) -> Res<TaskRow> {
    records::get_task(conn, job, task)?.ok_or_else(|| {
        Fail::usage(
            format!("task {task} is not in the ledger"),
            format!("see the list with {BIN} task"),
        )
    })
}

fn approval_fail(kind: &str, ask: &str, what: &str) -> Fail {
    Fail::new(
        Code::Guard,
        format!(
            "{what} needs the banto's approval (--approve {kind}; always-ask item {ask}). None in the ledger"
        ),
        format!(
            "ask with {BIN} post question (the banto asks the user with buttons and, once pressed, answers with {BIN} post answer <ID> --approve {kind}. Put the job name or #PR in the question). Run the same command again after the approval comes"
        ),
    )
}

// ---------------------------------------------------------------- merge

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Merged {
    /// merged (the new integration head)
    New(String),
    /// already contained in the integration
    Already,
    /// no integration (a machine outside git). The check was recorded (`already`: recorded before)
    NoGit { already: bool },
}

/// The result of merge: the result, the task's branch, the integration worktree, and what was removed from the task's
/// workspace after the merge (None when nothing was: outside git, `sweep_on_merge = false`, or no workspace).
pub type MergeOut = (Merged, String, PathBuf, Option<Swept>);

/// `bnt merge <task>` (the lead's command line). Takes the step key (steps `job/task/merge/<rework count>/-`) and runs it.
/// exit 7 when someone else runs it.
pub fn merge(l: &mut Ledger, ctx: &Ctx, task: &str) -> Res<MergeOut> {
    let s = merge_spec(l, ctx, task)?;
    steps::cli_guarded(l, &ctx.actor(), &s, &format!("{BIN} merge {task}"), |l| {
        merge_task(l, ctx, task)
    })
}

fn merge_spec(l: &mut Ledger, ctx: &Ctx, task: &str) -> Res<steps::Spec> {
    ctx.require_role(&[crate::context::RoleKind::Lead], &format!("{BIN} merge"))?;
    let job = ctx.job_name()?.to_string();
    let t = l.read(|tx| must_task(tx, &job, task))?;
    Ok(steps::Spec::new(
        &job,
        task,
        steps::StepKind::Merge,
        u32::try_from(t.rework).unwrap_or(0),
        None,
    ))
}

/// The body of merge (the caller takes the key).
fn merge_task(l: &mut Ledger, ctx: &Ctx, task: &str) -> Res<MergeOut> {
    ctx.require_role(&[crate::context::RoleKind::Lead], &format!("{BIN} merge"))?;
    let job = ctx.job_name()?.to_string();
    let (r, t) = l.read(|tx| {
        Ok((
            records::must_job_full(tx, &job)?,
            must_task(tx, &job, task)?,
        ))
    })?;
    unread_gate(l, &job, task)?;
    if is_nogit_machine(&r) {
        let (m, b, p) = merge_nogit(l, &r, &t)?;
        return Ok((m, b, p, None));
    }
    let (repo, _int) = git_target(&r)?;
    let branch = task_branch(&t).unwrap_or_default().to_string();
    let head = match branch.as_str() {
        "" => None,
        b => branch_head(&repo, b)?,
    };
    let Some(head) = head else {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "task {task} has no branch ({})",
                t.branch.as_deref().unwrap_or("none in the ledger")
            ),
            format!(
                "see the task state with {BIN} show (if no worker was started, {BIN} worker {task})"
            ),
        ));
    };
    let iwt = integration_wt(&l.root, &r, true)?;
    // idempotent: 0 when already contained in the integration (merged_at is written when missing)
    if is_ancestor(&iwt, &head, "HEAD")? {
        let swept = merge_sweep(&l.root, &job, task);
        record_merged(l, &job, task, &branch, &head, true, swept.as_ref())?;
        return Ok((Merged::Already, branch, iwt, swept));
    }
    // the guard: checked (verify_rc=0 and verify_head is the current head)
    let verified: Option<(Option<i64>, Option<String>)> = l.read(|tx| {
        Ok(tx
            .query_row(
                "SELECT verify_rc, verify_head FROM tasks WHERE job=?1 AND task=?2",
                params![job, task],
                |x| Ok((x.get(0)?, x.get(1)?)),
            )
            .optional()?)
    })?;
    let (rc, vhead) = verified.unwrap_or((None, None));
    let ok = rc == Some(0) && vhead.as_deref().is_some_and(|v| same_sha(v, &head));
    if !ok {
        let why = match (rc, vhead.as_deref()) {
            (None, _) => "not verified yet".to_string(),
            (Some(c), _) if c != 0 => format!("the last verify failed (exit {c})"),
            (_, Some(v)) => format!(
                "the verified head {} differs from the current head {}",
                short(v),
                short(&head)
            ),
            (_, None) => "no verified head recorded".to_string(),
        };
        return Err(Fail::new(
            Code::Guard,
            format!("task {task} is not verified ({why})"),
            format!("run {BIN} verify {task}; once it passes, {BIN} merge {task}"),
        ));
    }
    reviewer_gate(l, &job, &t)?;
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
    // merge the matched SHA itself (even when the branch moves after the match, no unchecked commit goes in)
    let msg = format!("Merge branch '{branch}'");
    let m = git(&iwt, &["merge", "--no-ff", "-m", &msg, &head])?;
    if !m.ok() {
        let files = git(&iwt, &["diff", "--name-only", "--diff-filter=U"])
            .map(|r| {
                r.stdout
                    .split_whitespace()
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        // when the merge started (MERGE_HEAD exists), abort it. When git refused before it started, there is nothing to abort
        let started = git(&iwt, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])?.ok();
        let aborted = !started || git(&iwt, &["merge", "--abort"])?.ok();
        let clean = git(&iwt, &["status", "--porcelain", "--untracked-files=no"])?
            .stdout
            .trim()
            .is_empty();
        let back = match (started, aborted && clean) {
            (true, true) => "aborted and restored",
            (false, true) => "the integration branch did not change",
            (_, false) => "cannot confirm it was restored (see git status)",
        };
        if files.is_empty() {
            // a git failure that is not a conflict (no name or email set, a lock, a broken state, …); handing it to a worker would
            // not fix it
            return Err(Fail::new(
                Code::External,
                format!(
                    "git refused to merge task {task} (not a conflict: {}). {back}",
                    m.why()
                ),
                format!(
                    "check and fix the git config (user.name, user.email and so on) and the integration worktree (git -C {} status), then run {BIN} merge {task} again",
                    iwt.display()
                ),
            ));
        }
        let int = r.branch.clone().unwrap_or_default();
        let list = files.join(" ");
        return Err(Fail::new(
            Code::External,
            format!("merging task {task} conflicted ({list}). {back}"),
            format!(
                "ask the worker to merge in: echo 'Merge in the integration branch {int}, resolve the conflicts ({list}), pass verify, then report' | {BIN} post rework {task}"
            ),
        )
        .with_reason(Reason::MergeConflict));
    }
    let new_head = git_ok(&iwt, &["rev-parse", "HEAD"], "rev-parse")?
        .stdout
        .trim()
        .to_string();
    if !is_ancestor(&iwt, &head, "HEAD")? {
        return Err(Fail::internal(format!(
            "merged, but the verified head {} is not in the integration branch",
            short(&head)
        )));
    }
    // remove the build output of the task's workspace (after it went into the integration; reworks happen before merge, so
    // there is no reason to build again in this workspace). events only append, so remove it right before the record to put
    // it on the merged line
    let swept = merge_sweep(&l.root, &job, task);
    record_merged(l, &job, task, &branch, &head, false, swept.as_ref())?;
    Ok((Merged::New(new_head), branch, iwt, swept))
}

/// After a merge, removes the sweep_dirs of the task's workspace ([`crate::workers::wt_path`]; the integration workspace
/// is not touched). None with `sweep_on_merge = false` or when the workspace is not a folder (links included). A failure
/// goes into a note and the merge goes on.
fn merge_sweep(root: &Path, job: &str, task: &str) -> Option<Swept> {
    let env = Env::from_process();
    let cfg = crate::config::Config::load(&env);
    if !cfg.sweep_on_merge(&env) || task == INTEGRATION_DIR {
        return None;
    }
    let base = crate::workers::wt_dir(root, job);
    let wt = crate::workers::wt_path(root, job, task);
    if !std::fs::symlink_metadata(&base).is_ok_and(|m| m.is_dir())
        || !std::fs::symlink_metadata(&wt).is_ok_and(|m| m.is_dir())
    {
        return None;
    }
    let canon = std::fs::canonicalize(&base).ok()?;
    Some(sweep_build_dirs(&wt, &canon, &cfg.sweep_dirs(&env)))
}

/// Refuses when there are unread instructions to the worker (reworks, answers; withdrawn ones left out), so that an
/// instruction that came after the report is not taken as checked by the earlier report and verify (the same as
/// [`crate::guide::Step::Unread`] of bnt next).
fn unread_gate(l: &mut Ledger, job: &str, task: &str) -> Res<()> {
    let addr = crate::context::Role::Worker(task.into()).addr();
    let n = l.read(|tx| crate::message::unread_instructions(tx, job, &addr))?;
    if n == 0 {
        return Ok(());
    }
    Err(Fail::new(
        Code::Guard,
        format!(
            "task {task}: {} (unread for the worker: {n})",
            crate::guide::UNREAD_WHY
        ),
        format!(
            "wait for the worker to read, fix and report again ({}. Report → {BIN} verify {task}, then {BIN} merge {task}. If the instruction is not needed, {BIN} withdraw <ID>)",
            crate::wait::bg_step("")
        ),
    ))
}

/// For a task with REVIEW: yes, refuses unless the reviewer's latest result is VERDICT: OK for the current check (the
/// same GUARD exit as "not checked"; the rule is the same as bnt next, [`crate::guide::reviewer_unapproved`]).
fn reviewer_gate(l: &mut Ledger, job: &str, t: &TaskRow) -> Res<()> {
    let root = l.root.clone();
    let why = l.read(|tx| crate::guide::reviewer_unapproved(tx, &root, job, t))?;
    let Some(why) = why else {
        return Ok(());
    };
    let task = t.task.as_str();
    Err(Fail::new(
        Code::Guard,
        format!("task {task} has no VERDICT: OK from the reviewer ({why}; REVIEW: yes)"),
        format!(
            "have the reviewer check it with {BIN} reviewer {task} (if it needs fixes, have them fixed with {BIN} post rework {task}, then report → {BIN} verify {task} → {BIN} reviewer {task}). After VERDICT: OK, {BIN} merge {task}"
        ),
    ))
}

/// The merge of a machine outside git: no integration. When the last verify started after the worker's latest report and
/// has rc=0, it writes merged_at and events (merge, `nogit: true`). There is no head, so "unchanged since the check" is
/// judged by the time of the report.
fn merge_nogit(l: &mut Ledger, r: &JobFull, t: &TaskRow) -> Res<(Merged, String, PathBuf)> {
    let repo = PathBuf::from(r.repo.clone().unwrap_or_default());
    let (job, task) = (r.name.as_str(), t.task.as_str());
    if t.merged_at.is_some() {
        return Ok((Merged::NoGit { already: true }, String::new(), repo));
    }
    let (report_at, verify_at): (Option<i64>, Option<i64>) = l.read(|tx| {
        let report_at = tx.query_row(
            "SELECT max(created_at) FROM messages WHERE job=?1 AND kind='report' AND sender=?2",
            params![job, format!("worker:{task}")],
            |x| x.get(0),
        )?;
        let verify_at = tx
            .query_row(
                "SELECT at FROM events WHERE job=?1 AND ev='note'
                   AND json_extract(data, '$.op')='verify-start' AND json_extract(data, '$.task')=?2
                 ORDER BY seq DESC LIMIT 1",
                params![job, task],
                |x| x.get(0),
            )
            .optional()?;
        Ok((report_at, verify_at))
    })?;
    let why = match (t.verify_rc, verify_at) {
        (_, None) | (None, _) => Some("not verified yet, or verify is running".to_string()),
        (Some(c), _) if c != 0 => Some(format!("the last verify failed (exit {c})")),
        (_, Some(v)) if report_at.is_some_and(|rep| v < rep) => {
            Some("the last verify is older than the worker's latest report".to_string())
        }
        _ => None,
    };
    if let Some(why) = why {
        return Err(Fail::new(
            Code::Guard,
            format!("task {task} is not verified ({why})"),
            format!("run {BIN} verify {task}; once it passes, {BIN} merge {task}"),
        ));
    }
    reviewer_gate(l, job, t)?;
    l.write(|tx| {
        let n = tx.execute(
            "UPDATE tasks SET merged_at=?3 WHERE job=?1 AND task=?2 AND merged_at IS NULL",
            params![job, task, timefmt::now_ms()],
        )?;
        if n > 0 {
            message::event(
                tx,
                Some(job),
                "lead",
                EV_MERGE,
                &json!({"task": task, "nogit": true, "repo": repo.display().to_string(), "already": false}),
            )?;
        }
        Ok(())
    })?;
    Ok((Merged::NoGit { already: false }, String::new(), repo))
}

fn record_merged(
    l: &mut Ledger,
    job: &str,
    task: &str,
    branch: &str,
    head: &str,
    already: bool,
    swept: Option<&Swept>,
) -> Res<()> {
    let mut data = json!({"task": task, "branch": branch, "head": head, "already": already});
    if let Some(s) = swept {
        data["swept"] = json!(s.dirs);
        data["swept_bytes"] = json!(s.bytes);
        if !s.notes.is_empty() {
            data["swept_notes"] = json!(s.notes);
        }
    }
    l.write(|tx| {
        let n = tx.execute(
            "UPDATE tasks SET merged_at=?3 WHERE job=?1 AND task=?2 AND merged_at IS NULL",
            params![job, task, timefmt::now_ms()],
        )?;
        if n > 0 {
            message::event(tx, Some(job), "lead", EV_MERGE, &data)?;
        }
        Ok(())
    })
}

/// Whether the repo has any remote (`git remote`). For a repo with a remote, the base is reached through a PR and
/// auto-merge.
pub fn has_remote(repo: &Path) -> Res<bool> {
    Ok(!git_ok(repo, &["remote"], "remote")?
        .stdout
        .trim()
        .is_empty())
}

/// The result of `bnt merge --to-base`.
#[derive(Debug, Clone)]
pub struct ToBase {
    pub base: String,
    pub branch: String,
    /// the integration head that went in
    pub head: String,
    /// the merge commit on the base (None when it was already in, or put in by hand)
    pub merge: Option<String>,
    /// the work tree that has the base open
    pub wt: PathBuf,
    /// already contained in the base
    pub already: bool,
}

/// The record of the merge into the job's base (the latest events merge with `to_base: true`): (merge commit,
/// integration head).
pub fn base_merged(conn: &Connection, job: &str) -> Res<Option<(Option<String>, String)>> {
    Ok(conn
        .query_row(
            "SELECT json_extract(data, '$.merge'), json_extract(data, '$.head') FROM events
               WHERE job=?1 AND ev=?2 AND json_extract(data, '$.to_base')=1
             ORDER BY seq DESC LIMIT 1",
            params![job, EV_MERGE],
            |x| Ok((x.get(0)?, x.get(1)?)),
        )
        .optional()?)
}

/// When the first integration verify (verify-done rc=0) passed at the integration head; None when none.
fn integration_verified_at(conn: &Connection, job: &str, head: &str) -> Res<Option<i64>> {
    let mut st = conn.prepare(
        "SELECT at, json_extract(data, '$.head') FROM events WHERE job=?1 AND ev='note'
           AND json_extract(data, '$.op')='verify-done' AND json_extract(data, '$.task')=?2
           AND json_extract(data, '$.rc')=0 AND json_extract(data, '$.head') IS NOT NULL
         ORDER BY seq",
    )?;
    let rows = st
        .query_map(params![job, INTEGRATION_DIR], |x| {
            Ok((x.get::<_, i64>(0)?, x.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .find(|(_, h)| same_sha(h, head))
        .map(|(at, _)| at))
}

/// `bnt merge --to-base` (lead): for a job in a repo without a remote, `git merge --no-ff` of the integration branch into
/// the base. The gates in order: the integration branch exists, there is no remote, the integration verify passed at the
/// current integration head, the merge approval (when [`mergeask::judge`] says so, an answer with
/// `--approve merge` that came after that verify), a work tree that has the base open without uncommitted changes, and
/// [`merge_checks`].
/// The work tree is not switched (it runs as `git -C <the work tree that has the base open>`).
pub fn merge_to_base(l: &mut Ledger, env: &Env, ctx: &Ctx) -> Res<ToBase> {
    ctx.require_role(
        &[crate::context::RoleKind::Lead],
        &format!("{BIN} merge --to-base"),
    )?;
    let job = ctx.job_name()?.to_string();
    let r = l.read(|tx| records::must_job_full(tx, &job))?;
    let (repo, int) = git_target(&r)?;
    let base = r
        .base
        .clone()
        .unwrap_or_else(|| crate::limits::BASE_DEFAULT.to_string());
    if has_remote(&repo)? {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "repo {} has a remote. Merge into base ({base}) with a PR and auto-merge ({BIN} merge --to-base is only for repos without a remote)",
                repo.display()
            ),
            format!(
                "{BIN} pr create --title '<title>' --file <body.md> → after the merge approval (--approve merge), {BIN} automerge enable ({BIN} help pr)"
            ),
        ));
    }
    let Some(head) = branch_head(&repo, &int)? else {
        return Err(Fail::new(
            Code::Guard,
            format!("no integration branch {int}"),
            format!("first merge with {BIN} merge <task>"),
        ));
    };
    let base_ref = format!("refs/heads/{base}");
    let Some(base_head) = branch_head(&repo, &base)? else {
        return Err(Fail::new(
            Code::Guard,
            format!("base {base} is not a local branch ({base_ref})"),
            format!("check the job's base ({BIN} show)"),
        ));
    };
    let done = |merge: Option<String>, wt: PathBuf, already: bool| ToBase {
        base: base.clone(),
        branch: int.clone(),
        head: head.clone(),
        merge,
        wt,
        already,
    };
    // idempotent: the integration head is already contained in the base
    if is_ancestor(&repo, &head, &base_head)? {
        let rec = l.read(|tx| base_merged(tx, &job))?;
        let wt = worktree_of_branch(&repo, &base)?.unwrap_or_else(|| repo.clone());
        if let Some((m, h)) = rec
            && same_sha(&h, &head)
        {
            return Ok(done(m, wt, true));
        }
        l.write(|tx| {
            message::event(
                tx,
                Some(&job),
                "lead",
                EV_MERGE,
                &json!({"to_base": true, "base": base, "branch": int, "head": head, "merge": null,
                       "already": true}),
            )
            .map(|_| ())
        })?;
        return Ok(done(None, wt, true));
    }
    // the integration verify (the one that passed at the current integration head). Without the approval it is the only
    // gate, so a run with uncommitted changes or a timeout is no pass then
    let cfg = Config::load(env);
    let (merge, asks) = l.read(|tx| {
        Ok((
            crate::approval::approval(tx, &job, "merge")?,
            Asks::read(tx, &cfg, Some(&job))?,
        ))
    })?;
    let delegated = match &merge {
        Some(a) => l.read(|tx| a.head(tx, &job))?.delegated(),
        None => false,
    };
    // no gh here, so the repo does not count as private
    let ask = mergeask::judge(
        env,
        &asks,
        &r,
        &repo,
        &head,
        mergeask::At::Merge { delegated },
        || Visibility::Other,
    );
    let needs = ask.needed();
    let passed = l.read(|tx| {
        if !needs && !crate::sync::verified_at(tx, &job, &head)? {
            return Ok(None);
        }
        integration_verified_at(tx, &job, &head)
    })?;
    let Some(verified_at) = passed else {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "the integration verify has not passed at the current integration head {}",
                short(&head)
            ),
            format!(
                "run {BIN} verify --integration; once it passes, ask for merge approval at final (after the approval, {BIN} merge --to-base)"
            ),
        ));
    };
    let approval = merge.map(|a| a.id);
    if needs {
        let what = "merging into base";
        let again = format!("{BIN} merge --to-base");
        let Some(ap) = approval else {
            return Err(ask
                .refusal(what, &again)
                .unwrap_or_else(|| approval_fail("merge", ASK_MERGE, what)));
        };
        if delegated && let Some(why) = ask.delegated_why(ap) {
            return Err(Fail::new(
                Code::Guard,
                format!("{why}Not merging into base"),
                ask.delegated_fix(&again),
            ));
        }
        let ap_at: i64 = l.read(|tx| {
            Ok(tx.query_row(
                "SELECT created_at FROM messages WHERE id=?1",
                params![ap],
                |x| x.get(0),
            )?)
        })?;
        // an approval passes only at the integration head it was given at (a branch moved back to a head verified
        // before the approval is not what was approved)
        if let Some(at) = l.read(|tx| crate::approval::given_at(tx, &job, ap))?
            && !same_sha(&at, &head)
        {
            return Err(Fail::new(
                Code::Guard,
                format!(
                    "merge approval {ap} was given at integration head {}, not the current integration head {}. Not merging into base",
                    short(&at),
                    short(&head)
                ),
                format!(
                    "with {BIN} post question (or final), ask again for merge approval at the current integration head {} (ask with buttons){}",
                    short(&head),
                    ask.name_note()
                ),
            ));
        }
        // a delegated approval passes only at the head kept in events (it goes straight into the base, so no carry)
        if let Some(Err(why)) = l.read(|tx| crate::delegate::bound_head(tx, &job, ap, &head))? {
            return Err(Fail::new(
                Code::Guard,
                format!("{why}. Not merging into base"),
                format!(
                    "with {BIN} post question (or final), ask again for merge approval at the current integration head {} (ask with buttons){}",
                    short(&head),
                    ask.name_note()
                ),
            ));
        }
        if ap_at < verified_at {
            return Err(Fail::new(
                Code::Guard,
                format!(
                    "merge approval {ap} is older than the verify of the current integration head {} (the integration branch changed after the approval)",
                    short(&head)
                ),
                format!(
                    "with {BIN} post question (or final), ask again for merge approval at the current integration head {} ({BIN} merge --to-base after the --approve merge answer comes){}",
                    short(&head),
                    ask.name_note()
                ),
            ));
        }
    }
    let Some(wt) = worktree_of_branch(&repo, &base)? else {
        return Err(Fail::new(
            Code::Guard,
            format!("no worktree has base {base} checked out ({BIN} does not switch worktrees)"),
            format!(
                "git switch {base} in the main worktree of repo {} (finish any work first), then run {BIN} merge --to-base again",
                repo.display()
            ),
        ));
    };
    let dirty = git_ok(
        &wt,
        &["status", "--porcelain", "--untracked-files=no"],
        "status (base)",
    )?;
    if !dirty.stdout.trim().is_empty() {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "the worktree {} that has base {base} checked out has uncommitted changes",
                wt.display()
            ),
            format!(
                "check the changes and clean them up (commit or revert; {BIN} does not touch them). Then run {BIN} merge --to-base again"
            ),
        ));
    }
    let again = format!("{BIN} merge --to-base");
    merge_checks(l, env, &r, &repo, &head, &ask, &again)?;
    let mut data = json!({"to_base": true, "base": base, "branch": int, "head": head,
                   "approve": approval, "wt": wt.display().to_string(), "already": false});
    // the go comes before the merge, which nothing can undo
    let by_user = approval.filter(|_| needs && !delegated);
    if let Some(everything) =
        l.write(|tx| mergeask::note_go(tx, &job, &ask, &head, None, by_user, &mut data))?
    {
        return Err(Fail::new(
            Code::Guard,
            format!("{}. Not merging into base", asked_meanwhile(&everything)),
            ask_merge_fix(&again),
        ));
    }
    let msg = format!("Merge branch '{int}'");
    let m = git(&wt, &["merge", "--no-ff", "-m", &msg, &head])?;
    if !m.ok() {
        let started = git(&wt, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])?.ok();
        let aborted = !started || git(&wt, &["merge", "--abort"])?.ok();
        let same = branch_head(&repo, &base)?.is_some_and(|h| h == base_head);
        let back = match (started, aborted && same) {
            (true, true) => "aborted and restored",
            (false, true) => "base did not change",
            (_, false) => "cannot confirm it was restored (see git status)",
        };
        return Err(Fail::new(
            Code::External,
            format!(
                "git refused to merge the integration branch {int} into base {base} ({}). {back}",
                m.why()
            ),
            format!(
                "check with git -C {} status. If base moved after the integration branch was created, have the worker merge in base ({BIN} help merge, item 5), merge again, and redo verify --integration and the approval",
                wt.display()
            ),
        ));
    }
    let new_head = branch_head(&repo, &base)?.unwrap_or_default();
    if !is_ancestor(&repo, &head, &new_head)? {
        return Err(Fail::internal(format!(
            "merged, but the integration head {} is not in base {base}",
            short(&head)
        )));
    }
    data["merge"] = json!(new_head);
    l.write(|tx| message::event(tx, Some(&job), "lead", EV_MERGE, &data).map(|_| ()))?;
    Ok(done(Some(new_head), wt, false))
}

pub fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

// ---------------------------------------------------------------- cleanup

/// How cleanup picks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// by name (merged only)
    Tasks(Vec<String>),
    /// all merged tasks
    Merged,
    /// discard (with no names, every task not cleaned up; unmerged ones are removed too)
    Discard(Vec<String>),
}

/// One cleaned up item.
#[derive(Debug, Clone)]
pub struct Cleaned {
    pub task: String,
    pub lines: Vec<String>,
}

struct Target {
    t: TaskRow,
    branch: Option<String>,
    head: Option<String>,
    merged: bool,
    wt: Option<PathBuf>,
}

/// `bnt cleanup` (the lead's command line). The integration worktree is not removed. A step key (steps
/// `job/task/cleanup/<rework count>/-`) is taken per task to clean up. exit 7 when someone else runs it.
pub fn cleanup(l: &mut Ledger, env: &Env, ctx: &Ctx, pick: &Pick) -> Res<Vec<Cleaned>> {
    match cleanup_step(l, env, ctx, pick, true)? {
        steps::Guarded::Ran(v) => Ok(v),
        steps::Guarded::Busy | steps::Guarded::Ended => Err(Fail::new(
            Code::Already,
            format!(
                "{BIN} cleanup is already running elsewhere (cleanup of the same task is running)"
            ),
            format!("wait for it to end, then see the next step with {BIN} next"),
        )),
    }
}

/// One cleanup step (the caller decides `retake`). Takes the keys of all the tasks to clean up in one transaction; when
/// any cannot be taken, nothing is done.
pub fn cleanup_step(
    l: &mut Ledger,
    env: &Env,
    ctx: &Ctx,
    pick: &Pick,
    retake: bool,
) -> Res<steps::Guarded<Vec<Cleaned>>> {
    ctx.require_role(&[crate::context::RoleKind::Lead], &format!("{BIN} cleanup"))?;
    let job = ctx.job_name()?.to_string();
    let rows = pick_rows(l, &job, pick)?;
    let specs: Vec<steps::Spec> = rows
        .iter()
        .filter(|t| t.removed_at.is_none())
        .map(|t| {
            steps::Spec::new(
                &job,
                &t.task,
                steps::StepKind::Cleanup,
                u32::try_from(t.rework).unwrap_or(0),
                None,
            )
        })
        .collect();
    let actor = ctx.actor();
    let pid = std::process::id();
    let blocked = l.write(|tx| {
        for s in &specs {
            steps::insert_todo(tx, &s.job, &s.task, s.kind, s.attempt, None)?;
            steps::recover(tx, s, &actor)?;
            let st = steps::get(tx, &s.key())?.map(|r| r.state);
            match st {
                Some(steps::StepState::Running) => return Ok(Some(steps::Guarded::Busy)),
                Some(steps::StepState::Todo) | None => {}
                Some(_) if !retake => return Ok(Some(steps::Guarded::Ended)),
                Some(_) => {}
            }
        }
        for s in &specs {
            steps::take(tx, s, &actor, pid, retake)?;
            steps::event(tx, s, &actor, "start", json!({"pid": pid}))?;
        }
        Ok(None)
    })?;
    if let Some(g) = blocked {
        return Ok(g);
    }
    let out = cleanup_rows(l, env, &job, pick, rows);
    let exit = match &out {
        Ok(_) => 0,
        Err(f) => i64::from(f.code.exit()),
    };
    let wrote = l.write_quiet(|tx| {
        for s in &specs {
            steps::end(tx, s, &actor, exit, None)?;
        }
        Ok(())
    });
    steps::ended(out, wrote).map(steps::Guarded::Ran)
}

/// The task rows for how cleanup picks.
fn pick_rows(l: &mut Ledger, job: &str, pick: &Pick) -> Res<Vec<TaskRow>> {
    l.read(|tx| {
        let all = records::list_tasks(tx, job)?;
        let named = |names: &[String]| -> Res<Vec<TaskRow>> {
            names
                .iter()
                .map(|n| {
                    all.iter().find(|t| &t.task == n).cloned().ok_or_else(|| {
                        Fail::usage(
                            format!("task {n} is not in the ledger"),
                            format!("see the list with {BIN} task (only tasks in the ledger can be removed)"),
                        )
                    })
                })
                .collect()
        };
        Ok(match pick {
            Pick::Tasks(n) => named(n)?,
            Pick::Discard(n) if !n.is_empty() => named(n)?,
            Pick::Merged => all
                .iter()
                .filter(|t| t.merged_at.is_some() && t.removed_at.is_none())
                .cloned()
                .collect(),
            Pick::Discard(_) => all
                .iter()
                .filter(|t| t.removed_at.is_none())
                .cloned()
                .collect(),
        })
    })
}

/// The body of cleanup (the caller takes the keys).
fn cleanup_rows(
    l: &mut Ledger,
    env: &Env,
    job: &str,
    pick: &Pick,
    rows: Vec<TaskRow>,
) -> Res<Vec<Cleaned>> {
    let job = job.to_string();
    let r = l.read(|tx| records::must_job_full(tx, &job))?;
    let discard = matches!(pick, Pick::Discard(_));
    let gitrepo = git_target(&r).ok();
    let int_wt = match &gitrepo {
        Some((repo, int)) => worktree_of_branch(repo, int)?,
        None => None,
    };
    let wt_base = crate::workers::wt_dir(&l.root, &job);
    // check everything first, then remove (no refusal halfway that leaves it half removed)
    let mut targets = Vec::new();
    let mut skipped = Vec::new();
    for t in rows {
        if t.removed_at.is_some() {
            skipped.push(Cleaned {
                task: t.task.clone(),
                lines: vec![format!("{}: already cleaned up", t.task)],
            });
            continue;
        }
        let branch = task_branch(&t).map(str::to_string);
        let head = match (&gitrepo, &branch) {
            (Some((repo, _)), Some(b)) => branch_head(repo, b)?,
            _ => None,
        };
        let merged = match (&gitrepo, &head) {
            (Some((repo, int)), Some(h)) => is_ancestor(repo, h, int)?,
            _ => t.merged_at.is_some(),
        };
        // jobs without an integration branch (scratch, external, …) do not merge; once checked, they may be cleaned up
        let no_merge = r.branch.is_none();
        let root = l.root.clone();
        if !discard && no_merge {
            if let Some(why) = l.read(|tx| crate::guide::unchecked(tx, &root, &job, &t, r.kind))? {
                return Err(Fail::new(
                    Code::Guard,
                    format!("task {} is not verified ({why})", t.task),
                    format!(
                        "wait for the report; clean up after {BIN} verify {} passes (see the next step with {BIN} next). To throw it away, {BIN} cleanup --discard {}",
                        t.task, t.task
                    ),
                ));
            }
            // before the results are checked and cleaned up, show how far origin/<base> moved since the attempt began (shown only;
            // nothing stops)
            for line in crate::basesha::drift_for(l, &job, Some(&t.task)) {
                println!("{}: {line}", t.task);
            }
        } else if !discard && !merged {
            return Err(Fail::new(
                Code::Guard,
                format!(
                    "task {} is not in the integration branch (not merged{})",
                    t.task,
                    if t.merged_at.is_some() {
                        "; there are commits after the merge"
                    } else {
                        ""
                    }
                ),
                format!(
                    "merge with {BIN} merge {}, then clean up. To throw it away, {BIN} cleanup --discard {}",
                    t.task, t.task
                ),
            ));
        }
        let wt = match t.wt.as_deref().map(PathBuf::from) {
            Some(p) => {
                if !p.starts_with(&wt_base)
                    || p.file_name().is_some_and(|n| n == INTEGRATION_DIR)
                    || int_wt.as_deref() == Some(p.as_path())
                {
                    return Err(Fail::new(
                        Code::Guard,
                        format!(
                            "task {}: worktree {} is not a task worktree under {}",
                            t.task,
                            p.display(),
                            wt_base.display()
                        ),
                        "check tasks.wt in the ledger (cleanup does not remove the integration worktree or anything outside the workspace)",
                    ));
                }
                Some(p)
            }
            None => None,
        };
        // the uncommitted-changes check is only for git jobs (a scratch workspace is not git, and git status would look at the
        // outer repository)
        if !discard
            && gitrepo.is_some()
            && let Some(p) = wt.as_deref().filter(|p| p.is_dir())
        {
            let st = git(p, &["status", "--porcelain"])?;
            if st.ok() && !st.stdout.trim().is_empty() {
                return Err(Fail::new(
                    Code::Guard,
                    format!(
                        "task {}: the worktree has uncommitted changes: {}",
                        t.task,
                        first_lines(&st.stdout, 3)
                    ),
                    format!(
                        "have the worker commit, then merge again. To throw it away, {BIN} cleanup --discard {}",
                        t.task
                    ),
                ));
            }
        }
        targets.push(Target {
            t,
            branch,
            head,
            merged,
            wt,
        });
    }
    // kind external: a successful cleanup needs a line with the job name in ops.md; a discard only warns
    if r.kind == crate::records::JobKind::External && !targets.is_empty() {
        use crate::recordcheck::{OpsCheck, ops_check, ops_fix, ops_why};
        let c = ops_check(&l.root, &job);
        if c != OpsCheck::Ok {
            let why = ops_why(&l.root, &job, &c);
            let fix = ops_fix(&l.root, &job);
            if !discard {
                return Err(Fail::new(
                    Code::Guard,
                    format!("no record of the kind external operations ({why})"),
                    format!("{fix}. After writing it, {BIN} cleanup again"),
                ));
            }
            println!("Note: no record of the kind external operations ({why}). {fix}");
        }
    }
    if discard {
        let unmerged: Vec<&str> = targets
            .iter()
            .filter(|x| !x.merged && (x.head.is_some() || x.wt.is_some()))
            .map(|x| x.t.task.as_str())
            .collect();
        if !unmerged.is_empty() {
            let cfg = Config::load(env);
            let refused = l.read(|tx| {
                Ok(Asks::read(tx, &cfg, Some(&job))?.has(ASK_DISCARD)
                    && crate::approval::approval(tx, &job, "discard")?.is_none())
            })?;
            if refused {
                return Err(approval_fail(
                    "discard",
                    ASK_DISCARD,
                    &format!("discarding unmerged tasks ({})", unmerged.join(", ")),
                ));
            }
        }
        if let Some((repo, _)) = &gitrepo {
            for x in &targets {
                let Some(branch) = &x.branch else {
                    continue;
                };
                let remote = git(
                    repo,
                    &[
                        "for-each-ref",
                        "--format=%(refname)",
                        &format!("refs/remotes/*/{branch}"),
                    ],
                )?;
                if !remote.stdout.trim().is_empty() {
                    return Err(Fail::new(
                        Code::Guard,
                        format!(
                            "task {}: branch {branch} is also on the remote ({})",
                            x.t.task,
                            remote.stdout.trim()
                        ),
                        format!(
                            "ask the banto with {} whether to remove it (cleanup does not remove remote branches)",
                            message::ask_banto()
                        ),
                    ));
                }
            }
        }
    }
    // the terminals of workers and reviewers (stopped before the worktree is removed, since it is their working folder):
    // picked as cleanup --stray does, only for the target tasks. When hc does not answer, refuse without removing anything
    let names: Vec<String> = targets.iter().map(|x| x.t.task.clone()).collect();
    let stopped = crate::workers::stop_workers(
        l,
        env,
        crate::workers::Scope::Tasks(&job, &names),
        "cleanup",
    )?;
    let mut out = skipped;
    for x in targets {
        let mut lines = Vec::new();
        let task = x.t.task.clone();
        for s in stopped.iter().filter(|s| s.task == task) {
            lines.push(format!("{task}: stopped and removed terminal {}", s.term));
        }
        if let Some(wt) = &x.wt {
            if wt.exists() {
                match &gitrepo {
                    Some((repo, _)) => {
                        let p = wt.display().to_string();
                        let mut args = vec!["worktree", "remove"];
                        if discard {
                            args.push("--force");
                        }
                        args.push(&p);
                        let rm = git(repo, &args)?;
                        if !rm.ok() {
                            return Err(Fail::new(
                                Code::External,
                                format!("cannot remove the worktree of task {task}: {}", rm.why()),
                                format!(
                                    "check the worktree with git status, then {BIN} cleanup again"
                                ),
                            ));
                        }
                    }
                    None => std::fs::remove_dir_all(wt)?,
                }
                lines.push(format!("{task}: removed worktree {}", wt.display()));
            } else {
                lines.push(format!("{task}: worktree already gone"));
            }
        }
        if let Some((repo, int)) = &gitrepo {
            let _ = git(repo, &["worktree", "prune"]);
            if let (Some(h), Some(branch)) = (&x.head, &x.branch) {
                // before -D, check again that it is contained in the integration branch (--discard does not check)
                if !discard && !is_ancestor(repo, h, int)? {
                    return Err(Fail::new(
                        Code::Guard,
                        format!("branch {branch} is not in the integration branch {int}"),
                        format!("{BIN} merge {task}, then clean up"),
                    ));
                }
                git_ok(repo, &["branch", "-D", branch], "branch -D")?;
                lines.push(format!(
                    "{task}: removed branch {branch} ({})",
                    if x.merged {
                        "in the integration branch"
                    } else {
                        "discarded unmerged"
                    }
                ));
            }
        }
        let withdrawn = l.write(|tx| {
            tx.execute(
                "UPDATE tasks SET removed_at=?3 WHERE job=?1 AND task=?2",
                params![job, task, timefmt::now_ms()],
            )?;
            message::event(
                tx,
                Some(&job),
                "lead",
                EV_CLEANUP,
                &json!({"task": task, "branch": x.branch, "merged": x.merged, "discard": discard}),
            )?;
            // unread messages to the workers and reviewers of the cleaned up task have nobody to go to, so they are withdrawn
            message::withdraw_for_removed_task(tx, &job, &task, "lead")
        })?;
        if !withdrawn.is_empty() {
            lines.push(format!(
                "{task}: withdrew unread messages to the worker and reviewer: {}",
                withdrawn
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        out.push(Cleaned { task, lines });
    }
    Ok(out)
}

fn first_lines(s: &str, n: usize) -> String {
    s.lines()
        .take(n)
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" / ")
}

/// The folder name of cargo's build output (`target` right under the worktree).
pub const CARGO_TARGET: &str = "target";
/// The mark file that cargo puts in target, and its first line (Cache Directory Tagging Specification). A `target`
/// without it is not taken as cargo's build output and is not removed (it may be a tracked folder).
pub const CACHEDIR_TAG: &str = "CACHEDIR.TAG";
pub const CACHEDIR_SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";

/// The result of finish's cleanup.
#[derive(Debug, Clone, Default)]
pub struct Sweep {
    /// the worker and reviewer terminals stopped and removed (those step (2) of finish failed to stop)
    pub stopped: Vec<crate::workers::Stray>,
    /// the removed worktrees
    pub worktrees: Vec<PathBuf>,
    /// the number and size of the removed targets (bytes on disk)
    pub targets: usize,
    pub bytes: u64,
    /// the worktrees kept (path, reason and the command to remove it by hand)
    pub kept: Vec<(PathBuf, String)>,
    /// targets that could not be removed and the like (note lines)
    pub notes: Vec<String>,
    /// held (the worktrees stay; only target is removed)
    pub hold: bool,
}

impl Sweep {
    /// The lines shown by finish (the last is "cleanup: removed worktrees N, targets M (about X MB)").
    pub fn lines(&self) -> Vec<String> {
        let mut v = Vec::new();
        for s in &self.stopped {
            v.push(format!("Stopped: {} (task {}, {})", s.term, s.task, s.role));
        }
        for (p, why) in &self.kept {
            v.push(format!("Kept: worktree {} ({why})", p.display()));
        }
        for n in &self.notes {
            v.push(format!("Note: {n}"));
        }
        let mb = (self.bytes + 512 * 1024) / (1024 * 1024);
        v.push(format!(
            "Cleanup: removed {} worktrees and {} targets (about {mb} MB){}",
            self.worktrees.len(),
            self.targets,
            if self.hold {
                ". Held, so the worktrees are kept (continue with reopen)"
            } else {
                ""
            }
        ));
        v
    }
}

/// The cleanup after `bnt finish` (done or hold). It touches only the closed job's workspace `jobs/<job>/wt`.
///
/// - done: removes the worktrees of merged tasks (the same rule as cleanup --merged: the task's branch is contained in
///   the integration branch) with `git worktree remove` (no --force). The integration worktree (`wt/_integration`) is
///   removed when the PR is MERGED or CLOSED, or the result is abort. Ones with uncommitted changes or not merged are
///   kept, with the reason and the command to remove them by hand
/// - held: the worktrees stay (reopen goes on with them)
/// - In both, the `target` of each folder right under the workspace (cargo's build output with the CACHEDIR.TAG mark)
///   is removed. Symlinks are not followed (when the workspace, a folder or target is a link, it is not touched)
/// - In both, the job's worker and reviewer terminals (terminals in the ledger that are not gone) are stopped and
///   removed first (`workers::stop_workers`; it also picks up the ones step (2) of finish failed to stop, and a rerun's
///   "already closed"). When they cannot be stopped, it notes it and goes on (the rest is the banto's cleanup --stray)
/// - In both, the job's per-terminal meta and lock files under `locks/` are removed next
///   ([`crate::workers::forget_job`]; locks someone holds stay)
///
/// Branches are not removed (neither local nor remote). Commits stay on the branch after the worktree is removed, and
/// `git worktree add` brings it back.
pub fn finish_sweep(l: &mut Ledger, env: &Env, job: &str) -> Res<Sweep> {
    let r = l.read(|tx| records::must_job_full(tx, job))?;
    let mut out = Sweep {
        hold: r.state == crate::records::JobState::Held,
        ..Sweep::default()
    };
    if r.state != crate::records::JobState::Done && r.state != crate::records::JobState::Held {
        return Ok(out);
    }
    // 0. the worker and reviewer terminals (before the worktrees are removed, since they are their working folders)
    match crate::workers::stop_workers(l, env, crate::workers::Scope::Job(job), "finish") {
        Ok(v) => out.stopped = v,
        Err(f) => out.notes.push(format!(
            "cannot stop the worker and reviewer terminals ({}). If any are left, the banto picks them up with {BIN} cleanup --stray",
            f.msg
        )),
    }
    // 0b. the per-terminal meta and the lock files of the closed job (kept locks are still held; not an error)
    if let Err(f) = crate::workers::forget_job(l, job) {
        out.notes.push(format!(
            "cannot clean up the terminal records and lock files of {job} ({})",
            f.msg
        ));
    }
    let base = crate::workers::wt_dir(&l.root, job);
    let Ok(meta) = std::fs::symlink_metadata(&base) else {
        return Ok(out);
    };
    if !meta.is_dir() {
        out.notes.push(format!(
            "workspace {} is not a folder (symlinks are not followed), so it is not cleaned up",
            base.display()
        ));
        return Ok(out);
    }
    let canon = std::fs::canonicalize(&base)?;
    let sweep_names = crate::config::Config::load(env).sweep_dirs(env);
    // 1. target (before the worktrees are removed, so that a target that is not ignored does not count as uncommitted
    // changes)
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&base)?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect();
    dirs.sort();
    for d in &dirs {
        let s = sweep_build_dirs(d, &canon, &sweep_names);
        out.targets += s.dirs;
        out.bytes += s.bytes;
        out.notes.extend(s.notes);
    }
    // 2. worktrees (done only)
    if r.state == crate::records::JobState::Done
        && let Ok((repo, int)) = git_target(&r)
    {
        sweep_worktrees(l, env, &r, &repo, &int, &base, &canon, &mut out)?;
        let _ = git(&repo, &["worktree", "prune"]);
    }
    let removed: Vec<String> = out
        .worktrees
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let kept: Vec<String> = out
        .kept
        .iter()
        .map(|(p, _)| p.display().to_string())
        .collect();
    let stopped: Vec<&str> = out.stopped.iter().map(|s| s.term.as_str()).collect();
    l.write(|tx| {
        message::event(
            tx,
            Some(job),
            "lead",
            "note",
            &json!({"op": "finish-sweep", "stopped": stopped, "worktrees": removed, "kept": kept,
                   "targets": out.targets, "bytes": out.bytes}),
        )
    })?;
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn sweep_worktrees(
    l: &mut Ledger,
    env: &Env,
    r: &JobFull,
    repo: &Path,
    int: &str,
    base: &Path,
    canon: &Path,
    out: &mut Sweep,
) -> Res<()> {
    let in_base = |p: &Path| -> bool {
        // folders right under the workspace that are not links
        p.parent() == Some(base)
            && std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
            && std::fs::canonicalize(p).is_ok_and(|c| c.parent() == Some(canon))
    };
    let tasks = l.read(|tx| records::list_tasks(tx, &r.name))?;
    for t in &tasks {
        let Some(p) = t.wt.as_deref().map(PathBuf::from) else {
            continue;
        };
        if t.removed_at.is_some()
            || p.file_name().is_some_and(|n| n == INTEGRATION_DIR)
            || !in_base(&p)
        {
            continue;
        }
        let branch = task_branch(t).unwrap_or("-");
        let head = match task_branch(t) {
            Some(b) => branch_head(repo, b)?,
            None => None,
        };
        let merged = match head {
            Some(h) => is_ancestor(repo, &h, int)?,
            None => false,
        };
        if !merged {
            out.kept.push((
                p.clone(),
                format!(
                    "task {} is not in the integration branch {int}. Branch {branch} stays. If not needed, git -C {} worktree remove {}",
                    t.task,
                    repo.display(),
                    p.display()
                ),
            ));
            continue;
        }
        remove_worktree(repo, &p, out)?;
    }
    let iwt = base.join(INTEGRATION_DIR);
    if in_base(&iwt) {
        let opened = worktree_of_branch(repo, int)?
            .and_then(|p| std::fs::canonicalize(p).ok())
            .is_some_and(|p| Some(p) == std::fs::canonicalize(&iwt).ok());
        if !opened {
            out.kept.push((
                iwt.clone(),
                format!("not the worktree of the integration branch {int}. Check its contents and remove it by hand"),
            ));
            return Ok(());
        }
        // the integration head put into the base is the current integration head (the integration did not move after that)
        let int_head = branch_head(repo, int)?;
        let to_base = l
            .read(|tx| base_merged(tx, &r.name))?
            .zip(int_head)
            .is_some_and(|((_, h), now)| same_sha(&h, &now));
        match integration_done(env, r, repo, to_base) {
            Ok(()) => remove_worktree(repo, &iwt, out)?,
            Err(why) => out.kept.push((
                iwt.clone(),
                format!(
                    "{why}. Branch {int} stays. If not needed, git -C {} worktree remove {}",
                    repo.display(),
                    iwt.display()
                ),
            )),
        }
    }
    Ok(())
}

/// Work that a finish would leave with nobody to end it: why the finish is refused, and the next step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unfinished {
    pub msg: String,
    pub fix: String,
}

/// The work of job `r` that is not finished, which `bnt finish done --result success` would call done: a task that is
/// neither merged nor cleaned up (a discard is a cleanup too), or commits of the integration branch that are not in the
/// base. An answered final settled it ([`message::final_answered`]). git and gh run here, so the caller holds no
/// ledger transaction.
pub fn unfinished(l: &mut Ledger, env: &Env, r: &JobFull) -> Res<Option<Unfinished>> {
    let (answered, tasks) = l.read(|tx| {
        Ok((
            message::final_answered(tx, &r.name)?,
            records::list_tasks(tx, &r.name)?,
        ))
    })?;
    if answered {
        return Ok(None);
    }
    let stop = "if the work stops here, close with --result failure or abort";
    let open: Vec<&str> = tasks
        .iter()
        .filter(|t| t.merged_at.is_none() && t.removed_at.is_none())
        .map(|t| t.task.as_str())
        .collect();
    if !open.is_empty() {
        let step = if r.branch.is_none() && !is_nogit_machine(r) {
            format!("check each and clean it up ({BIN} cleanup <task>)")
        } else {
            "merge or discard each".to_string()
        };
        return Ok(Some(Unfinished {
            msg: format!(
                "tasks that are not finished: {}. The job does not close with success",
                open.join(", ")
            ),
            fix: format!("{step}; {BIN} next gives the step. {stop}"),
        }));
    }
    let Some(why) = not_in_base(l, env, r)? else {
        return Ok(None);
    };
    Ok(Some(Unfinished {
        msg: format!("{why}. The job does not close with success"),
        fix: format!("{BIN} next gives the step to the merge. {stop}"),
    }))
}

/// Why the commits of the integration branch of `r` do not count as merged; None when they are in the base (here or on
/// the remote), the PR is merged, or there is no integration branch.
fn not_in_base(l: &mut Ledger, env: &Env, r: &JobFull) -> Res<Option<String>> {
    let (Ok((repo, int)), Some(head)) = (git_target(r), integration_head(r)) else {
        return Ok(None);
    };
    let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
    for at in [
        format!("refs/heads/{base}"),
        format!("refs/remotes/{}/{base}", crate::sync::REMOTE),
    ] {
        if let Some(b) = rev(&repo, &at)?
            && is_ancestor(&repo, &head, &b)?
        {
            return Ok(None);
        }
    }
    let pr = match r.pr_url.as_deref().and_then(pr_number) {
        None => "it has no PR".to_string(),
        Some(n) => {
            if l.read(|tx| crate::approval::known_merged(tx, &r.name, n))? {
                return Ok(None);
            }
            match gh_bin(env).and_then(|gh| pr_state(&gh, &repo, n)) {
                Ok((PrState::Merged, _)) => return Ok(None),
                Ok((state, _)) => format!("PR #{n} is {state}"),
                Err(f) => format!("cannot read the state of PR #{n}: {}", f.msg),
            }
        }
    };
    Ok(Some(format!(
        "the integration branch {int} has commits that are not in {base} ({pr})"
    )))
}

/// The PR of job `r` whose auto-merge (or serial wait) may still be on while `bnt go off` is in force for the job and no
/// approval of the user covers it: the sweep, or the undo of a merge step ([`undo_ask_all`]), could not turn it off. None
/// when the ledger knows the merge. git runs here, so the caller holds no ledger transaction.
pub(crate) fn left_on(l: &mut Ledger, r: &JobFull) -> Res<Option<u64>> {
    let Some(pr) = r.pr_url.as_deref().and_then(pr_number) else {
        return Ok(None);
    };
    let on = l.read(|tx| {
        if askall::in_force(tx, Some(&r.name))?.is_empty()
            || crate::approval::known_merged(tx, &r.name, pr)?
        {
            return Ok(None);
        }
        pr_head(tx, &r.name)
    })?;
    let Some(on) = on else {
        return Ok(None);
    };
    Ok(user_covers(l, r, &on)?.is_none().then_some(pr))
}

/// The merge that GitHub may make while the job is held though nobody approved it ([`left_on`]). A question for it that
/// is already posted changes nothing: GitHub can merge before the answer.
pub fn hold_left_on(l: &mut Ledger, r: &JobFull) -> Res<Option<Unfinished>> {
    Ok(left_on(l, r)?.map(|pr| Unfinished {
        msg: format!(
            "{BIN} go off is in force, but auto-merge of PR {pr} may still be on and no approval of the user covers it. The job does not go on hold"
        ),
        fix: format!(
            "{BIN} automerge disable (GitHub may merge it until then), then {BIN} next. When it keeps failing, tell the banto"
        ),
    }))
}

/// Runs a step that may turn auto-merge off for a reason of its own (`via`). When it turned off what `bnt go off` could
/// not ([`left_on`]), the ledger gets the disable event of `bnt go off` too, so that [`merge_unasked`] sees it.
pub(crate) fn noting_ask_all<T>(
    l: &mut Ledger,
    r: &JobFull,
    via: &str,
    step: impl FnOnce(&mut Ledger) -> Res<T>,
) -> Res<T> {
    let left = left_on(l, r)?;
    let out = step(l);
    if let Some(n) = left {
        l.write(|tx| {
            if pr_head(tx, &r.name)?.is_none() {
                put_pr_head(tx, &r.name, None, &ask_all_off(n, via))?;
            }
            Ok(())
        })?;
    }
    out
}

/// The data of the disable event when asking about everything turned the auto-merge of PR `n` off.
fn ask_all_off(n: u64, via: &str) -> Value {
    json!({"op": "disable", "pr": n, "via": via, "why": askall::WHY})
}

/// The merge that `bnt finish hold` would leave with nobody to ask for it: the auto-merge of the job was turned off
/// because of `bnt go off` ([`ask_all_off`]; by its sweep or by a later command), nothing turned it on again (a refused
/// enable or another disable changes nothing), and the lead has not asked for the merge since. The fix works in every
/// phase of an active job, after `bnt go on` too (where only `--why` lets the question through).
pub(crate) fn merge_unasked(conn: &Connection, job: &str) -> Res<Option<Unfinished>> {
    let last: Option<(i64, bool)> = conn
        .query_row(
            "SELECT at, op='disable' FROM
               (SELECT seq, at, json_extract(data, '$.op') AS op, json_extract(data, '$.why') AS why FROM events
                WHERE job=?1 AND ev=?2)
             WHERE op NOT IN ('refuse', 'disable') OR (op='disable' AND why=?3) ORDER BY seq DESC LIMIT 1",
            params![job, EV_AUTOMERGE, askall::WHY],
            |x| Ok((x.get(0)?, x.get(1)?)),
        )
        .optional()?;
    let Some((at, true)) = last else {
        return Ok(None);
    };
    let asked = conn
        .prepare(
            "SELECT decisions FROM messages WHERE job=?1 AND sender='lead' AND kind IN ('question', 'final')
               AND superseded=0 AND created_at>=?2 AND decisions IS NOT NULL",
        )?
        .query_map(params![job, at], |x| x.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for d in asked {
        let d: Vec<crate::decisions::Decision> = serde_json::from_str(&d)?;
        if d.iter().any(mergeask::asks_merge) {
            return Ok(None);
        }
    }
    let why = if askall::in_force(conn, Some(job))?.is_empty() {
        format!(" --why {}", message::QuestionWhy::Hand.as_str())
    } else {
        String::new()
    };
    Ok(Some(Unfinished {
        msg: format!(
            "the auto-merge of this job was turned off because of {BIN} go off, and nobody asked the user for the merge since. A held job would wait for good"
        ),
        fix: format!(
            "ask the user for the merge with cat decision.md | {BIN} post question{why} (one decision with \"- Approval: merge\"). After the answer, {BIN} next"
        ),
    }))
}

/// Whether the integration worktree may be removed (the PR is MERGED or CLOSED, it was put into the base with
/// `bnt merge --to-base` (`to_base`), or the result is abort). Otherwise the reason.
fn integration_done(env: &Env, r: &JobFull, repo: &Path, to_base: bool) -> Result<(), String> {
    if to_base
        || crate::lifecycle::stored_outcome(r.result.as_deref())
            == Some(crate::lifecycle::Outcome::Abort)
    {
        return Ok(());
    }
    let Some(url) = r.pr_url.as_deref() else {
        return Err("no PR (and the result is not abort)".to_string());
    };
    let n = pr_number(url).ok_or_else(|| format!("bad PR URL: {url}"))?;
    let gh = gh_bin(env).map_err(|f| format!("cannot read the PR state: {}", f.msg))?;
    let (st, _) =
        pr_state(&gh, repo, n).map_err(|f| format!("cannot read the PR state: {}", f.msg))?;
    if st.is_closed() {
        Ok(())
    } else {
        Err(format!("PR #{n} is {st} (not merged or closed)"))
    }
}

/// `git worktree remove` (no --force) when there are no uncommitted changes; when it cannot be removed, writes why it was
/// kept.
fn remove_worktree(repo: &Path, p: &Path, out: &mut Sweep) -> Res<()> {
    let st = git(p, &["status", "--porcelain"])?;
    let force = format!(
        "check its contents, then git -C {} worktree remove --force {}",
        repo.display(),
        p.display()
    );
    if !st.ok() {
        out.kept.push((
            p.to_path_buf(),
            format!("git status failed ({}). {force}", st.why()),
        ));
        return Ok(());
    }
    if !st.stdout.trim().is_empty() {
        out.kept.push((
            p.to_path_buf(),
            format!(
                "has uncommitted changes: {}. {force}",
                first_lines(&st.stdout, 3)
            ),
        ));
        return Ok(());
    }
    let rm = git(repo, &["worktree", "remove", &p.display().to_string()])?;
    if rm.ok() {
        out.worktrees.push(p.to_path_buf());
    } else {
        out.kept.push((
            p.to_path_buf(),
            format!("git worktree remove failed ({}). {force}", rm.why()),
        ));
    }
    Ok(())
}

/// Bytes to MB (rounded).
pub fn mb(bytes: u64) -> u64 {
    (bytes + 512 * 1024) / (1024 * 1024)
}

/// What was removed from one workspace ([`sweep_build_dirs`]).
#[derive(Debug, Clone, Default)]
pub struct Swept {
    /// the number and size of the removed folders (bytes on disk)
    pub dirs: usize,
    pub bytes: u64,
    /// what was not or could not be removed (note lines)
    pub notes: Vec<String>,
}

impl Swept {
    /// The line shown by merge.
    pub fn line(&self) -> String {
        let mb = mb(self.bytes);
        let mut v = format!(
            "Cleanup: removed {} build output dirs in the task workspace (about {mb} MB)",
            self.dirs
        );
        for n in &self.notes {
            v.push_str(&format!(". Note: {n}"));
        }
        v
    }
}

/// Removes `names` (sweep_dirs) inside the workspace `dir` (a folder right under `base`, the normalized workspace root).
/// [`sweep_target`] decides what may be removed, and a target that holds a cargo lock stays ([`cargo_lock_held`]). Used
/// by finish and merge.
pub fn sweep_build_dirs(dir: &Path, base: &Path, names: &[String]) -> Swept {
    let mut out = Swept::default();
    for name in names {
        let Some(t) = sweep_target(dir, base, name) else {
            continue;
        };
        if let Some(lock) = cargo_lock_held(&t) {
            out.notes.push(format!(
                "kept {name} {}: cargo is using it (lock {})",
                t.display(),
                lock.display()
            ));
            continue;
        }
        let bytes = disk_bytes(&t);
        match std::fs::remove_dir_all(&t) {
            Ok(()) => {
                out.dirs += 1;
                out.bytes += bytes;
            }
            Err(e) => out
                .notes
                .push(format!("cannot remove {name} {} ({e})", t.display())),
        }
    }
    out
}

/// The names of the closed jobs (done, held; [`crate::lifecycle::CLOSED_STATES`]), in name order.
fn closed_jobs(l: &mut Ledger) -> Res<Vec<String>> {
    let states = crate::lifecycle::sql_list(crate::lifecycle::CLOSED_STATES);
    l.read(|tx| {
        let mut st = tx.prepare(&format!(
            "SELECT name FROM jobs WHERE state IN ({states}) ORDER BY name"
        ))?;
        let v = st
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(v)
    })
}

/// The normalized root of the job's workspace (`jobs/<job>/wt`) and each folder right under it (in name order). None when
/// the workspace is missing or not a folder (links included).
fn workspace_dirs(root: &Path, job: &str) -> Option<(PathBuf, Vec<PathBuf>)> {
    let base = crate::workers::wt_dir(root, job);
    if !std::fs::symlink_metadata(&base).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    let canon = std::fs::canonicalize(&base).ok()?;
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&base)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect();
    dirs.sort();
    Some((canon, dirs))
}

/// What `bnt cleanup --sweep-done` removed from one job.
#[derive(Debug, Clone)]
pub struct SweptJob {
    pub job: String,
    pub swept: Swept,
}

/// `bnt cleanup --sweep-done` (banto): runs [`sweep_build_dirs`] on each worktree right under the workspaces of closed
/// jobs (done, held); the names removed are sweep_dirs, and ones holding a cargo lock or a target without the mark stay.
/// Workspaces of running jobs, the worktrees themselves, the ledger and reports are not touched. It returns only the jobs
/// where something was removed or noted, and writes one events note (op [`names::OP_SWEEP_DONE`]); this command exists to
/// free space, so it writes without the free-space gate.
pub fn sweep_done(l: &mut Ledger, env: &Env, ctx: &Ctx) -> Res<Vec<SweptJob>> {
    ctx.require_role(
        &[crate::context::RoleKind::Banto],
        &format!("{BIN} cleanup --sweep-done"),
    )?;
    let names = Config::load(env).sweep_dirs(env);
    let mut out = Vec::new();
    for job in closed_jobs(l)? {
        let Some((canon, dirs)) = workspace_dirs(&l.root, &job) else {
            continue;
        };
        let mut sw = Swept::default();
        for d in &dirs {
            let s = sweep_build_dirs(d, &canon, &names);
            sw.dirs += s.dirs;
            sw.bytes += s.bytes;
            sw.notes.extend(s.notes);
        }
        if sw.dirs > 0 || !sw.notes.is_empty() {
            out.push(SweptJob { job, swept: sw });
        }
    }
    let jobs: Vec<Value> = out
        .iter()
        .map(|r| json!({"job": r.job, "dirs": r.swept.dirs, "bytes": r.swept.bytes}))
        .collect();
    let dirs: usize = out.iter().map(|r| r.swept.dirs).sum();
    let bytes: u64 = out.iter().map(|r| r.swept.bytes).sum();
    let guard = l.space_guard;
    l.space_guard = false;
    let w = l.write(|tx| {
        message::event(
            tx,
            None,
            "banto",
            "note",
            &json!({"op": names::OP_SWEEP_DONE, "jobs": jobs, "dirs": dirs, "bytes": bytes}),
        )
    });
    l.space_guard = guard;
    w?;
    Ok(out)
}

/// How much `bnt cleanup --sweep-done` can remove (bytes on disk; reads only). It counts only the targets of the
/// sweep_dirs of each worktree in the workspaces of closed jobs (those [`sweep_target`] lets through), including ones
/// that hold a cargo lock (an estimate).
pub fn sweep_done_bytes(l: &mut Ledger, env: &Env) -> Res<u64> {
    let names = Config::load(env).sweep_dirs(env);
    let mut n = 0;
    for job in closed_jobs(l)? {
        let Some((canon, dirs)) = workspace_dirs(&l.root, &job) else {
            continue;
        };
        for d in &dirs {
            for name in &names {
                if let Some(t) = sweep_target(d, &canon, name) {
                    n += disk_bytes(&t);
                }
            }
        }
    }
    Ok(n)
}

/// Tries the cargo locks ([`names::CARGO_LOCK_FILES`]) under `t` (two levels; links not followed) with
/// `flock(LOCK_EX | LOCK_NB)` and returns the path of one it cannot take (cargo is building or running). Locks it took are
/// let go at once.
fn cargo_lock_held(t: &Path) -> Option<PathBuf> {
    use std::os::fd::AsRawFd as _;
    let subdirs = |d: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(d)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .map(|e| e.path())
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut dirs = vec![t.to_path_buf()];
    for d in subdirs(t) {
        dirs.extend(subdirs(&d));
        dirs.push(d);
    }
    for d in dirs {
        for n in names::CARGO_LOCK_FILES {
            let p = d.join(n);
            if !std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()) {
                continue;
            }
            let Ok(f) = std::fs::File::open(&p) else {
                continue;
            };
            // SAFETY: it only runs flock on the fd while f is open; closing lets it go
            let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                return Some(p);
            }
        }
    }
    None
}

/// Whether `dir/<name>` is a folder that may be removed. `name` is a relative path inside the workspace (for example
/// `target`, `sdk-host/node_modules`). None for an empty name, an absolute path, one with `.` or `..`, one with a link on
/// the way or at the end, and one that leaves the workspace (`dir` right under `base`). When the last name is `target`,
/// only with cargo's mark (CACHEDIR.TAG); other names are removed without a mark.
pub fn sweep_target(dir: &Path, base: &Path, name: &str) -> Option<PathBuf> {
    let rel = Path::new(name);
    if name.is_empty()
        || !rel
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    let cdir = std::fs::canonicalize(dir).ok()?;
    if cdir.parent() != Some(base) {
        return None;
    }
    // a folder with no link on the way or at the end
    let mut t = dir.to_path_buf();
    for c in rel.components() {
        t.push(c);
        if !std::fs::symlink_metadata(&t).is_ok_and(|m| m.is_dir()) {
            return None;
        }
    }
    if std::fs::canonicalize(&t).ok()? != cdir.join(rel) {
        return None;
    }
    if rel.file_name() != Some(std::ffi::OsStr::new(CARGO_TARGET)) {
        return Some(t);
    }
    let tag = std::fs::symlink_metadata(t.join(CACHEDIR_TAG))
        .ok()
        .filter(|m| m.is_file())
        .and_then(|_| std::fs::read_to_string(t.join(CACHEDIR_TAG)).ok())?;
    tag.starts_with(CACHEDIR_SIGNATURE).then_some(t)
}

/// The size of a folder on disk (links not followed; what cannot be read is not counted).
pub fn disk_bytes(p: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt as _;
    let Ok(m) = std::fs::symlink_metadata(p) else {
        return 0;
    };
    let mut n = m.blocks() * 512;
    if m.is_dir()
        && let Ok(rd) = std::fs::read_dir(p)
    {
        for e in rd.flatten() {
            n += disk_bytes(&e.path());
        }
    }
    n
}

// ---------------------------------------------------------------- pr create

/// jobs.pr_head (the head auto-merge was turned on with; NULL after it was turned off).
pub fn pr_head(conn: &Connection, job: &str) -> Res<Option<String>> {
    Ok(conn.query_row(
        "SELECT pr_head FROM jobs WHERE name=?1",
        params![job],
        |r| r.get(0),
    )?)
}

/// Writes the auto-merge record of a job and its automerge event in one place: `pr_head` is the head that auto-merge (or
/// the serial wait) waits on, None when nothing waits. Every write of `pr_head` goes through here.
pub fn put_pr_head(
    conn: &Connection,
    job: &str,
    head: Option<&str>,
    data: &serde_json::Value,
) -> Res<()> {
    conn.execute(
        "UPDATE jobs SET pr_head=?2 WHERE name=?1",
        params![job, head],
    )?;
    message::event(conn, Some(job), "lead", EV_AUTOMERGE, data)?;
    Ok(())
}

/// When the PR of the auto-merge record (pr_head) is closed ([`PrState::is_closed`]), clears pr_head, writes the automerge
/// op=stale (PR number, state, via) in events and returns true. For an open PR or a record without a PR it does nothing
/// and returns false. A gh failure is exit 13 (shared by `pr create` and `automerge disable`; sync does not use it).
pub fn forget_if_closed(
    l: &mut Ledger,
    gh: &Path,
    cwd: &Path,
    r: &JobFull,
    via: &str,
) -> Res<bool> {
    if r.pr_url.is_none() {
        return Ok(false);
    }
    let (_, n) = pr_of(r)?;
    let state = pr_view(gh, cwd, n)?.state;
    forget_stale(l, &r.name, n, &state, via)
}

/// When the state read is closed, clears pr_head, writes op=stale and returns true (the write side of
/// [`forget_if_closed`]).
pub fn forget_stale(l: &mut Ledger, job: &str, n: u64, state: &PrState, via: &str) -> Res<bool> {
    if !state.is_closed() {
        return Ok(false);
    }
    l.write(|tx| {
        let was = pr_head(tx, job)?;
        put_pr_head(tx, job, None, &stale(n, state, was.as_deref(), via))?;
        Ok(())
    })?;
    Ok(true)
}

fn stale(n: u64, state: &PrState, head: Option<&str>, via: &str) -> Value {
    json!({"op": "stale", "pr": n, "state": state, "head": head, "via": via})
}

/// Keeps in the ledger that PR `n` of a done job was closed without a merge (op=stale, as [`forget_stale`] writes it).
/// pr_head stays: a reopened job goes on from it as before.
pub fn note_closed(conn: &Connection, job: &str, n: u64, head: Option<&str>) -> Res<()> {
    let data = stale(n, &PrState::Closed, head, names::HOOK_HELD_PR);
    message::event(conn, Some(job), "lead", EV_AUTOMERGE, &data)?;
    Ok(())
}

/// The PR number (`/pull/<number>` of the URL).
pub fn pr_number(url: &str) -> Option<u64> {
    url.trim_end_matches('/')
        .rsplit_once("/pull/")
        .and_then(|(_, n)| n.parse().ok())
}

/// The `<owner>/<repo>` of a PR URL (`https://github.com/o/r/pull/12` → `o/r`); None when it has no `/pull/`.
pub fn pr_repo(url: &str) -> Option<&str> {
    let (head, _) = url.rsplit_once("/pull/")?;
    let mut parts = head.rsplitn(3, '/');
    let repo = parts.next()?;
    let owner = parts.next()?;
    parts.next()?;
    Some(&head[head.len() - repo.len() - owner.len() - 1..])
}

#[derive(Debug, Clone)]
pub struct PrOut {
    pub url: String,
    pub created: bool,
    pub head: String,
    pub info: Option<i64>,
}

/// `bnt pr create --title T --file F` (lead).
pub fn pr_create(l: &mut Ledger, env: &Env, ctx: &Ctx, title: &str, file: &Path) -> Res<PrOut> {
    ctx.require_role(
        &[crate::context::RoleKind::Lead],
        &format!("{BIN} pr create"),
    )?;
    let job = ctx.job_name()?.to_string();
    let r = l.read(|tx| records::must_job_full(tx, &job))?;
    let (_, int) = git_target(&r)?;
    let cfg = Config::load(env);
    let refused = l.read(|tx| {
        Ok(Asks::read(tx, &cfg, Some(&job))?.has(ASK_PR)
            && crate::approval::approval(tx, &job, "pr")?.is_none())
    })?;
    if refused {
        return Err(approval_fail("pr", ASK_PR, "creating a PR"));
    }
    // refuse before calling gh (as a gh failure it would show the guidance for authentication, which misses the point)
    if !file.exists() {
        return Err(Fail::usage(
            format!("no body file: {}", file.display()),
            "write the PR body to a file and pass it with --file <path>",
        ));
    }
    if let Err(e) = std::fs::File::open(file).and_then(|f| {
        if f.metadata()?.is_file() {
            Ok(())
        } else {
            Err(std::io::Error::other("not a file"))
        }
    }) {
        return Err(Fail::usage(
            format!("cannot read the body file: {} ({e})", file.display()),
            "write the PR body to a regular, readable file and pass it with --file <path>",
        ));
    }
    let iwt = integration_wt(&l.root, &r, false)?;
    let head = git_ok(&iwt, &["rev-parse", "HEAD"], "rev-parse")?
        .stdout
        .trim()
        .to_string();
    let gh = gh_bin(env)?;
    // after auto-merge was turned on, no push (it would change the approved head). But when the PR of the record is closed
    // (MERGED, CLOSED), the record is stale: clear it and go on (even with the same head, a record of a closed PR would
    // mislead the wait for the new PR)
    let mut pr_head = l.read(|tx| pr_head(tx, &job))?;
    if pr_head.is_some() && forget_if_closed(l, &gh, &iwt, &r, "pr-create")? {
        pr_head = None;
    }
    if let Some(ph) = pr_head.as_deref()
        && !same_sha(ph, &head)
    {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "auto-merge is enabled at head {}. Pushing the current head {} would change what was approved",
                short(ph),
                short(&head)
            ),
            format!(
                "disable it with ~/{} automerge disable and ask the banto again for merge approval first",
                names::BIN_LINK_REL
            ),
        ));
    }
    // no force: when the remote moved ahead this fails (fetch and take it in)
    let push = git(&iwt, &["push", "-u", crate::sync::REMOTE, &int])?;
    if !push.ok() {
        return Err(Fail::new(
            Code::External,
            format!("git push failed: {}", push.why()),
            "if the remote has moved ahead, fetch and merge in from the integration worktree, pass verify, then run it again (no force push)",
        ));
    }
    // when a PR of this branch is already open, do not make one
    let existing = run_ext(
        &gh,
        &["pr", "view", &int, "--json", "url,state"],
        &iwt,
        gh_timeout(),
    )?;
    let open_url = existing
        .ok()
        .then(|| serde_json::from_str::<Value>(existing.stdout.trim()).ok())
        .flatten()
        .filter(|v| v.get("state").and_then(Value::as_str) == Some("OPEN"))
        .and_then(|v| v.get("url").and_then(Value::as_str).map(str::to_string));
    let (url, created) = match open_url {
        Some(u) => (u, false),
        None => {
            let base = r
                .base
                .as_deref()
                .unwrap_or(crate::limits::BASE_DEFAULT)
                .to_string();
            let f = file.display().to_string();
            let c = gh_ok(
                &gh,
                &[
                    "pr",
                    "create",
                    "--base",
                    &base,
                    "--head",
                    &int,
                    "--title",
                    title,
                    "--body-file",
                    &f,
                ],
                &iwt,
                "pr create",
            )?;
            let u = c
                .stdout
                .lines()
                .map(str::trim)
                .rfind(|x| x.starts_with("http"))
                .ok_or_else(|| {
                    Fail::new(
                        Code::External,
                        "no URL in the gh pr create output",
                        format!("check the PR with gh pr view {int}; if it exists, run the same command again"),
                    )
                })?
                .to_string();
            (u, true)
        }
    };
    let info = l.write(|tx| {
        let prev: Option<String> =
            tx.query_row("SELECT pr_url FROM jobs WHERE name=?1", params![job], |x| {
                x.get(0)
            })?;
        tx.execute("UPDATE jobs SET pr_url=?2 WHERE name=?1", params![job, url])?;
        pr_event(tx, &job, &url, &head, created, None, None)?;
        if prev.as_deref() == Some(url.as_str()) {
            return Ok(None);
        }
        let body = format!("PR: {url}\n{title} (head {})", short(&head));
        // the role was checked at the start (lead)
        let p = message::post_as_lead(tx, &job, crate::message::MessageKind::Info, &body)?;
        Ok(Some(p.posted.id()))
    })?;
    Ok(PrOut {
        url,
        created,
        head,
        info,
    })
}

/// Writes the head of the pushed PR in events (`ev=pr`; automerge enable reads the approved head from it). Called by
/// `bnt pr create` and `bnt sync` (`via` sync).
pub fn pr_event(
    tx: &Connection,
    job: &str,
    url: &str,
    head: &str,
    created: bool,
    via: Option<&str>,
    extra: Option<Value>,
) -> Res<i64> {
    let mut data = json!({"url": url, "head": head, "created": created});
    if let Some(v) = via {
        data["via"] = json!(v);
    }
    if let Some(Value::Object(m)) = extra {
        for (k, v) in m {
            data[k] = v;
        }
    }
    message::event(tx, Some(job), "lead", EV_PR, &data)
}

// ---------------------------------------------------------------- automerge

/// The merge methods.
pub const METHODS: &[(&str, &str)] = &[
    ("merge", "allow_merge_commit"),
    ("squash", "allow_squash_merge"),
    ("rebase", "allow_rebase_merge"),
];

/// The result of the check before.
#[derive(Debug, Clone)]
pub struct Precheck {
    pub repo: String,
    pub method: String,
    /// how bnt picked the method when it did (None with --method, or when only one method is allowed)
    pub how: Option<String>,
}

/// The default method (when the recent PRs do not decide it; the main of this repository has the merge commit form).
pub const DEFAULT_METHOD: &str = "merge";

/// How to pick when several methods are allowed and there is no --method: follow the method of the most recently merged
/// PR, else the default (the first allowed one when merge is not allowed). A gh failure does not stop it (it writes the
/// reason in how and falls back to the default).
fn pick_method(
    gh: &Path,
    cwd: &Path,
    repo: &str,
    base: &str,
    allowed: &[&str],
) -> (String, String) {
    let fallback = |why: String| {
        let m = if allowed.contains(&DEFAULT_METHOD) {
            DEFAULT_METHOD
        } else {
            allowed[0]
        };
        (m.to_string(), format!("default ({why})"))
    };
    match last_merged_method(gh, cwd, repo, base) {
        Ok((m, n)) if allowed.contains(&m) => {
            (m.to_string(), format!("matched the last merged PR #{n}"))
        }
        Ok((m, n)) => fallback(format!(
            "method {m} of the last merged PR #{n} is not allowed now"
        )),
        Err(why) => fallback(why),
    }
}

/// The method and number of the PR most recently merged into the base: merge when the merge commit has two parents,
/// squash when it has one and the title ends with `(#number)`, else rebase (GitHub does not return a PR's merge method,
/// so it is read from the shape).
fn last_merged_method(
    gh: &Path,
    cwd: &Path,
    repo: &str,
    base: &str,
) -> Result<(&'static str, u64), String> {
    let o = run_ext(
        gh,
        &[
            "pr",
            "list",
            "--state",
            "merged",
            "--base",
            base,
            "--limit",
            "1",
            "--json",
            "number,mergeCommit",
        ],
        cwd,
        gh_timeout(),
    )
    .map_err(|e| format!("gh pr list does not run: {}", e.msg))?;
    if !o.ok() {
        return Err("gh pr list --state merged failed".into());
    }
    let v: Value =
        serde_json::from_str(&o.stdout).map_err(|_| "gh pr list output is not JSON".to_string())?;
    let Some(pr) = v.as_array().and_then(|a| a.first()) else {
        return Err(format!("no PR merged into {base}"));
    };
    let n = pr.get("number").and_then(Value::as_u64).unwrap_or(0);
    let oid = pr
        .pointer("/mergeCommit/oid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric()))
        .ok_or_else(|| format!("cannot read the merge commit of PR #{n}"))?;
    let c = run_ext(
        gh,
        &["api", &format!("repos/{repo}/commits/{oid}")],
        cwd,
        gh_timeout(),
    )
    .map_err(|e| format!("gh api does not run: {}", e.msg))?;
    if !c.ok() {
        return Err(format!(
            "cannot read the merge commit of PR #{n} with gh api"
        ));
    }
    let cv: Value = serde_json::from_str(&c.stdout)
        .map_err(|_| "gh api commits output is not JSON".to_string())?;
    let parents = cv
        .get("parents")
        .and_then(Value::as_array)
        .map(Vec::len)
        .ok_or_else(|| format!("cannot read the parents of the merge commit of PR #{n}"))?;
    let title = cv
        .pointer("/commit/message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("")
        .trim_end();
    let m = if parents >= 2 {
        "merge"
    } else if title.ends_with(&format!("(#{n})")) {
        "squash"
    } else {
        "rebase"
    };
    Ok((m, n))
}

fn not_enabled(why: impl Into<String>) -> Fail {
    Fail::new(
        Code::Guard,
        format!("not enabling auto-merge: {}", why.into()),
        format!(
            "the user merges by hand. Reply with {BIN} finish hold --result success and say so in the body (the user merges by hand)"
        ),
    )
}

/// The merge path ([`probe`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// the repo allows auto-merge: `gh pr merge --auto` (GitHub merges when its rules let it; gh merges at once a PR that
    /// GitHub already shows mergeable)
    Auto,
    /// the repo does not allow auto-merge: bnt merges once GitHub shows the PR mergeable ([`PrView::change_in`] with
    /// [`Watch::Serial`]), at the approved head
    Serial,
}

/// The mode value in events for the serial path.
pub const SERIAL: &str = "serial";

/// The mergeStateStatus values with which GitHub shows the PR can merge now (the serial path merges; gh also takes
/// these as mergeable at once).
pub const MERGEABLE_NOW: &[&str] = &["CLEAN", "HAS_HOOKS", "UNSTABLE"];

/// The result of looking at the repo ([`probe`]).
#[derive(Debug, Clone)]
pub struct Probe {
    pub pc: Precheck,
    pub way: Way,
    pub visibility: Visibility,
    /// one line with what it saw and the path it chose
    pub line: String,
}

/// Decides the path from the repo (allow_auto_merge, allowed methods): [`Way::Auto`] when auto-merge is allowed,
/// [`Way::Serial`] when not. bnt reads no branch protection or ruleset: whether the PR may merge is GitHub's to decide.
/// exit 5 or 13 when the repo or the methods cannot be read.
pub fn probe(gh: &Path, cwd: &Path, base: &str, method: Option<&str>) -> Res<Probe> {
    let v = gh_json(
        &gh_ok(
            gh,
            &["repo", "view", "--json", "nameWithOwner"],
            cwd,
            "repo view",
        )?,
        "repo view",
    )?;
    let repo = v
        .get("nameWithOwner")
        .and_then(Value::as_str)
        .filter(|s| s.contains('/'))
        .ok_or_else(|| not_enabled("cannot read the repo name (owner/repo)"))?
        .to_string();
    // `gh repo view --json autoMergeAllowed` fails on the missing field, so read the REST value
    let rv = gh_json(
        &gh_ok(gh, &["api", &format!("repos/{repo}")], cwd, "api repos")?,
        "api repos",
    )?;
    let allow = rv.get("allow_auto_merge").and_then(Value::as_bool) == Some(true);
    let allowed: Vec<&str> = METHODS
        .iter()
        .filter(|(_, k)| rv.get(*k).and_then(Value::as_bool) == Some(true))
        .map(|(m, _)| *m)
        .collect();
    let mut how = None;
    let method = match method {
        Some(m) if allowed.contains(&m) => m.to_string(),
        Some(m) => {
            return Err(not_enabled(format!(
                "method {m} is not allowed in {repo} (allowed: {})",
                if allowed.is_empty() {
                    "none".to_string()
                } else {
                    allowed.join(", ")
                }
            )));
        }
        None => match allowed.as_slice() {
            [m] => m.to_string(),
            [] => return Err(not_enabled(format!("{repo} allows no merge method"))),
            many => {
                let (m, h) = pick_method(gh, cwd, &repo, base, many);
                how = Some(h);
                m
            }
        },
    };
    let (way, line) = if allow {
        (
            Way::Auto,
            "Merge way: auto-merge (allow_auto_merge=true)".to_string(),
        )
    } else {
        (
            Way::Serial,
            format!(
                "Merge way: serial (allow_auto_merge=false). {BIN} merges the approved head when GitHub shows the PR mergeable (mergeStateStatus {})",
                MERGEABLE_NOW.join(", ")
            ),
        )
    };
    Ok(Probe {
        pc: Precheck { repo, method, how },
        way,
        visibility: visibility_of(&rv),
        line,
    })
}

/// Who can see and write the repo, from the answer of `gh api repos/<owner>/<repo>`: private, and owned by the gh user (in
/// a repo of a person, only the owner has the admin right). Anything missing counts as not private.
fn visibility_of(repo: &Value) -> Visibility {
    let is = |p: &str| repo.pointer(p).and_then(Value::as_bool) == Some(true);
    let person = repo.pointer("/owner/type").and_then(Value::as_str) == Some("User");
    if is("/private") && person && is("/permissions/admin") {
        Visibility::OwnPrivate
    } else {
        Visibility::Other
    }
}

/// [`Probe::visibility`] as the last `bnt automerge enable` read it when the approval hung on it ([`own_private_mark`]),
/// for the places that do not ask GitHub about the repo.
pub fn known_visibility(conn: &Connection, job: &str) -> Res<Visibility> {
    let private: Option<bool> = conn
        .query_row(
            "SELECT json_extract(data, '$.own_private') FROM events WHERE job=?1 AND ev=?2
               AND json_extract(data, '$.op')='enable' ORDER BY seq DESC LIMIT 1",
            params![job, EV_AUTOMERGE],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(if private == Some(true) {
        Visibility::OwnPrivate
    } else {
        Visibility::Other
    })
}

/// Writes in the data of an enable event that the repo is the user's own private one ([`known_visibility`]).
fn own_private_mark(data: &mut Value, own_private: bool) {
    if own_private {
        data["own_private"] = json!(true);
    }
}

/// The check before (allow_auto_merge, exactly one method). exit 5 when it is not the auto-merge path (only places that
/// turn auto-merge on use it, such as the re-entry of sync).
pub fn precheck(gh: &Path, cwd: &Path, base: &str, method: Option<&str>) -> Res<Precheck> {
    let p = probe(gh, cwd, base, method)?;
    if p.way != Way::Auto {
        return Err(not_enabled(p.line));
    }
    Ok(p.pc)
}

#[derive(Debug, Clone)]
pub struct AutoOut {
    pub number: u64,
    pub head: String,
    pub method: String,
    /// how bnt picked the method when it did
    pub how: Option<String>,
    /// the chosen path (auto-merge or serial)
    pub way: Way,
    /// one line with what it saw and the path it chose ([`Probe::line`])
    pub line: String,
    /// merged now on the serial path
    pub merged: bool,
    /// what the serial path waits for: what GitHub shows (mergeStateStatus, or the change it read); empty when merged
    pub waiting: String,
}

fn pr_of(r: &JobFull) -> Res<(String, u64)> {
    let url = r.pr_url.clone().ok_or_else(|| {
        Fail::new(
            Code::Guard,
            format!("job {} has no PR", r.name),
            format!("first {BIN} pr create"),
        )
    })?;
    let n = pr_number(&url)
        .ok_or_else(|| Fail::internal(format!("bad jobs.pr_url (no /pull/<number>): {url}")))?;
    Ok((url, n))
}

/// The op of the events note: reviews and comments that wait --pr told (the PR number and the list of IDs).
pub const OP_PR_SEEN: &str = "pr-seen";
/// The op of the events note: back to wait --pr after it told (closes the "read" step of next).
pub const OP_PR_ACK: &str = "pr-ack";

/// The count per kind (in the order of [`FEEDBACK_KINDS`]; kinds with 0 are left out).
pub fn feedback_counts<'a>(kinds: impl IntoIterator<Item = &'a str>) -> Vec<(String, usize)> {
    let kinds: Vec<&str> = kinds.into_iter().collect();
    FEEDBACK_KINDS
        .iter()
        .filter_map(|k| {
            let n = kinds.iter().filter(|x| *x == k).count();
            (n > 0).then(|| (k.to_string(), n))
        })
        .collect()
}

/// "K new reviews and comments (MEMBER a, bot b)".
pub fn feedback_phrase(counts: &[(String, usize)]) -> String {
    let total: usize = counts.iter().map(|(_, n)| n).sum();
    let parts: Vec<String> = counts.iter().map(|(k, n)| format!("{k} {n}")).collect();
    format!("new reviews and comments: {total} ({})", parts.join(", "))
}

impl PrView {
    /// Whether GitHub shows an open PR mergeable now ([`MERGEABLE_NOW`]): no required check failed, and none read before
    /// for this head is missing now ([`mark_missing`]; GitHub shows CLEAN for a moment after a rerun of one).
    fn mergeable_now(&self) -> bool {
        self.state == PrState::Open
            && MERGEABLE_NOW.contains(&self.merge_state.as_str())
            && self.required_failed.is_empty()
            && self.required_missing.is_empty()
    }

    /// Whether only GitHub's own merge is missing: auto-merge is on and the PR is mergeable now. [`PrView::change_in`]
    /// gives no change for it (one read cannot tell a stall); the held-PR watch counts how long it lasts
    /// (`heldpr::STALLED`).
    pub fn ready_on_auto(&self, w: &Watch) -> bool {
        match w {
            Watch::Auto => self.auto_merge == Some(true) && self.mergeable_now(),
            Watch::Off | Watch::Serial => false,
        }
    }

    /// The one judgment of a PR wait (`bnt wait --pr`, the merge-wait of `bnt next`, the held-PR wake and the serial
    /// merge): a change the lead acts on for the way of waiting `w`, or None (keep waiting). It uses only what GitHub
    /// shows; bnt keeps no rules of its own about checks, reviews or being up to date. Order: merged or closed →
    /// conflict (DIRTY) → behind (BEHIND) → a failed or cancelled required check ([`PrView::required_failed`]) → on
    /// auto-merge, auto-merge off (autoMergeRequest null on an open PR; a merged PR keeps it, so after merged); on a
    /// serial wait, [`PrChange::Ready`] when the PR is mergeable now ([`PrView::mergeable_now`]).
    /// Anything else (BLOCKED, UNKNOWN, CLEAN on auto-merge, a failed check that is not required) is no change. New reviews and comments need
    /// the ledger (pr-seen), so the caller looks at them with [`PrView::new_feedback`].
    pub fn change_in(&self, w: &Watch) -> Option<PrChange> {
        match self.state {
            PrState::Merged => return Some(PrChange::Merged),
            PrState::Closed => return Some(PrChange::Closed),
            PrState::Open | PrState::Other(_) => {}
        }
        match self.merge_state.as_str() {
            "DIRTY" => return Some(PrChange::Dirty),
            "BEHIND" => return Some(PrChange::Behind),
            _ => {}
        }
        if !self.required_failed.is_empty() {
            return Some(PrChange::ChecksFailed(self.required_failed.clone()));
        }
        let open = self.state == PrState::Open;
        match w {
            Watch::Auto if open && self.auto_merge == Some(false) => Some(PrChange::AutoOff),
            Watch::Serial if self.mergeable_now() => Some(PrChange::Ready),
            Watch::Off | Watch::Auto | Watch::Serial => None,
        }
    }
}

/// A change of the PR ([`PrView::change_in`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrChange {
    Merged,
    Closed,
    /// behind the base (BEHIND)
    Behind,
    /// conflicts with the base (DIRTY)
    Dirty,
    /// required checks failed or were cancelled (names and buckets)
    ChecksFailed(Vec<String>),
    /// auto-merge was turned off: autoMergeRequest is null while pr_head is set, or pr_head was cleared during a wait
    /// (`wait::pr_came`, also a serial wait)
    AutoOff,
    /// new reviews and comments (the PR number and the counts per kind, [`feedback_counts`])
    Feedback(u64, Vec<(String, usize)>),
    /// GitHub shows the PR of a serial wait mergeable now (bnt automerge enable merges)
    Ready,
}

/// How the PR is waited for (the ledger's pr_head and the last automerge events; [`watch_of`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Watch {
    /// neither auto-merge nor a serial wait is on
    Off,
    /// auto-merge is on
    Auto,
    /// a serial merge wait
    Serial,
}

/// How the job's PR is waited for: Off without pr_head; with it, Serial when the mode of the last automerge enable or
/// carry is serial.
pub fn watch_of(conn: &Connection, job: &str) -> Res<Watch> {
    if pr_head(conn, job)?.is_none() {
        return Ok(Watch::Off);
    }
    let mode: Option<String> = conn
        .query_row(
            "SELECT json_extract(data, '$.mode') FROM events WHERE job=?1 AND ev=?2
               AND json_extract(data, '$.op') IN ('enable', 'carry')
             ORDER BY seq DESC LIMIT 1",
            params![job, EV_AUTOMERGE],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(if mode.as_deref() == Some(SERIAL) {
        Watch::Serial
    } else {
        Watch::Auto
    })
}

impl PrChange {
    /// A one-line description (for example "the PR is behind main (BEHIND)").
    pub fn line(&self, base: &str) -> String {
        match self {
            PrChange::Merged => "the PR was merged (MERGED)".into(),
            PrChange::Closed => "the PR was closed without merging (CLOSED)".into(),
            PrChange::Behind => format!("the PR is behind {base} (BEHIND)"),
            PrChange::Dirty => format!("the PR conflicts with {base} (DIRTY)"),
            PrChange::ChecksFailed(v) => format!("PR required checks failed: {}", v.join(", ")),
            PrChange::AutoOff => "PR auto-merge was turned off".into(),
            PrChange::Ready => "GitHub shows the PR of the serial merge mergeable".into(),
            PrChange::Feedback(n, c) => format!(
                "PR #{n} has {}. To fix, {BIN} post rework <task> --from-pr",
                feedback_phrase(c)
            ),
        }
    }
}

/// The events notes (op) of the job whose PR number is `n` (seq and content, oldest first).
fn pr_notes(conn: &Connection, job: &str, op: &str, n: u64) -> Res<Vec<(i64, Value)>> {
    let mut st = conn.prepare(
        "SELECT seq, data FROM events WHERE job=?1 AND ev='note'
           AND json_extract(data, '$.op')=?2 AND json_extract(data, '$.pr')=?3 ORDER BY seq",
    )?;
    let rows = st
        .query_map(params![job, op, n.cast_signed()], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(seq, d)| serde_json::from_str(&d).ok().map(|v| (seq, v)))
        .collect())
}

/// The op of the events note: the names of the required checks read for a PR head (only names not noted before).
pub const OP_CHECKS_SEEN: &str = "checks-seen";

/// Sets [`PrView::required_missing`]: the required checks noted for this PR head ([`OP_CHECKS_SEEN`]) that GitHub does
/// not report now. Returns the names read now and not noted yet. A new head starts with none noted.
pub fn mark_missing(conn: &Connection, job: &str, v: &mut PrView) -> Res<Vec<String>> {
    let Some(head) = v.head.clone() else {
        return Ok(Vec::new());
    };
    let mut seen = BTreeSet::new();
    for (_, d) in pr_notes(conn, job, OP_CHECKS_SEEN, v.number)? {
        if d.get("head").and_then(Value::as_str) != Some(head.as_str()) {
            continue;
        }
        if let Some(a) = d.get("names").and_then(Value::as_array) {
            seen.extend(a.iter().filter_map(Value::as_str).map(str::to_string));
        }
    }
    v.required_missing = seen.difference(&v.required_names).cloned().collect();
    Ok(v.required_names.difference(&seen).cloned().collect())
}

/// [`mark_missing`], then notes the names read for the first time at this head.
pub fn note_checks(l: &mut Ledger, job: &str, v: &mut PrView) -> Res<()> {
    let new = l.read(|tx| mark_missing(tx, job, v))?;
    if new.is_empty() {
        return Ok(());
    }
    let (n, head) = (v.number, v.head.clone());
    l.write_quiet(|tx| {
        message::event(
            tx,
            Some(job),
            "lead",
            "note",
            &json!({"op": OP_CHECKS_SEEN, "pr": n, "head": head, "names": new}),
        )
        .map(|_| ())
    })
}

/// "required checks read before at this head are not reported now: <names>" (empty when none is missing).
pub fn missing_line(v: &PrView) -> Option<String> {
    (!v.required_missing.is_empty()).then(|| {
        let names: Vec<String> = v
            .required_missing
            .iter()
            .map(|n| crate::external::inline(n))
            .collect();
        format!(
            "required checks read before at this head are not reported now (not read yet): {}",
            names.join(", ")
        )
    })
}

/// "Merged head <short> differs from the approved head <short>" when the head of a merged PR is not the approved one
/// (`jobs.pr_head`). GitHub keeps auto-merge on through a push by a writer and merges the new head; bnt only tells it.
pub fn merged_head_line(merged: Option<&str>, approved: Option<&str>) -> Option<String> {
    match (merged, approved) {
        (Some(m), Some(a)) if !same_sha(m, a) => Some(format!(
            "Merged head {} differs from the approved head {}",
            short(m),
            short(a)
        )),
        _ => None,
    }
}

/// The IDs told (the union of the ids of pr-seen).
pub fn pr_seen_ids(conn: &Connection, job: &str, n: u64) -> Res<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for (_, v) in pr_notes(conn, job, OP_PR_SEEN, n)? {
        if let Some(a) = v.get("ids").and_then(Value::as_array) {
            out.extend(a.iter().filter_map(Value::as_str).map(str::to_string));
        }
    }
    Ok(out)
}

/// The last pr-seen that has not gone back to wait --pr yet (no pr-ack after it).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrTold {
    /// the counts of reviews and comments per kind
    pub counts: Vec<(String, usize)>,
}

/// The content of the last pr-seen when it is before the return to wait --pr (no pr-ack after it). None otherwise.
pub fn pr_told_unacked(conn: &Connection, job: &str, n: u64) -> Res<Option<PrTold>> {
    let Some((seq, v)) = pr_notes(conn, job, OP_PR_SEEN, n)?.pop() else {
        return Ok(None);
    };
    if pr_notes(conn, job, OP_PR_ACK, n)?
        .last()
        .is_some_and(|(a, _)| *a > seq)
    {
        return Ok(None);
    }
    let counts = v
        .get("counts")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    let k = p.get(0)?.as_str()?.to_string();
                    let c = usize::try_from(p.get(1)?.as_u64()?).ok()?;
                    Some((k, c))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Some(PrTold { counts }))
}

/// Writes the IDs of the reviews and comments told in events (ev=note, op=pr-seen; no bodies).
pub fn record_pr_seen(
    conn: &Connection,
    job: &str,
    n: u64,
    ids: &[String],
    counts: &[(String, usize)],
) -> Res<()> {
    let counts: Vec<Value> = counts.iter().map(|(k, c)| json!([k, c])).collect();
    message::event(
        conn,
        Some(job),
        "lead",
        "note",
        &json!({"op": OP_PR_SEEN, "pr": n, "ids": ids, "counts": counts}),
    )?;
    Ok(())
}

/// After telling, back in wait --pr: writes pr-ack (only when the last pr-seen has no pr-ack after it).
pub fn ack_pr_seen(conn: &Connection, job: &str, n: u64) -> Res<()> {
    let Some((seen, _)) = pr_notes(conn, job, OP_PR_SEEN, n)?.pop() else {
        return Ok(());
    };
    if pr_notes(conn, job, OP_PR_ACK, n)?
        .last()
        .is_some_and(|(a, _)| *a > seen)
    {
        return Ok(());
    }
    message::event(
        conn,
        Some(job),
        "lead",
        "note",
        &json!({"op": OP_PR_ACK, "pr": n}),
    )?;
    Ok(())
}

/// The cwd for reading the PR: the job's repo when it exists, else the state root.
pub fn pr_cwd(r: &JobFull, root: &Path) -> PathBuf {
    r.repo
        .as_deref()
        .map(Path::new)
        .filter(|p| p.is_dir())
        .unwrap_or(root)
        .to_path_buf()
}

/// The state and the head ([`pr_view`]; exit 13 when the head cannot be read).
pub fn pr_state(gh: &Path, cwd: &Path, n: u64) -> Res<(PrState, String)> {
    let v = pr_view(gh, cwd, n)?;
    let head = v.head.ok_or_else(|| {
        Fail::new(
            Code::External,
            format!("cannot read the head of PR {n}"),
            "check the PR with gh pr view",
        )
    })?;
    Ok((v.state, head))
}

pub fn disable_auto(gh: &Path, cwd: &Path, n: u64) -> Res<()> {
    gh_ok(
        gh,
        &["pr", "merge", &n.to_string(), "--disable-auto"],
        cwd,
        "pr merge --disable-auto",
    )
    .map(|_| ())
}

pub fn enable_auto(gh: &Path, cwd: &Path, n: u64, head: &str, method: &str) -> Res<()> {
    gh_ok(
        gh,
        &[
            "pr",
            "merge",
            &n.to_string(),
            "--auto",
            "--match-head-commit",
            head,
            &format!("--{method}"),
        ],
        cwd,
        "pr merge --auto",
    )
    .map(|_| ())
}

/// Why [`enable_auto`] failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnableFailure {
    /// GitHub has not caught up with a change made just before (a push to the PR, a merge into the base): the same call
    /// works some seconds later
    NotCaughtUp,
    /// anything else (auth, network, a conflict, a text not known here)
    Other,
}

/// Reads gh's error text: nothing else tells these two from a real failure. The first one also comes when the PR head
/// really changed: who tries again looks at the PR first when it has not pushed that head itself. A text GitHub changes
/// counts as [`EnableFailure::Other`].
pub fn enable_failure(f: &Fail) -> EnableFailure {
    const NOT_CAUGHT_UP: [&str; 2] = [
        // GitHub still has the PR at the head before a push
        "expected head oid does not match the current head oid",
        // gh asked for a merge at once, and the base or the PR had just changed
        "Base branch was modified",
    ];
    if NOT_CAUGHT_UP.iter().any(|t| f.msg.contains(t)) {
        EnableFailure::NotCaughtUp
    } else {
        EnableFailure::Other
    }
}

/// After [`enable_auto`] failed: whether GitHub has auto-merge on at `head` anyway (gh can fail after GitHub took the
/// request). A failed read counts as off: the caller still returns the first error.
pub fn auto_on_after_error(gh: &Path, cwd: &Path, n: u64, head: &str) -> bool {
    pr_view(gh, cwd, n).is_ok_and(|v| {
        v.auto_merge == Some(true) && v.head.as_deref().is_some_and(|h| same_sha(h, head))
    })
}

/// How [`enable_auto_retrying`] ended.
pub enum Enabled<S> {
    /// auto-merge is on after `retries` more tries; `despite` is the error of the last call when gh failed though GitHub
    /// turned it on ([`enabled_despite`])
    On { retries: u32, despite: Option<Fail> },
    /// not on: the error of the last of `tries` calls
    Off { last: Fail, tries: u32 },
    /// not on: the look before a new try found a reason to stop
    Stopped(S),
}

/// [`enable_auto`], tried again while GitHub has not caught up ([`EnableFailure::NotCaughtUp`]): at most
/// [`crate::limits::ENABLE_RETRIES`] times, after waits that start at [`crate::limits::ENABLE_RETRY_MS`] and double.
/// Things can change in a wait, so `look` runs before each new try, and what it returns stops the tries. The caller
/// holds no ledger transaction here and writes the result in the ledger.
pub fn enable_auto_retrying<S>(
    env: &Env,
    gh: &Path,
    cwd: &Path,
    n: u64,
    head: &str,
    method: &str,
    mut look: impl FnMut() -> Res<Option<S>>,
) -> Res<Enabled<S>> {
    let first_wait: u64 = env
        .banto_num("ENABLE_RETRY_MS")
        .unwrap_or(crate::limits::ENABLE_RETRY_MS);
    let mut retries = 0;
    loop {
        let Err(f) = enable_auto(gh, cwd, n, head, method) else {
            return Ok(Enabled::On {
                retries,
                despite: None,
            });
        };
        if auto_on_after_error(gh, cwd, n, head) {
            return Ok(Enabled::On {
                retries,
                despite: Some(f),
            });
        }
        if retries == crate::limits::ENABLE_RETRIES || enable_failure(&f) == EnableFailure::Other {
            return Ok(Enabled::Off {
                last: f,
                tries: retries + 1,
            });
        }
        std::thread::sleep(Duration::from_millis(
            first_wait.saturating_mul(1 << retries),
        ));
        retries += 1;
        if let Some(stop) = look()? {
            return Ok(Enabled::Stopped(stop));
        }
    }
}

/// The failure of [`enable_auto`] when GitHub has auto-merge on anyway and the ledger now records it.
pub fn enabled_despite(f: &Fail, head: &str) -> Fail {
    Fail::new(
        f.code,
        format!(
            "{} (GitHub has auto-merge on at {} anyway; the ledger records it as on)",
            f.msg,
            short(head)
        ),
        format!("check the PR with {BIN} show; {BIN} withdraw of the merge approval turns it off"),
    )
}

/// The current auto-merge method (the method in the events of the last enable or re-entry).
pub fn automerge_method(conn: &Connection, job: &str) -> Res<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT json_extract(data, '$.method') FROM events WHERE job=?1 AND ev=?2
               AND json_extract(data, '$.op') IN ('enable', 'carry')
               AND json_extract(data, '$.method') IS NOT NULL
             ORDER BY seq DESC LIMIT 1",
            params![job, EV_AUTOMERGE],
            |r| r.get(0),
        )
        .optional()?)
}

/// The PR number (from `jobs.pr_url`).
pub fn pr_number_of(r: &JobFull) -> Res<u64> {
    pr_of(r).map(|(_, n)| n)
}

fn not_open(n: u64, state: &PrState) -> Fail {
    Fail::new(
        Code::Guard,
        format!("PR {n} is not open ({state})"),
        format!("check the PR with {BIN} show (if merged, clean up and finish)"),
    )
}

/// The fix when the merge approval does not count any more.
fn ask_merge_again() -> String {
    format!(
        "with {BIN} post question, ask the banto again for merge approval ({BIN} automerge enable after the --approve merge answer comes)"
    )
}

/// The refusal of `bnt automerge enable` when the merge needs no approval and the integration verify has not passed at
/// the PR head. `bnt verify --integration` checks the integration head, so it helps only when the PR is at that head.
/// `auto` says what became of auto-merge.
fn unverified_head(r: &JobFull, n: u64, head: &str, auto: &str) -> Fail {
    let fix = if integration_head(r).is_some_and(|h| same_sha(&h, head)) {
        format!("run {BIN} verify --integration; once it passes, {BIN} automerge enable")
    } else {
        format!(
            "the PR is not at the integration head: {BIN} sync (it verifies the integration head and pushes it), then {BIN} automerge enable"
        )
    };
    Fail::new(
        Code::Guard,
        format!(
            "the integration verify has not passed at the head {} of PR {n}. Auto-merge {auto}",
            short(head)
        ),
        fix,
    )
}

/// The checks right before every merge, whether or not the config asks for the approval: no open question holds it
/// ([`mergeask::question_gate`], exit 5), the readers of the JSON version
/// read the new version ([`crate::readers::gate_merge`], exit 16) and each new feature is reached by the config or
/// decided on ([`crate::reachfinal::gate_merge`], exit 5). `head` is what gets merged, `dir` a git dir that has it, and
/// `again` the command to run once it can pass. A comparison that cannot be made prints a warning and goes on. git runs
/// outside the ledger transaction.
pub(crate) fn merge_checks(
    l: &mut Ledger,
    env: &Env,
    r: &JobFull,
    dir: &Path,
    head: &str,
    ask: &mergeask::MergeAsk,
    again: &str,
) -> Res<()> {
    mergeask::question_gate(l, r, ask, head, again)?;
    let cfg = Config::load(env);
    let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
    let readers = crate::readers::check(env, cfg.contract_readers(&r.project), dir, base, head);
    let reach = crate::reachfinal::check(&cfg, env, dir, base, head);
    let (decided, asked) = l.read(|tx| {
        Ok((lead_decision_bodies(tx, &r.name)?, {
            // a question about a feature passes only while other-decisions is asked too
            let asks = Asks::read(tx, &cfg, Some(&r.name))?;
            asks.has(ASK_MERGE) && asks.has(ASK_OTHER)
        }))
    })?;
    let warnings = [
        crate::readers::gate_merge(&readers, again)?,
        crate::reachfinal::gate_merge(&reach, &decided, again, asked)?,
    ];
    for w in warnings.iter().flatten() {
        eprintln!("{w}");
    }
    Ok(())
}

/// The `why` of the disable event when [`merge_checks`] refused.
pub(crate) fn checks_why(f: &Fail) -> &'static str {
    match f.reason {
        Some(Reason::Readers) => "readers",
        Some(Reason::OpenQuestion) => "question",
        _ => "reach",
    }
}

/// The bodies of the finals, questions and decided infos the lead of the job posted and did not withdraw.
fn lead_decision_bodies(conn: &Connection, job: &str) -> Res<Vec<String>> {
    let mut st = conn.prepare(
        "SELECT id, kind, body FROM messages WHERE job=?1 AND sender='lead' AND kind IN ('final', 'question', 'info')
           AND superseded=0 ORDER BY id",
    )?;
    let rows = st
        .query_map(params![job], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(i64, message::MessageKind, String)>>>()?;
    let mut out = Vec::new();
    for (id, kind, body) in rows {
        if kind != message::MessageKind::Info || message::has_decided_mark(conn, id, kind, &body)? {
            out.push(body);
        }
    }
    Ok(out)
}

/// The look of `bnt automerge enable` before another try: why it must stop, if it must. `approval` is the merge approval
/// it rests on (None when the merge needs none), `was_on` whether auto-merge was on when the command began. The ledger
/// is read last, right before the try.
#[allow(clippy::too_many_arguments)]
fn enable_stopped(
    l: &mut Ledger,
    gh: &Path,
    cwd: &Path,
    job: &str,
    n: u64,
    head: &str,
    approval: Option<i64>,
    was_on: bool,
) -> Res<Option<Fail>> {
    let (state, now) = pr_state(gh, cwd, n)?;
    if state != PrState::Open {
        return Ok(Some(not_open(n, &state)));
    }
    if !same_sha(&now, head) {
        return Ok(Some(Fail::new(
            Code::Guard,
            format!(
                "the head of PR {n} changed while waiting to try again ({} → {}). Auto-merge is not enabled",
                short(head),
                short(&now)
            ),
            format!("{BIN} automerge enable again (it checks the approval against the new head)"),
        )));
    }
    let (on, merge) = l.read(|tx| {
        Ok((
            pr_head(tx, job)?.is_some(),
            crate::approval::approval(tx, job, "merge")?.map(|a| a.id),
        ))
    })?;
    if let Some(ap) = approval
        && merge != approval
    {
        let (what, fix) = match merge {
            Some(new) => (
                format!("replaced by message {new}"),
                format!("{BIN} automerge enable again (it goes by the new approval)"),
            ),
            None => ("withdrawn".to_string(), ask_merge_again()),
        };
        return Ok(Some(Fail::new(
            Code::Guard,
            format!(
                "the merge approval (message {ap}) was {what} while waiting to try again. Auto-merge is not enabled"
            ),
            fix,
        )));
    }
    if was_on && !on {
        return Ok(Some(Fail::new(
            Code::Guard,
            format!(
                "auto-merge of PR {n} was turned off while waiting to try again (left disabled)"
            ),
            format!("{BIN} automerge enable when it should be on"),
        )));
    }
    Ok(None)
}

/// `bnt automerge enable [--method m]` (lead).
pub fn automerge_enable(
    l: &mut Ledger,
    env: &Env,
    ctx: &Ctx,
    method: Option<&str>,
) -> Res<AutoOut> {
    ctx.require_role(
        &[crate::context::RoleKind::Lead],
        &format!("{BIN} automerge"),
    )?;
    let job = ctx.job_name()?.to_string();
    let r = l.read(|tx| records::must_job_full(tx, &job))?;
    noting_ask_all(l, &r, "enable", |l| enable(l, env, &r, method))
}

fn enable(l: &mut Ledger, env: &Env, r: &JobFull, method: Option<&str>) -> Res<AutoOut> {
    let job = r.name.clone();
    let (_, n) = pr_of(r)?;
    let cfg = Config::load(env);
    let (asks, merge, was) = l.read(|tx| {
        Ok((
            Asks::read(tx, &cfg, Some(&job))?,
            crate::approval::approval(tx, &job, "merge")?,
            pr_head(tx, &job)?,
        ))
    })?;
    let by_list = asks.has(ASK_MERGE);
    let was_on = was.is_some();
    let approval = merge.as_ref().map(|a| a.id);
    if by_list && approval.is_none() {
        return Err(approval_fail("merge", ASK_MERGE, "enabling auto-merge"));
    }
    let iwt = integration_wt(&l.root, r, false)?;
    let gh = gh_bin(env)?;
    // the first read of a head notes its required checks; gh merges at once on a CLEAN PR, so the auto path reads them
    // before it calls gh ([`mark_missing`])
    let mut seen = crate::ext::gh::pr_watch(&gh, &iwt, n, &mut Default::default())?;
    note_checks(l, &job, &mut seen)?;
    let state = seen.state.clone();
    let head = seen.head.clone().ok_or_else(|| {
        Fail::new(
            Code::External,
            format!("cannot read the head of PR {n}"),
            "check the PR with gh pr view",
        )
    })?;
    if state != PrState::Open {
        return Err(not_open(n, &state));
    }
    // match the approved head (the head pushed by the last pr create before the approval message) with the current PR head.
    // When they differ, do not turn it on (turn it off when on) and ask again. When the merge needs no approval, turn it
    // on at the current head, and only where the integration verify passed at it (turn it off when it is on at another
    // head: nothing allowed this one)
    let off = |l: &mut Ledger, why: &str| {
        turn_off(
            l,
            env,
            r,
            n,
            "enable",
            &json!({"op": "disable", "via": "enable", "why": why, "head": head, "pr": n}),
        )
    };
    let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
    let bound = match &merge {
        Some(a) => Some(l.read(|tx| a.head(tx, &job))?),
        None => None,
    };
    let delegated = bound.as_ref().is_some_and(crate::approval::Head::delegated);
    let verified = by_list || l.read(|tx| crate::sync::verified_at(tx, &job, &head))?;
    let mut probed: Option<Probe> = None;
    // a head that is not in the local repo cannot be judged, and nothing verified it either: refused below
    let ask = if verified || rev(&iwt, &head)?.is_some() {
        mergeask::judge(
            env,
            &asks,
            r,
            &iwt,
            &head,
            mergeask::At::Merge { delegated },
            || {
                // a failure here comes again at the probe below
                probed = probe(&gh, &iwt, base, method).ok();
                probed.as_ref().map_or(Visibility::Other, |p| p.visibility)
            },
        )
    } else {
        mergeask::MergeAsk::without_head(&asks)
    };
    let needs = ask.needed();
    let again = format!("{BIN} automerge enable");
    if approval.is_none()
        && let Some(mut f) = ask.refusal("enabling auto-merge", &again)
    {
        if was_on {
            off(l, mergeask::WHY)?;
            f.msg.push_str("\nAuto-merge was disabled");
        }
        return Err(f);
    }
    if !needs && !verified {
        let auto = match was.as_deref() {
            None => "is not enabled",
            Some(h) if same_sha(h, &head) => "was already on and is left as it is",
            Some(_) => {
                off(l, "unverified-head")?;
                "was disabled"
            }
        };
        return Err(unverified_head(r, n, &head, auto));
    }
    let mut carried: Option<crate::sync::Carry> = None;
    let mut carried_delegated = false;
    if let Some((ap, bound)) = approval.zip(bound).filter(|_| needs) {
        // for a delegated approval the head kept in the approval's events is the approved head, with the same carry as for
        // buttons (chain, diff). After a carry, the range, the expiry and the approval core of the delegation are checked again
        let approved = bound.sha().map(str::to_string);
        // what only the user approves, at the approved head and after a carry alike
        let excepted = delegated.then(|| ask.delegated_why(ap)).flatten();
        let mut ok = excepted.is_none() && approved.as_deref().is_some_and(|h| same_sha(h, &head));
        // a head changed only by sync's take-ins, or one whose PR changed lines equal those at approval, carries the earlier
        // approval (checked with git)
        let mut why_not: Option<String> = None;
        if !ok
            && excepted.is_none()
            && let Some(a) = approved.as_deref()
        {
            match crate::sync::carry_approval(l, env, r, &iwt, base, a, &head, delegated) {
                Ok(c) => {
                    carried = Some(c);
                    carried_delegated = delegated;
                    ok = true;
                }
                Err(w) => why_not = Some(w),
            }
        }
        if !ok {
            // a serial wait put nothing on GitHub, so there is nothing to turn off
            let serial = l.read(|tx| watch_of(tx, &job))? == Watch::Serial;
            if was.is_some() && !serial {
                disable_auto(&gh, &iwt, n)?;
            }
            l.write(|tx| {
                put_pr_head(
                    tx,
                    &job,
                    None,
                    &json!({"op": "refuse",
                           "why": if excepted.is_some() { ask.delegated_code() } else { "head-changed" },
                           "approve": ap, "approved": approved, "head": head, "disabled": was.is_some(),
                           "carry": why_not, "pr": n}),
                )?;
                Ok(())
            })?;
            let auto = if was.is_some() {
                "was disabled"
            } else {
                "is not enabled"
            };
            if let Some(why) = excepted {
                return Err(Fail::new(
                    Code::Guard,
                    format!("{why}Auto-merge {auto}"),
                    ask.delegated_fix(&again),
                ));
            }
            let what = match &approved {
                Some(h) => format!(
                    "the head {} of PR {n} differs from the approved head {}, and it cannot be confirmed as only {BIN} sync merge-ins or as the same PR changed lines ({})",
                    short(&head),
                    short(h),
                    why_not.as_deref().unwrap_or("?")
                ),
                None if delegated => {
                    format!("the delegated approval (message {ap}) has no head")
                }
                None => format!(
                    "no PR head pushed before the approval (message {ap}) in the ledger (the PR was created after the approval)"
                ),
            };
            return Err(Fail::new(
                Code::Guard,
                format!("{what}. Auto-merge {auto}"),
                format!(
                    "with {BIN} post question, ask the banto again for merge approval at the current head {} ({BIN} automerge enable after the --approve merge answer comes){}",
                    short(&head),
                    ask.name_note()
                ),
            ));
        }
    }
    // the merge waits, so an auto-merge that is on goes off; the approval stays valid
    if let Err(mut f) = merge_checks(l, env, r, &iwt, &head, &ask, &again) {
        if was_on {
            off(l, checks_why(&f))?;
            f.msg.push_str("\nAuto-merge was disabled");
        }
        return Err(f);
    }
    // decide the path by whether the repo allows auto-merge (serial otherwise). Being behind is no reason to refuse:
    // GitHub's own rules decide, and a wait returns BEHIND when GitHub shows it
    let pb = match probed {
        Some(p) => p,
        None => probe(&gh, &iwt, base, method)?,
    };
    // kept only where it can matter again: when every merge is asked about, nobody reads it
    let own_private = !by_list && pb.visibility == Visibility::OwnPrivate;
    // the user's approval that this step rests on. One that nobody had to ask for counts too when it covers the head: go
    // off does not undo what the user approved
    let by_user = if needs {
        approval.filter(|_| !delegated)
    } else {
        user_covers(l, r, &head)?
    };
    if pb.way == Way::Serial {
        return serial_merge(
            l,
            &gh,
            &iwt,
            &job,
            n,
            &head,
            approval,
            by_user,
            &ask,
            pb,
            own_private,
            carried.as_ref(),
            base,
        );
    }
    if let Some(line) = missing_line(&seen) {
        return Err(Fail::new(
            Code::Later,
            format!("PR {n}: {line}. Auto-merge is not enabled yet"),
            format!(
                "run the same again later ({BIN} land or {BIN} automerge enable); GitHub attaches the check again"
            ),
        ));
    }
    let pc = pb.pc;
    // when gh fails but GitHub turned auto-merge on anyway, the ledger records it too (so a withdraw turns it off),
    // and the first error still fails the command
    let rests_on = approval.filter(|_| needs);
    let look = || {
        // the delegation can end in the wait, as before the first try (the check after the carry above)
        if carried_delegated
            && let Err(why) =
                crate::delegate::recheck_carried(&Config::load(env), r, &crate::delegate::today())
        {
            return Ok(Some(Fail::new(
                Code::Guard,
                format!("{why}, seen while waiting to try again. Auto-merge is not enabled"),
                ask_merge_again(),
            )));
        }
        if let Err(f) = mergeask::question_gate(l, r, &ask, &head, &again) {
            return Ok(Some(f));
        }
        enable_stopped(l, &gh, &iwt, &job, n, &head, rests_on, was_on)
    };
    let (retries, despite) = match enable_auto_retrying(env, &gh, &iwt, n, &head, &pc.method, look)?
    {
        Enabled::On { retries, despite } => (retries, despite),
        Enabled::Off { last, tries: 1 } => return Err(last),
        Enabled::Off { mut last, tries } => {
            last.msg.push_str(&format!(" (after {tries} tries)"));
            return Err(last);
        }
        Enabled::Stopped(why) => return Err(why),
    };
    let mut data = json!({"op": "enable", "approve": approval, "head": head, "method": pc.method, "how": pc.how, "pr": n,
                   "carried": carried.as_ref().map(crate::sync::Carry::json), "retries": retries});
    own_private_mark(&mut data, own_private);
    let barred = l.write(|tx| {
        let barred = mergeask::note_go(tx, &job, &ask, &head, Some(n), by_user, &mut data)?;
        // also when it must go off again: it is on on GitHub now
        put_pr_head(tx, &job, Some(&head), &data)?;
        Ok(barred)
    })?;
    if let Some(everything) = barred {
        return Err(undo_ask_all(l, env, r, n, "enable", &everything, &data));
    }
    if let Some(f) = despite {
        return Err(enabled_despite(&f, &head));
    }
    // after a carry, show what was taken in (the lead tells the banto with an info)
    if let Some(c) = &carried {
        for line in c.lines(base) {
            println!("{line}");
        }
    }
    Ok(AutoOut {
        number: n,
        head,
        method: pc.method,
        how: pc.how,
        way: Way::Auto,
        line: pb.line,
        merged: false,
        waiting: String::new(),
    })
}

/// The serial path (a repo that does not allow auto-merge): called after every gate of enable passed. When
/// GitHub shows the PR mergeable now ([`PrChange::Ready`] of [`PrView::change_in`]), it merges with
/// `gh pr merge --match-head-commit <head>` (GitHub checks the head too); otherwise it writes pr_head in the ledger and
/// returns (`bnt wait --pr` returns [`PrChange::Ready`], and `bnt next` runs this enable again; the approval and head
/// checks happen every time at the head of enable). When the merge fails, it reads the PR again and goes by the same
/// judgment (merged, or not mergeable now: waits); gh's error text is not read. Still mergeable: the error.
#[allow(clippy::too_many_arguments)]
fn serial_merge(
    l: &mut Ledger,
    gh: &Path,
    iwt: &Path,
    job: &str,
    n: u64,
    head: &str,
    approval: Option<i64>,
    by_user: Option<i64>,
    ask: &mergeask::MergeAsk,
    pb: Probe,
    own_private: bool,
    carried: Option<&crate::sync::Carry>,
    base: &str,
) -> Res<AutoOut> {
    let read = |l: &mut Ledger| -> Res<PrView> {
        let mut v = crate::ext::gh::pr_watch(gh, iwt, n, &mut Default::default())?;
        note_checks(l, job, &mut v)?;
        if !v.head.as_deref().is_some_and(|h| same_sha(h, head)) {
            return Err(Fail::new(
                Code::Guard,
                format!(
                    "the head of PR {n} changed while checking ({} → {}). Not merging",
                    short(head),
                    v.head.as_deref().map(short).unwrap_or("?")
                ),
                format!("check the next step with {BIN} next"),
            ));
        }
        Ok(v)
    };
    let v = read(l)?;
    let ready = v.change_in(&Watch::Serial) == Some(PrChange::Ready);
    let method = pb.pc.method.clone();
    let mut data = json!({"op": "enable", "mode": SERIAL, "approve": approval, "head": head, "method": method,
                   "how": pb.pc.how, "pr": n, "ready": ready,
                   "carried": carried.map(crate::sync::Carry::json)});
    own_private_mark(&mut data, own_private);
    let barred = l.write(|tx| {
        let barred = mergeask::note_go(tx, job, ask, head, Some(n), by_user, &mut data)?;
        if barred.is_none() {
            put_pr_head(tx, job, Some(head), &data)?;
        } else if pr_head(tx, job)?.is_some() {
            // a wait from before the off ends too
            put_pr_head(tx, job, None, &ask_all_off(n, "enable"))?;
        }
        Ok(barred)
    })?;
    if let Some(everything) = barred {
        return Err(Fail::new(
            Code::Guard,
            format!("{}. Not merging PR {n}", asked_meanwhile(&everything)),
            ask_merge_fix(&format!("{BIN} automerge enable")),
        ));
    }
    if let Some(c) = carried {
        for line in c.lines(base) {
            println!("{line}");
        }
    }
    let mut seen = v;
    let mut merged = false;
    if ready {
        match merge_head(gh, iwt, n, head, &method) {
            Ok(()) => merged = true,
            Err(f) => {
                seen = read(l)?;
                match seen.change_in(&Watch::Serial) {
                    Some(PrChange::Merged) => merged = true,
                    Some(PrChange::Ready) => return Err(f),
                    _ => {}
                }
            }
        }
    }
    if merged {
        let mut done = json!({"op": "merge", "mode": SERIAL, "approve": approval, "head": head,
                       "method": method, "pr": n});
        // the go of this step, written with its enable event above
        if let Some(go) = data.get("go") {
            done["go"] = go.clone();
        }
        l.write(|tx| message::event(tx, Some(job), "lead", EV_AUTOMERGE, &done).map(|_| ()))?;
    }
    let waiting = match (merged, seen.change_in(&Watch::Serial)) {
        (true, _) => String::new(),
        (false, Some(c)) => c.line(base),
        (false, None) => missing_line(&seen).unwrap_or_else(|| {
            format!(
                "mergeStateStatus {}",
                if seen.merge_state.is_empty() {
                    "-"
                } else {
                    seen.merge_state.as_str()
                }
            )
        }),
    };
    Ok(AutoOut {
        number: n,
        head: head.to_string(),
        method,
        how: pb.pc.how,
        way: Way::Serial,
        line: pb.line,
        merged,
        waiting,
    })
}

/// `gh pr merge <number> --match-head-commit <head> --<method>` (the serial path: merge now, not auto; GitHub refuses a
/// different head).
pub fn merge_head(gh: &Path, cwd: &Path, n: u64, head: &str, method: &str) -> Res<()> {
    gh_ok(
        gh,
        &[
            "pr",
            "merge",
            &n.to_string(),
            "--match-head-commit",
            head,
            &format!("--{method}"),
        ],
        cwd,
        "pr merge (serial)",
    )
    .map(|_| ())
}

/// `bnt automerge disable` (lead). Returns the PR, and what [`turn_off`] returns.
pub fn automerge_disable(l: &mut Ledger, env: &Env, ctx: &Ctx) -> Res<(u64, Option<PrState>)> {
    ctx.require_role(
        &[crate::context::RoleKind::Lead],
        &format!("{BIN} automerge"),
    )?;
    let job = ctx.job_name()?.to_string();
    let r = l.read(|tx| records::must_job_full(tx, &job))?;
    let (_, n) = pr_of(&r)?;
    let closed = turn_off(l, env, &r, n, "disable", &json!({"op": "disable", "pr": n}))?;
    Ok((n, closed))
}

/// Turns off the auto-merge of PR `n` of job `r` and clears its record (pr_head) with the automerge event `data`. A
/// serial wait put nothing on GitHub (only pr_head is cleared); on a closed PR it only drops the stale record (op=stale
/// with `via`). What `bnt go off` could not turn off ([`left_on`]) goes off as its sweep does it ([`off_ask_all`]): the
/// event is that of the sweep, and the state of a PR that is merged or closed already is returned.
fn turn_off(
    l: &mut Ledger,
    env: &Env,
    r: &JobFull,
    n: u64,
    via: &str,
    data: &serde_json::Value,
) -> Res<Option<PrState>> {
    if left_on(l, r)?.is_some() {
        return off_ask_all(l, env, r, n, via);
    }
    let iwt = integration_wt(&l.root, r, false)?;
    let gh = gh_bin(env)?;
    let serial = l.read(|tx| watch_of(tx, &r.name))? == Watch::Serial;
    if !serial {
        // nothing is turned off on a closed PR (MERGED, CLOSED; gh refuses with a GraphQL error); clear the stale record and end
        let state = pr_view(&gh, &iwt, n)?.state;
        if forget_stale(l, &r.name, n, &state, via)? {
            return Ok(None);
        }
        disable_auto(&gh, &iwt, n)?;
    }
    l.write(|tx| put_pr_head(tx, &r.name, None, data))?;
    Ok(None)
}

/// After `bnt withdraw` of answer `m`: when it approved merge and the job's auto-merge (or serial wait) is on, turns it
/// off, so that GitHub merges nothing on an approval that is withdrawn. Returns the PR number when it turned it off. It
/// runs for an answer withdrawn earlier too, so running `bnt withdraw` again finishes a turn-off whose gh failed.
pub fn off_after_withdraw(
    l: &mut Ledger,
    env: &Env,
    m: &crate::message::MessageRow,
) -> Res<Option<u64>> {
    let merge = m.kind == crate::message::MessageKind::Answer
        && crate::approval::kinds(m.approve.as_deref().unwrap_or_default())
            .iter()
            .any(|k| k == "merge");
    if !merge || l.read(|tx| pr_head(tx, &m.job))?.is_none() {
        return Ok(None);
    }
    let r = l.read(|tx| records::must_job_full(tx, &m.job))?;
    let (_, n) = pr_of(&r)?;
    turn_off(
        l,
        env,
        &r,
        n,
        "withdraw",
        &json!({"op": "disable", "pr": n, "via": "withdraw", "message": m.id}),
    )?;
    Ok(Some(n))
}

/// What [`sweep_unapproved`] did with the PR of a job whose auto-merge (or serial wait) was on.
pub enum AutoSwept {
    Off {
        job: String,
        pr: u64,
        held: bool,
    },
    /// the PR is merged or closed
    Closed {
        job: String,
        pr: u64,
        state: PrState,
    },
    /// an approval of the user (the answer `message`) covers the head: it goes on
    Approved {
        job: String,
        pr: u64,
        message: i64,
    },
    Failed {
        job: String,
        pr: u64,
        why: String,
    },
}

/// The second part of `bnt go off`: turns off the auto-merge of every job in the scope (None: every job) that no approval
/// of the user covers. The state is written before, so a merge step that writes its record later is refused by itself
/// ([`mergeask::note_go`]). Held and done jobs count too: a job can be closed while its PR is open. A done job is left out,
/// without a gh call, when the ledger knows that its PR was merged or an approval of the user covers it. gh runs outside
/// the ledger transaction, and one PR that fails does not stop the others.
pub fn sweep_unapproved(l: &mut Ledger, env: &Env, job: Option<&str>) -> Res<Vec<AutoSwept>> {
    let names = l.read(|tx| {
        let mut st = tx.prepare(
            "SELECT name FROM jobs WHERE pr_head IS NOT NULL AND (?1 IS NULL OR name=?1) ORDER BY name",
        )?;
        let v = st
            .query_map(params![job], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    })?;
    let mut out = Vec::new();
    for job in names {
        let r = l.read(|tx| records::must_job_full(tx, &job))?;
        let Some(pr) = r.pr_url.as_deref().and_then(pr_number) else {
            continue;
        };
        let done = r.state == records::JobState::Done;
        if done && l.read(|tx| crate::approval::known_merged(tx, &job, pr))? {
            continue;
        }
        match sweep_one(l, env, &r, pr) {
            Ok(AutoSwept::Approved { .. }) if done => {}
            Ok(s) => out.push(s),
            Err(f) => out.push(AutoSwept::Failed {
                job,
                pr,
                why: f.msg,
            }),
        }
    }
    Ok(out)
}

fn sweep_one(l: &mut Ledger, env: &Env, r: &JobFull, pr: u64) -> Res<AutoSwept> {
    let job = r.name.clone();
    let on = l.read(|tx| pr_head(tx, &job))?;
    if let Some(on) = on
        && let Some(message) = user_covers(l, r, &on)?
    {
        return Ok(AutoSwept::Approved { job, pr, message });
    }
    Ok(match off_ask_all(l, env, r, pr, "go")? {
        Some(state) => AutoSwept::Closed { job, pr, state },
        None => AutoSwept::Off {
            job,
            pr,
            held: r.state == records::JobState::Held,
        },
    })
}

/// The newest merge approval when it is the user's (not a delegated one) and covers `head`: given for
/// that head, or carried to it as `bnt automerge enable` carries one.
pub(crate) fn user_covers(l: &mut Ledger, r: &JobFull, head: &str) -> Res<Option<i64>> {
    let read = l.read(|tx| {
        let Some(a) = crate::approval::approval(tx, &r.name, "merge")? else {
            return Ok(None);
        };
        Ok(Some((a.id, a.head(tx, &r.name)?)))
    })?;
    let Some((id, bound)) = read.filter(|(_, b)| !b.delegated()) else {
        return Ok(None);
    };
    let Some(approved) = bound.sha() else {
        return Ok(None);
    };
    let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
    let covers = same_sha(approved, head) || {
        let dir = pr_cwd(r, &l.root);
        crate::sync::carry(l, &dir, &r.name, base, approved, head).is_ok()
    };
    Ok(covers.then_some(id))
}

/// Turns off the auto-merge of PR `n` because the user is asked about everything, and writes the disable event. When the
/// PR is closed or merged, nothing is turned off and its state is returned; the record of a merged PR stays, so that
/// `bnt next` goes on from the merge.
fn off_ask_all(l: &mut Ledger, env: &Env, r: &JobFull, n: u64, via: &str) -> Res<Option<PrState>> {
    let gh = gh_bin(env)?;
    let cwd = pr_cwd(r, &l.root);
    // also for a serial wait: its record stays after the merge
    let state = pr_view(&gh, &cwd, n)?.state;
    if state.is_closed() {
        if state != PrState::Merged {
            forget_stale(l, &r.name, n, &state, via)?;
        }
        return Ok(Some(state));
    }
    // a serial wait put nothing on GitHub to turn off
    let serial = l.read(|tx| watch_of(tx, &r.name))? == Watch::Serial;
    if !serial && let Err(f) = disable_auto(&gh, &cwd, n) {
        // it can be off already (bnt sync turns it off before a push), or the PR was merged just now
        let v = pr_view(&gh, &cwd, n)?;
        if v.state == PrState::Merged {
            return Ok(Some(v.state));
        }
        if v.auto_merge != Some(false) {
            return Err(f);
        }
    }
    l.write(|tx| put_pr_head(tx, &r.name, None, &ask_all_off(n, via)))?;
    Ok(None)
}

/// Turns auto-merge off again after a merge step turned it on while the user said to ask about everything
/// ([`mergeask::note_go`]), and returns the failure of the step: exit 5, or exit 13 when it may still be on. Then the
/// ledger has it as on (`step`, the event of the step), also when a sweep that ran at the same time cleared the record.
pub(crate) fn undo_ask_all(
    l: &mut Ledger,
    env: &Env,
    r: &JobFull,
    n: u64,
    via: &str,
    everything: &str,
    step: &Value,
) -> Fail {
    let why = asked_meanwhile(everything);
    match off_ask_all(l, env, r, n, via) {
        Ok(None) => Fail::new(
            Code::Guard,
            format!("{why}. Auto-merge of PR {n} was turned off again"),
            ask_merge_fix(&format!("{BIN} automerge enable")),
        ),
        Ok(Some(state)) => Fail::new(
            Code::Guard,
            format!("{why}, but PR {n} is already {state}"),
            format!("check the next step with {BIN} next, and tell the banto"),
        ),
        Err(f) => {
            let mut msg = format!(
                "{why}, but auto-merge of PR {n} could not be turned off again and is still on: {}",
                f.msg
            );
            let noted = l.write(|tx| {
                if pr_head(tx, &r.name)?.is_none() {
                    put_pr_head(tx, &r.name, step["head"].as_str(), step)?;
                }
                Ok(())
            });
            if let Err(e) = noted {
                msg.push_str(&format!(". The ledger may not have it as on: {}", e.msg));
            }
            Fail::new(
                Code::External,
                msg,
                format!("{BIN} automerge disable now (GitHub may merge it until then)"),
            )
        }
    }
}

/// The start of the refusal of a merge step that ran at the same time as `bnt go off`.
fn asked_meanwhile(everything: &str) -> String {
    format!(
        "the user is asked about everything now ({everything}), and no approval of the user passed this merge"
    )
}

fn ask_merge_fix(again: &str) -> String {
    format!(
        "ask with {BIN} post question, or a final, that has \"- Approval: merge\". Run {again} again after the --approve merge answer"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pr_numbers() {
        assert_eq!(pr_number("https://github.com/o/r/pull/12"), Some(12));
        assert_eq!(pr_number("https://github.com/o/r/pull/12/"), Some(12));
        assert_eq!(pr_number("https://github.com/o/r"), None);
        assert_eq!(pr_repo("https://github.com/o/r/pull/12"), Some("o/r"));
        assert_eq!(pr_repo("https://github.com/o/r"), None);
    }
}
