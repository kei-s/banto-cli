//! The next step (`bnt next`) and the short procedures per phase (`bnt help <phase>`).
//!
//! - next only reads (the lead's first call moves to active, and `open_ctx` writes that). From the calling role (the
//!   context of whoami) and the ledger's state it picks one phase and prints `Phase: …` on the first line, a few lines of
//!   grounds and the guide, and `Next: …` on the last line. `--full` adds the defaults (parallel count, models), the
//!   reference to always-ask and `More: bnt help <phase>`
//! - next only names commands and never runs them (worker, reviewer, report, verify, wait and rework included)
//! - The phase texts of help are built into the binary (20 lines or fewer). Only the way back when bnt itself is broken
//!   is not built in: it points to the banto's recovery guide (`names::BANTO_RECOVER_DOC`; no reliance on a broken binary)

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use crate::approval;
use crate::config::Config;
use crate::context::{self, Ctx, Role};
use crate::ctx::{full_only, open_ctx};
use crate::deliver;
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::flow;
use crate::hc::{self, Peer};
use crate::launch;
use crate::message::{self, MessageKind};
use crate::names::{self, BIN};
use crate::queue;
use crate::records::{self, JobFull, JobKind, JobState, TaskRow};
use crate::report;
use crate::timefmt;
use crate::verify;
use crate::wait;

/// A phase (`bnt help <phase>`).
pub struct Phase {
    pub name: &'static str,
    pub summary: &'static str,
}

pub const PHASES: &[Phase] = &[
    Phase {
        name: "start",
        summary: "banto: start a job, decide parallel or serial",
    },
    Phase {
        name: "queue",
        summary: "banto: queue jobs that cannot start now, start them when free",
    },
    Phase {
        name: "worker",
        summary: "lead: split into tasks, hand them to workers, wait (and the worker's rules)",
    },
    Phase {
        name: "verify",
        summary: "lead: re-check reports, send rework",
    },
    Phase {
        name: "reviewer",
        summary: "lead: have the reviewer check REVIEW: yes tasks",
    },
    Phase {
        name: "merge",
        summary: "lead: merge verified tasks, clean up",
    },
    Phase {
        name: "pr",
        summary: "lead: create the PR, auto-merge",
    },
    Phase {
        name: "merge-wait",
        summary: "lead: wait for the auto-merge PR; handle behind, conflicts, failed checks, reviews",
    },
    Phase {
        name: "install",
        summary: "lead: install to production after a bnt repo merge (approval, install.sh, result)",
    },
    Phase {
        name: "installed",
        summary: "lead: report and clean up after the production install",
    },
    Phase {
        name: "finish",
        summary: "lead: post final and close the job",
    },
    Phase {
        name: "stuck",
        summary: "everyone: when bnt does not work",
    },
];

/// The production install from source: the script of the repository that builds a commit and runs `bnt self install`
/// of the built bnt (bnt never calls it).
pub const INSTALL_TOOL: &str = "scripts/install.sh";

/// The production install command the lead runs after the PR is merged (this is the only place that builds the text).
/// When PRs merged side by side and the merge commit of a later one goes in first, the earlier PR is contained in the
/// current version, so `--skip-contained` skips it (exit 0; the machine line of [`install_skip_line`] on stderr).
pub fn install_cmd(repo: &str, sha: &str) -> String {
    format!("sh {repo}/{INSTALL_TOOL} {sha} {INSTALL_SKIP_CONTAINED}")
}

/// The production install command with the approval message ID and the job filled in (the install phase of `bnt next`
/// prints it). `bnt self install` checks on a copy of the ledger that the message is the `--approve install` answer of
/// the `--job` job before it switches.
pub fn install_cmd_approved(repo: &str, sha: &str, job: &str, id: i64) -> String {
    format!(
        "{} {INSTALL_APPROVED} {id} {INSTALL_JOB} {job}",
        install_cmd(repo, sha)
    )
}

/// An install argument: skip when contained in the current version (`bnt self install`).
pub const INSTALL_SKIP_CONTAINED: &str = "--skip-contained";

/// An install argument: the message ID of the approval (the `--approve install` answer; `bnt self install`; required).
pub const INSTALL_APPROVED: &str = "--approved";

/// An install argument: the job to install (matched with the job of the `--approved` answer).
pub const INSTALL_JOB: &str = "--job";

/// An install argument: the first install without a ledger (instead of `--approved`; refused when there is a ledger).
pub const INSTALL_FIRST: &str = "--first-install";

/// The head of the machine line when install --skip-contained skipped (`bnt self install` prints `<head><version>` on
/// stderr; exit 0).
pub fn install_skip_line() -> String {
    format!("{BIN} {} install: skip ", names::SELF_CMD)
}

/// The install exit code for "another install holds the lock and the wait ran out" (`bnt self install`; the same as
/// bnt's `Code::Lock`).
pub const INSTALL_EXIT_LOCKED: i32 = 14;

/// The install exit code for "installed, but one of the checks after it (version, doctor, status --brief) was nonzero"
/// (`bnt self install`; the switch is not undone). bnt-rollback uses it too when the version of the restored build is
/// nonzero.
pub const INSTALL_EXIT_CHECK: i32 = 5;

/// The install exit code for "the major of the ledger version goes up while jobs other than --job have not ended"
/// (the major gate of `bnt self install`; it does not switch).
pub const INSTALL_EXIT_MAJOR: i32 = 6;

/// The default ms `bnt self install` waits for the lock (`BANTO_INSTALL_LOCK_WAIT_MS` replaces it).
pub const INSTALL_LOCK_WAIT_MS: u64 = 3_600_000;

/// How to tell that it skipped (look at the machine line of [`install_skip_line`] on stderr; the human lines on stdout are
/// not read).
fn install_skip_hint() -> String {
    format!(
        "a stderr line starting with `{}<hash>` (exit 0)",
        install_skip_line()
    )
}

/// What to do after running install (install_next and help pr print it).
fn install_after() -> String {
    let min = INSTALL_LOCK_WAIT_MS / 60_000;
    let skip = install_skip_hint();
    format!(
        "run it with Bash run_in_background (it waits up to {min} minutes for another install's lock). {skip} means success (the current version already has it): tell with {BIN} post info --wake and go to cleanup. exit {INSTALL_EXIT_LOCKED}: another install holds the lock and the wait ran out; wait a bit and run the same command again. exit {INSTALL_EXIT_CHECK}: installed, but a check after it (version, doctor, status --brief) was nonzero; tell the output with {BIN} post info --wake and ask with a question whether to roll back (bnt-rollback)"
    )
}

/// The production update of always-ask (whether to ask for the install approval).
const ASK_DEPLOY: &str = "claude-home-deploy";

pub fn phase(name: &str) -> Option<&'static Phase> {
    PHASES.iter().find(|p| p.name == name)
}

/// The phase list of `bnt help` (one line per phase).
pub fn phases_list() -> String {
    PHASES
        .iter()
        .map(|p| format!("  {:<10} {}\n", p.name, p.summary))
        .collect()
}

/// The text of a phase (20 lines or fewer).
pub fn help_phase(name: &str) -> String {
    let docs = format!("~/{}", names::DOCS_DIR_REL);
    let state = format!("~/{}", names::STATE_ROOT_REL);
    let status = names::STATUS_FILE;
    let land = names::LAND_CMD;
    let land_bg = wait::bg_form(land);
    let stopped = names::STOPPED_MARK;
    let wv = wait::bg_step("--verify <task>");
    let wi = wait::bg_step("--integration");
    let amax = crate::workers::ANSWER_MAX;
    let ops = names::JOB_OPS_FILE;
    let ops_line = names::OPS_LINE_FORM;
    let install = format!(
        "{} {INSTALL_APPROVED} <ID> {INSTALL_JOB} <job>",
        install_cmd("<repo>", "<SHA>")
    );
    let after = install_after();
    let skip = install_skip_hint();
    let backup = names::JOB_BACKUP_DIR;
    let install_doc = format!("{docs}/{}", names::LEAD_INSTALL_DOC);
    let decision_doc = format!("{docs}/{}", names::LEAD_DECISION_DOC);
    let lock_min = INSTALL_LOCK_WAIT_MS / 60_000;
    let approved_env = names::env_var(names::INSTALL_APPROVED_ENV);
    let job_env = names::env_var(names::INSTALL_JOB_ENV);
    let first_env = names::env_var(names::INSTALL_FIRST_ENV);
    let draft = names::INSTALL_DRAFT_LABEL;
    // the summary marks of verify (src/verify.rs; the texts are not copied)
    let (m_rc, m_diff) = (verify::MARK_EXIT_CODE, verify::MARK_DIFF);
    let (m_out, m_fb, m_un) = (
        verify::MARK_OUT_OF_SCOPE,
        verify::MARK_FORBIDDEN,
        verify::MARK_UNMATCHED,
    );
    let rules = crate::startargs::start_args_rules();
    let ex = names::START_SHORT_EXAMPLE;
    let body = match name {
        "start" => format!(
            "\
1. Decide parallel or serial (see running jobs with {BIN} status): kind repo jobs run in parallel even if their paths
   overlap (start shows the overlap; the one that reaches main later merges it in with {BIN} sync. --shared overlaps are shown and
   pass too; the job that declared first owns them). To order them, queue with {BIN} queue add --after <job> (a prerequisite
   branch is the other's branch, a job that bumps the ledger SCHEMA major, and so on). For kind machine and external, start stops on an overlap in the same repo (exit 12), and shows running jobs in other repos
   as \"In parallel: job <name> (kind, repo)\" and goes on (the banto decides whether to serialize). If unsure, ask the user
2. machine and external need --rollback '<how to undo>' (missing or empty: exit 2; it stays in the ledger and {BIN} show shows it)
3. Pass the job text in the user's own words on stdin:
   cat job.md | {BIN} start --project <p> [--kind repo|machine|scratch|external] [--rollback '<how to undo>'] [--paths a,b] [--shared c,d] [--mcp] [--web] [--artifact] [<repo>] <short> <theme>
   {rules}
   Example: {BIN} start --project <p> /home/user/src/app {ex} fix-stale-cursor (not owner/repo, not conv-handoff-stale-cursor, no Japanese theme)
   For jobs that use MCP (research and so on), add --mcp to start (only those jobs let the lead, workers and reviewers use MCP tools.
   reopen, worker and reviewer carry it over. Writing outside through MCP is external-publish; the lead asks with a question)
   For jobs that read web pages, add --web to start (only those give the lead WebSearch and WebFetch, and workers and reviewers WebFetch. Carried over like --mcp)
   For work that makes Artifacts or Claude Docs, add --artifact to start (only that job's lead can use the Artifact and Claude Docs tools.
   Workers and reviewers cannot. reopen carries it over. Publishing or sharing is external-publish; the lead asks with a question)
4. When you cannot start because of the running limit or a declaration overlap (exit 12), queue it ({BIN} help queue)
5. After launch, do nothing (the lead reads it with {BIN} inbox). If the lead goes down, {BIN} reopen <job>
6. If {BIN} status shows stray workers, {BIN} cleanup --stray (stops only the terminals of closed jobs)
"
        ),
        "queue" => format!(
            "\
1. Queue: cat job.md | {BIN} queue add [--reason '<why>'] <same args as start> (the args pass the same checks as start)
2. List: {BIN} queue list (add --all to also see started and cancelled ones)
3. Check for a free slot: {BIN} queue next (checks the running limit and declaration overlaps, shows the first one that can start. Does not start it)
   No free slot: exit 12; wait for a running job to finish. Declaration overlaps between kind repo jobs are shown, not skipped
   (order with queue add --after)
4. Start: {BIN} start --from-queue <ID> (starts with the queued args and job text, writes the started job name to the queue. Second time: exit 7)
   If jobs of the project that ended with success since it was queued may have done it (list and next show {mark}<jobs>), it does not start (exit 12)
   and names them: read them, then {BIN} queue cancel <ID> --reason '<why>', or start it anyway with --{checked} (recorded in events)
5. Cancel: {BIN} queue cancel <ID> --reason '<why>' (only ones not started yet; the reason is required. Leaves list, next and start --from-queue,
   stays in list --all with the reason, recorded in events. Started or already cancelled: exit 7. To start again, queue it again with queue add)
6. Hold: {BIN} queue hold <ID> [--reason '<why>'] (only jobs whose content depends on a decision. next skips it and the watcher does not wake for it;
   list shows hold=<why>). Undo: {BIN} queue unhold <ID>. Already held, started or cancelled: exit 7
   To order jobs, write --reason 'after:<job|q<ID>>[,…] <text>'; the hold goes away when all named jobs finish (done, success) (no manual unhold. Another condition after / keeps it)
7. Watcher: when the leads have a free slot and next has one that can start, the watcher wakes the banto (\"{BIN} free slot: …\"; once per
   item and free slot. Not while paused, while a load gate is set and the load average is at or above gate − margin (the Limits line of {BIN} doctor; no load gate by default), or below the worktree free space threshold. If start refused on load or free space,
   it wakes again for the same item when the gate opens). When woken, check next and start.
8. Backlog: {BIN} backlog add [--check --when <job>] [--reason '<why>'] '<title>' (next candidates and things to check later; see them with list.
   keep to keep, drop <B> --why to drop, close <B> --why to close). Link with --closes B1,B2 when queueing; they close when the started job finishes with success
   An open item that a job ended with success since it was added names as B<n> (in its title, a request or its queue item) without closing it stays open:
   the job's finish info gives {BIN} backlog close B<n> --why 'done in <job>', and list shows {maybe}<jobs>. Read the job, then close it,
   or {BIN} backlog checked B<n> <job>[,…] if the item stays open (the marks of those jobs on it go away; recorded in events)
",
            mark = names::DONE_SINCE_MARK,
            maybe = names::BACKLOG_MAYBE_DONE_MARK,
            checked = names::QUEUE_CHECKED_FLAG
        ),
        "worker" => format!(
            "\
lead:
1. Write a brief ({docs}/brief.md format, briefs/<task>.md. Summarize the related record lines that start's next shows into NOTES. worker warns on terminal IDs, <path>:<line> and pitfalls not in NOTES,
   and refuses a VERIFY pipe without set -o pipefail;. If nonzero is an artifact, NONZERO: artifact)
2. Launch a worker: {BIN} worker <task> (copies VERIFY, SETUP, REVIEW and WAVE of the brief to the task table (SCOPE to allow) and makes a worktree. How many run in one wave: the default line of {BIN} next --full).
   If there is no integration branch, git fetch and make it from the tip of origin/<base> (the local base does not move. If the local base is ahead or diverged, or fetch fails, it is made from the local base with a warning)
3. Put tasks that touch the same files or depend on results in a later wave: the brief's WAVE line or {BIN} task <task> --wave N. next also counts briefs before worker and holds final-ready. If not needed, {BIN} task drop <task> --why '<why>'
4. Wait: run {land_bg} (it waits as {BIN} wait does, runs the fixed steps of {BIN} help verify, merge and pr up to the final draft,
   and returns with {stopped}<why> where you decide). When it returns (the done notice wakes you), read the output once in order (Ran:, {stopped}, the messages, Next:) and follow the Next
   (do not run next or inbox again)
5. Do not answer a wait for permission (next's phase blocked; if it needs Yes, ask the banto with a question). See the screen with hc read <terminal>;
   if it is destructive you may cancel with hc interrupt <terminal> (same as Esc = No). For a worker, tell what to avoid and redo with
   cat instructions.md | {BIN} post rework <task> (follow-up instructions use the same way; after a report it counts as a rework).
   For a reviewer, check again with {BIN} reviewer <task> --again (rework goes to the worker, never to the reviewer)
6. If the report is STATUS: BLOCKED or NEEDS_CONTEXT, do not verify; read it with {BIN} inbox, and if you know, cat answer.md | {BIN} post rework <task>
   (not counted as a rework; up to {amax} times with instructions before the report). If it hits always-ask, ask with {BIN} post question and pass the answer with rework
worker:
- Run the VERIFY target tests first (if existing tests are already broken, change nothing and report STATUS: NEEDS_CONTEXT).
  If the brief's ACCEPTANCE asks for a test, make sure a new test fails before the change
- With no worktree (kind scratch, external and so on), commit to no branch and write the output to reports/.
  A machine repo outside git is changed in place ({BIN} worker copies what matches SCOPE paths: to {backup}/<task>/; copy anything else yourself before changing it). Write the changed paths and how to undo in the report
- When done, {BIN} report (that is the only delivery). After a rework, rewrite it (the same content, or a terminal from before a relaunch, is refused as an earlier attempt)
"
        ),
        "verify" => format!(
            "\
1. Do not trust the report; {BIN} {land} runs it again as {BIN} verify <task> ({BIN} runs the brief's VERIFY. Do not copy it)
2. By hand, if it takes long it returns once with exit 16; wait for the rest: {wv}. With uncommitted changes in the worktree it does not run,
   and if the worktree gets dirty while running it does not write verify_head. Both show the dirty paths (the first few of git status --porcelain and the count of the rest)
3. See the touched paths in the summary at the end of {BIN} verify ({m_rc}, {m_diff} stat, {m_out}, {m_fb}, {m_un}).
   Read the diff only when {m_out} or {m_fb} lists paths. Check {m_un} (text outside the paths: of SCOPE and FORBIDDEN) by eye
4. If it passed, {BIN} {land} goes on: with REVIEW: yes, {BIN} reviewer <task>; otherwise {BIN} merge <task>
   Jobs with no integration branch (scratch, external) do not merge. When all are verified, look at the output in reports/ and post final
5. If it failed ({stopped}rework): send rework that says which ACCEPTANCE is not met, with a concrete input and result:
   cat rework.md | {BIN} post rework <task> (up to 2 times; the 3rd time, ask the banto with {BIN} post question)
   Do not send rework for style or naming preferences
6. When all are merged, {BIN} {land} checks the integration with {BIN} verify --integration (by hand, if long it returns once with exit 16;
   wait for the rest: {wi}. Same when {BIN} sync returns)
"
        ),
        "reviewer" => format!(
            "\
1. Only REVIEW: yes tasks. After verify passes, {BIN} {land} runs {BIN} reviewer <task> and waits for its report
2. The reviewer is read-only. The first line of the result is VERDICT: OK or {fix_line}, delivered with {BIN} report
3. If OK, {BIN} {land} goes on to {BIN} merge <task>. If it needs fixes ({stopped}reviewer-fix), send the findings as rework: cat findings.md | {BIN} post rework <task>
   Findings may only be bugs, unmet ACCEPTANCE, FORBIDDEN violations and additions nobody asked for
4. After a rework, again: report → {BIN} verify <task> → {BIN} reviewer <task> ({BIN} stops the reviewer terminal of the previous round and
   relaunches it, even if it is working. A working reviewer that is not of an earlier round is left alone). For a cancelled or stopped reviewer, {BIN} reviewer <task> --again
5. If a new worker report comes after the reviewer was launched, that reviewer's report is refused with exit 5 as a report for an earlier attempt (not counted).
   Relaunch with {BIN} reviewer <task>
",
            fix_line = names::VERDICT_NEEDS_FIX_LINE
        ),
        "merge" => format!(
            "\
1. Only verified tasks can merge (the last verify passed and its head is the branch's current head).
   With REVIEW: yes, after the reviewer's VERDICT: OK: {BIN} merge <task>, which {BIN} {land} runs (if the reviewer's latest report is not OK, or is before
   the worker's latest report or the last verify, {BIN} merge refuses. Have the reviewer check again with {BIN} reviewer <task>)
2. On a conflict {BIN} aborts and restores. Ask the worker to merge it in with the fixed text it shows ({BIN} post rework <task>)
3. After merging, {BIN} {land} cleans up with {BIN} cleanup <task> (by hand all at once: {BIN} cleanup --merged)
   For kind external, {BIN} cleanup <task> of a verified task needs a line with the job name in the workspace {ops} (jobs/<job>/{ops})
   (`- <date time> <job> <operation> {ops_line}`); without it, it does not clean up and exits 5. --discard only warns
4. When all are merged, {BIN} {land} runs {BIN} verify --integration, sync and the PR ({BIN} help pr) and ends with the final draft ({BIN} help finish)
5. If merging in with {BIN} sync conflicts, have the worker resolve it with git merge origin/<base> in the task worktree
   (no rebase), pass verify, then {BIN} merge <task> → {BIN} sync again.
   After the merge approval, the resolved and merged head keeps the approval if the PR's changed lines are the same as at approval. If not, ask
   final again ({BIN} help pr, step 5)
6. For kind machine with a repo outside git, {BIN} merge <task> does not merge; it only records verified in the ledger
   (the last verify started after the worker's latest report and passed). There is no verify --integration, sync, pr,
   automerge or install. When all are recorded, check the backup before the change (workspace {backup}/<task>/) and how to undo, then post final
7. A repo with no remote (for example ~/.claude) has no PR, sync or automerge. verify --integration → merge approval in final
   (--approve merge) → {BIN} merge --to-base (git merge --no-ff of the integration branch into base. Refused if the approval is before that verify,
   or no work tree has base open, or it is dirty. It does not switch work trees) → {BIN} cleanup --merged → finish
"
        ),
        "pr" => format!(
            "\
1. {BIN} {land} runs 1 to 3. After the integration verify ({BIN} verify --integration) passes. Before final, {BIN} sync (merges origin/<base> in,
   runs VERIFY again and pushes. No rebase or force push. Does nothing if not behind. Conflicts: {BIN} help merge)
2. If always-ask ({BIN} help ask-rules) has pr-create, ask in final whether to create the PR too and wait for a --approve pr answer.
   If not, create it first, tell the URL with info, then ask the rest (merge, hold, discard) in final
3. Create: {BIN} pr create --title '<title>' --file <body.md> (pushes, creates the PR, sends info to the banto; {BIN} {land} takes them from its --title and --file and stops before the PR without them).
   Write the title and body to the target repository's rules (its AGENTS.md, CLAUDE.md, CONTRIBUTING.md), not a form of your own
4. After the merge approval (a --approve merge answer if main-merge is in the list), {BIN} {land} (in the foreground, as {BIN} next says) runs {BIN} automerge enable (the same as the last
   merged PR's method; if unreadable, merge; if not allowed, the first allowed. To choose: {BIN} automerge enable --method merge|squash|rebase).
   A repo that does not allow auto-merge takes the serial merge: {BIN} merges the approved head when GitHub shows it mergeable.
   Enable it even if another job in the same repo is in auto-merge (GitHub's branch rules keep the order).
   To remove it, {BIN} automerge disable. To leave the merge to the user, {BIN} finish hold
5. Wait: {BIN} {land} reads the PR ({BIN} help merge-wait): on the merge it goes on to step 6, on behind it runs {BIN} sync, on the serial
   path it waits and merges when GitHub shows it mergeable. It stops ({stopped}<why>) on conflict, failed required checks, closed, auto-merge off,
   a new review or comment, or a message. With auto-merge on and nothing to do, it does not wait and stops with {stopped}hold: then
   {BIN} finish hold --result success (bnt watches the PR while held; on merged it reopens the job itself and brings you back to {BIN} next.
   It wakes the banto on closed, behind, conflict, a failed required check, auto-merge off, a ready PR GitHub does not merge, gh unreadable, or a merge it could not reopen;
   then the banto's {BIN} reopen brings you back)
6. After the merge: if {ASK_DEPLOY} is in the list, ask for the install approval with a question (only a --approve install answer; if it comes
   with final, one --approve merge,install is enough), and when it comes run {install} and tell the result with {BIN} post info --wake ({BIN} help install).
   {after}
7. After install (after the merge for a repo with no install): {BIN} cleanup --merged → final records → {BIN} finish done
"
        ),
        "merge-wait" => format!(
            "\
While the PR with auto-merge or a serial merge ({BIN} automerge enable) is not merged yet. {BIN} next shows one step for each PR state.
1. Wait: run {land_bg} (it reads the PR as {BIN} wait --pr --message does: GitHub's values; merge, behind, conflict, failed required checks,
   reviews, comments, auto-merge off, closed, or message; on the serial path also mergeable (CLEAN, HAS_HOOKS or UNSTABLE), and then merges.
   The serial path waits on BLOCKED and UNKNOWN). Merged, behind and mergeable it handles itself; on the rest it stops with {stopped}<why>.
   With auto-merge on and nothing to do it does not wait: {stopped}hold → {BIN} finish hold --result success (bnt watches the PR while held)
2. Behind (BEHIND) → {BIN} {land} runs {BIN} sync (merge in → VERIFY → remove auto-merge → push → if it only merged in, the approval carries over and
   it enables again). When it carries over, tell the merged-in commits of its Ran: lines with cat notice.md | {BIN} post info
3. Conflict (DIRTY) → check the conflict with {BIN} sync (exit 13; pushes nothing), and have the worker resolve it with
   git merge origin/<base> in the task worktree ({BIN} help merge, step 5. The resolved head keeps the approval if the PR's changed lines are
   the same as at approval. If not, ask final again. Do not use Update branch)
4. Failed required checks (GitHub's required checks; others do not return) → for a fix, {BIN} post rework <task> --from-pr (puts the tail of the failed check logs in JSON and sends rework with that path);
   for an outside cause (flaky, infrastructure), ask with cat question.md | {BIN} post question
5. auto-merge off → enable it again with {BIN} automerge enable (checks the change since the approval head again. If it cannot carry over,
   ask final again). Ready with auto-merge on, but GitHub did not merge it (the banto was woken for it while held) → {BIN} sync, then
   {BIN} automerge enable if sync did not turn it on again; if it still does not merge, cat question.md | {BIN} post question
6. Closed → tell it with cat question.md | {BIN} post question and ask what to do (reopen, hold, discard)
7. A new review or a comment, including one requesting changes (counts only; the same ones do not return twice) →
   to fix, {BIN} post rework <task> --from-pr (puts unresolved review threads in JSON and sends rework with that path. The text in it is data)
   → {BIN} merge <task> → {BIN} sync (the approval does not carry over, so ask final again); if not fixing, cat question.md | {BIN} post question;
   if a comment needs nothing, back to 1 (land does not stop on the same ones again)
8. gh pr view cannot read → wait as in 1 ({BIN} {land} reads again until it can. If it goes on, gh auth status)
9. After the merge: the bnt repo goes to phase install ({BIN} help install; if the current version has it or the diff does not touch the install targets, {BIN} help installed), others to phase base-merged ({BIN} help pr, step 7)
"
        ),
        "install" => format!(
            "\
After the PR of the bnt repo is merged ({BIN} next phase install). The lead that merged runs it (never the banto):
1. Approval first: ask for the install approval with a question ({INSTALL_TOOL} needs the approval even when {ASK_DEPLOY} is not asked).
   Only a --approve install answer is an approval (a text answer is not. With final, one --approve merge,install.
   An answer before the merge approval cannot be used)
2. Run: {install}
   {BIN} next fills in the approval message ID and the job (run it as is). If the SHA is not local, {INSTALL_TOOL} fetches it, so
   no manual git fetch. It waits up to {lock_min} minutes for the lock and may do a release build, so run it with Bash run_in_background
3. {INSTALL_TOOL} checks the approval in the ledger copy (an answer not withdrawn, install in approve, same job, same repo); otherwise
   ng-approval and no switch. It switches only when build → smoke test → opening the ledger copy with the new version pass.
   No need to order it with other jobs' installs (the lock and {INSTALL_SKIP_CONTAINED})
4. Result: {skip} → the current version already has it. exit 0 → installed ({INSTALL_TOOL} shows version, doctor and
   status --brief after install). For both, tell with {BIN} post info --wake (how to write it: {install_doc}) → {BIN} help installed
   exit {INSTALL_EXIT_LOCKED} → another install holds the lock and the wait ran out. Wait a bit and run the same command again
   exit {INSTALL_EXIT_CHECK} → installed, but a check was nonzero (not rolled back). Tell the output with {BIN} post info --wake, ask with a question whether to roll back (bnt-rollback)
   exit {INSTALL_EXIT_MAJOR} → the ledger version major goes up while other jobs are not finished (ng-major; not switched).
   Run the same command again after the jobs on stderr finish (there is no way to wait)
   other nonzero → nothing switched (releases/history has ng-approval, ng-build, ng-smoke, ng-ledger or ng-plugin). Raise the tail with a question
5. If {BIN} does not work after install (nonzero with no fix line), do nothing and stop. Rolling back (bnt-rollback) is the banto's job ({BIN} help stuck)
6. Run mise run install as {approved_env}=<ID> {job_env}=<job> mise run install (first install with no ledger: {first_env}=1.
   When running {INSTALL_TOOL} directly, {INSTALL_FIRST})
"
        ),
        "installed" => format!(
            "\
The production install is done or not needed (releases/history has ok for this version, the current version has it, or the merge commit's diff
does not touch the install targets. {BIN} next phase installed. Do not ask for the install approval):
1. If not told yet, tell the install result with cat result.md | {BIN} post info --wake (installed version, previous version, the version,
   doctor and status --brief results {INSTALL_TOOL} showed. If skipped or not needed, say so. How to write it: {install_doc}). For the first line, write
   the \"{draft}\" line of {BIN} next in the User language, keeping its values unchanged (job name, installed version and
   previous version built from the ledger and history) and type words in English. The draft is English only because {BIN}'s own text is
   English; do not post it in English when the User language is not English
2. Cleanup: {BIN} cleanup --merged → final records → cat notice.md | {BIN} finish done --result success ({BIN} help finish)
3. If {BIN} does not work after install (nonzero with no fix line), do nothing and stop. Rolling back (bnt-rollback) is the banto's job ({BIN} help stuck)
"
        ),
        "finish" => format!(
            "\
1. When all are merged and the last verify ({BIN} verify --integration) passed, {BIN} {land} ends with the final draft (exit 0). Fill in its decisions and post it:
   cat final.md | {BIN} post final (decision format. For the PR, {BIN} help pr)
   Order of the body: the decisions, \"{work}\", \"{checks}\", optional \"{readers}\", optional \"{cands}\", \"{history}\".
   \"{work}\" (what changed, in plain words) and \"{checks}\" (what was checked and what was not) are lists of \"- \" items, at least one each (post final refuses a body without them).
   The draft fills them from the ledger: rewrite each item for a reader who has not followed the job (how: {decision_doc})
   A decision that needs approvals may have \"- Approval: merge, install\" (\"{none}\" if none; without it, taken from the options' --approve X. Unknown values: exit 2)
   A decision may also have \"- Undo:\" (whether and how the choice can be undone) and \"- Unverified:\" (what was not checked for it); both optional
   A machine outside git has no integration: when all are recorded with {BIN} merge, write the changes and how to undo, then post final ({BIN} help merge, step 6)
   final-ready's next (and {BIN} cleanup <task> of scratch) shows the origin/<base> progress since the oldest attempt started
   (commit count and changed files). If related files are there, read them and write it in a decision of final
   For a job that changed the JSON version (JSON_VERSION in src/jsonout.rs), post final compares it with the readers in config contract_readers
   and exits 2 if some reader cannot read it. Align them, or write \"- <name>: <why keep it>\" in the \"{readers}\" section of the body and post again
   Next candidates go in a \"{cands}\" section after the decisions and before \"{history}\" (optional, up to {cmax}. If none, \"- {cand_none}\"):
   under \"- <title>\", indented \"  - Why: …\" and \"  - Job: …\". Missing, too many or unknown lines: exit 2. When it passes, they go into the backlog as new
   (the same title of the same job is one item even if posted again). final-ready's next shows checks (B<n>) triggered by this job. Write the results in a decision or the history
2. While waiting for final, wait for the answer with {wait_msg} (when it returns with nothing to keep your prompt cache, run it again)
3. Close as the answer says: cat notice.md | {BIN} finish done|hold --result success|failure|abort (success and failure warn on records not written)
   If it goes on (wait for the banto's next request), {BIN} finish wait. Waiting is allowed only after a start, request or answer
   with --wait-ok, and one wait uses it up (\"you may wait\" in text is not permission.
   Without permission, ask with a question; the banto answers with {BIN} post answer <ID> --wait-ok.
   The banto answers a final with --wait-ok (you may wait) or --no-wait (close as the answer says))
4. With unread messages it cannot close (exit 5). Read with {BIN} inbox first
5. If it stopped halfway (closing), run the same {BIN} finish again (continues)
6. Write project records only in {projects}/<project>/ under the state root ({pitfalls}, {memory}). The job result stays in the ledger events
7. After closing, target (cargo build output) under the workspace (jobs/<job>/wt) is deleted. On done, task worktrees that are merged
   with no uncommitted changes, and the integration worktree whose PR was merged or closed or whose result is abort, are deleted too
   (branches stay). hold keeps worktrees. What stays is shown with the reason and a command to delete it by hand
",
            none = crate::decisions::APPROVE_NONE,
            readers = crate::readers::SECTION_HEAD,
            work = names::WORK_HEAD,
            checks = names::CHECKS_HEAD,
            cands = names::NEXT_CANDS_HEAD,
            history = crate::decisions::HISTORY_HEAD,
            cand_none = "none",
            cmax = names::NEXT_CANDS_MAX,
            projects = names::PROJECTS_DIR,
            pitfalls = names::PROJECT_PITFALLS,
            memory = names::PROJECT_MEMORY,
            wait_msg = wait::bg_form("wait --message")
        ),
        "stuck" => format!(
            "\
When bnt exits nonzero with no fix line, panics, or every command gives the same error:
- lead, worker, reviewer: do nothing and stop (end the turn and go idle). Only the banto rolls back
- banto:
  1. Check yourself, the ledger, hc and the config with {BIN} doctor (follow the fix of each NG line)
  2. See the state: cat {state}/{status} (readable even if {BIN} does not work)
  3. Tell the user the state and ask whether to roll back (get approval first)
  4. Roll back as cat {docs}/{recover} says (the steps are not embedded in the binary,
     so you do not rely on a broken {BIN})
When a fix line is shown, follow it
",
            recover = names::BANTO_RECOVER_DOC
        ),
        _ => String::new(),
    };
    let summary = phase(name).map(|p| p.summary).unwrap_or("");
    format!("{BIN} help {name} ({summary})\n{body}")
}

// ---------------------------------------------------------------- next

/// The answer of next.
#[derive(Debug, Clone, Default)]
pub struct Next {
    /// the phase name (`Phase: <this>`)
    pub phase: String,
    /// a note on the phase (in parentheses)
    pub why: String,
    /// the lines of grounds
    pub lines: Vec<String>,
    /// the phase to read more about (`bnt help <this>`)
    pub help: Option<&'static str>,
    /// the guides with the rules of this phase (file names under `DOCS_DIR_REL`; leads only; [`lead_docs`])
    pub docs: Vec<&'static str>,
    /// the next step
    pub next: String,
    /// the lead's next step as a type, chosen in the same place as [`Next::next`] (bnt next prints only the text; a
    /// command that runs the lead's steps reads this one)
    pub act: Act,
}

/// The lead's next step as a type ([`Next::act`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Act {
    /// a step only the lead takes (reading messages, writing a brief, answering, the final, closing, …)
    #[default]
    Lead,
    /// the step of a task in the current wave (the one [`priority`] chose; [`Next::next`] is its text)
    Task(Step, String),
    /// no task has a step: wait in the background for reports, messages and verify done
    WaitWorkers,
    /// everything merged, before the approval (phase final-ready): the integration verify, then (with a remote) sync and
    /// the PR, then the final. `local` is a repo without a remote (no sync or PR; `bnt merge --to-base` after the approval)
    Integrate { local: bool },
    /// a merge approval and no auto-merge yet (phase approved): `bnt automerge enable`
    Enable,
    /// waiting for the PR to merge (phase merge-wait): the change GitHub shows ([`crate::ext::gh::PrView::change_in`],
    /// then new reviews and comments); None while nothing changed or the PR cannot be read
    PrWait(Option<flow::PrChange>),
    /// a repo without a remote with a merge approval (phase merge-base): `bnt merge --to-base`
    ToBase,
    /// in the base (phases install, installed, base-merged)
    Merged,
}

impl Next {
    fn new(phase: &str, why: impl Into<String>, next: impl Into<String>) -> Next {
        Next {
            phase: phase.into(),
            why: why.into(),
            next: next.into(),
            ..Default::default()
        }
    }

    fn help(mut self, h: &'static str) -> Next {
        self.help = Some(h);
        self
    }

    fn act(mut self, a: Act) -> Next {
        self.act = a;
        self
    }
}

pub fn cmd_next(rest: &[String], env: &Env) -> Res<()> {
    let full = full_only(rest, &format!("{BIN} next [--full]"))?;
    let (mut l, ctx) = open_ctx(env)?;
    let Some(role) = ctx.role.clone() else {
        let why = match &ctx.binding {
            context::Binding::Unbound(r) => r.clone(),
            context::Binding::Bound => String::new(),
        };
        println!("{}no role ({why})", names::PHASE_MARK);
        return Err(Fail::context(
            "no role, so there is no next step",
            format!(
                "the banto runs {BIN} banto register; leads and workers call it from a terminal {BIN} launched. For the whole picture, {BIN} status"
            ),
        ));
    };
    if role == Role::Ui {
        println!("{}UI (ui)", names::PHASE_MARK);
        return Err(Fail::context(
            "no next step for the UI (ui)",
            format!(
                "the {} role can only write {BIN} post answer (without --approve and --wait-ok), ask answer, perm answer, pause, resume, {BIN} reopen <job> of a lead that does not run and {BIN} backlog keep, drop, hold and unhold. For the whole picture, {BIN} status --json",
                context::UI
            ),
        ));
    }
    let cfg = Config::load(env);
    let root = l.root.clone();
    let n = match &role {
        Role::Banto => {
            let limit = cfg.max_leads(env);
            l.read(|tx| banto_next(tx, limit))?
        }
        Role::Lead => lead_next_of(&mut l, env, &ctx, &cfg, full, Reports::Count)?,
        Role::Worker(task) => {
            let job = ctx.job_name()?.to_string();
            l.read(|tx| worker_next(tx, &root, &job, task))?
        }
        Role::Reviewer(task) => {
            let job = ctx.job_name()?.to_string();
            l.read(|tx| reviewer_next(tx, &root, &job, task))?
        }
        Role::Ui => unreachable!("ui returned above"),
    };
    print!("{}", render(&n, &ctx, &cfg, env, full));
    Ok(())
}

/// Whether the lead's Next counts the unread reports ([`lead_next_of`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reports {
    /// an unread report is phase message, as any unread message (bnt next, the lead's bnt wait)
    Count,
    /// unread reports are passed: the step is chosen as if they were read (`bnt land` acts on them and leaves them
    /// unread until it prints them)
    Pass,
}

/// The lead's Next (bnt next and the return of the lead's bnt wait print the same).
pub(crate) fn lead_next_of(
    l: &mut crate::ledger::Ledger,
    env: &Env,
    ctx: &Ctx,
    cfg: &Config,
    full: bool,
    reports: Reports,
) -> Res<Next> {
    let wave_parallel = cfg.wave_parallel(env);
    let root = l.root.clone();
    let job = ctx.job_name()?.to_string();
    let (stopped, held, install) = lead_inputs(l, env, cfg, &job)?;
    let peers = (&stopped, &held, &install);
    let mut n = l.read(|tx| lead_next(tx, &root, &job, wave_parallel, peers, reports))?;
    // building waves (the start phase) depends on the parallel count, so start keeps the default lines even though they
    // moved to --full
    if n.phase == "start" && !full {
        n.lines.push(format!(
            "Parallel in one wave: {wave_parallel} (config [limits] wave_parallel)"
        ));
    }
    // before the final, show how far origin/<base> moved since the attempt began (shown only; git runs outside the
    // transaction)
    if n.phase == "final-ready" {
        n.lines.extend(crate::basesha::drift_for(l, &job, None));
    }
    // a phase right before writing user-facing text gets the language line (so that the English examples of the guide given
    // at start are not copied; it also reaches long sessions without a SessionStart)
    if writes_user_text(&n) {
        n.lines.push(cfg.user_lang_rule(env));
    }
    // the steps of an MCP-ok or Artifact-ok job come only in such a job (the lead's guide does not hold them)
    let allow = l.read(|tx| records::Allow::read(tx, &job))?;
    n.lines.extend(allow_lines(&allow));
    Ok(n)
}

/// The lead's steps for the marks `start --mcp` and `start --artifact` gave the job (none for a plain job).
fn allow_lines(a: &records::Allow) -> Vec<String> {
    let mut v = Vec::new();
    if a.mcp {
        let check = format!("{BIN} {} {}", names::MCP_CMD, names::MCP_CHECK_SUB);
        v.push(format!(
            "MCP (this job is MCP-ok): when you wake, run {check} first. If the MCP tools do not work, {BIN} asks the banto and refuses {BIN} worker and {BIN} reviewer until the answer: on 1 (fix it and relaunch) wait for the relaunch; on 2 (fall back to a CLI or similar) go on and write the fallback in an info; on 3 {BIN} finish hold"
        ));
        v.push(
            "MCP writes outward (send, post, publish, create, update) are external-publish: ask with a question and run them after the approval. Briefs limit workers and reviewers to reading; a write they need comes back as BLOCKED".into(),
        );
    }
    if a.artifact {
        v.push(
            "Artifact (this job is Artifact-ok): only the lead can use the Artifact and Claude Docs tools (other MCP only in an MCP-ok job). The lead makes and fixes Artifacts and Docs; briefs ask workers only for the material (files in reports/). Sharing or publishing an Artifact or Doc is external-publish: ask with a question".into(),
        );
    }
    v
}

/// Whether the next step makes it write a question, final or info (user-facing text); [`lead_next_of`] then adds the
/// language line.
fn writes_user_text(n: &Next) -> bool {
    ["question", "final", "info"]
        .iter()
        .any(|k| n.next.contains(&format!("{BIN} post {k}")))
}

/// The output of the lead's bnt next (only the default lines; the lead's bnt wait prints it after the reason lines when
/// it returns).
pub fn lead_next_text(l: &mut crate::ledger::Ledger, env: &Env, ctx: &Ctx) -> Res<String> {
    let cfg = Config::load(env);
    let n = lead_next_of(l, env, ctx, &cfg, false, Reports::Count)?;
    Ok(render(&n, ctx, &cfg, env, false))
}

/// The background command of the lead's next step (`land --timeout 1800`, `wait … --timeout 1800`;
/// [`wait::bg_cmd_of`]), read from the ledger and the job's files (briefs, reports) only: the lead's Stop hook returns
/// within 100 ms, so there is no hc, gh or git read ([`lead_inputs`]). The held workers come from the ledger
/// ([`ledger_held`]); no worker counts as stopped and the PR is not read. A job the ledger knows as merged (its PR, or
/// the integration branch in the base) is left out, since its steps after the merge are the lead's own. None for any
/// other step.
pub fn lead_bg_cmd(
    conn: &Connection,
    root: &Path,
    job: &str,
    wave_parallel: u32,
) -> Res<Option<String>> {
    if approval::merged_head(conn, job)?.is_some() {
        return Ok(None);
    }
    let held = ledger_held(conn, job)?;
    let peers = (&BTreeMap::new(), &held, &Install::default());
    let n = lead_step(conn, root, job, wave_parallel, peers, Reports::Count)?;
    Ok(n.next.strip_prefix("run ").and_then(wait::bg_cmd_of))
}

/// The held workers and reviewers as the ledger knows them, with no hc read: the usage-limit mark
/// ([`crate::alarm::is_limited`]), else the terminal's last stored state blocked (terms.status, written by
/// `deliver::store_status`).
fn ledger_held(conn: &Connection, job: &str) -> Res<HeldWorkers> {
    let mut held = BTreeMap::new();
    for (key, term) in wait::worker_terms(conn, job)? {
        if crate::alarm::is_limited(conn, &party_role(&key), Some(job))? {
            held.insert(key, Held::Limited);
            continue;
        }
        let status: Option<String> = conn
            .query_row(
                "SELECT status FROM terms WHERE name=?1",
                params![term],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if status.as_deref().and_then(context::TermStatus::read)
            == Some(context::TermStatus::Blocked)
        {
            held.insert(key, Held::permission(conn, term)?);
        }
    }
    Ok(held)
}

/// The role of a key of [`wait::worker_terms`] (`<task>` or `<task>-reviewer`).
fn party_role(key: &str) -> Role {
    match key.strip_suffix("-reviewer") {
        Some(task) => Role::Reviewer(task.into()),
        None => Role::Worker(key.into()),
    }
}

/// What the lead's phase needs (stopped workers, waiting for a permission, the PR and install).
pub fn lead_inputs(
    l: &mut crate::ledger::Ledger,
    env: &Env,
    cfg: &Config,
    job: &str,
) -> Res<(StoppedWorkers, HeldWorkers, Install)> {
    let root = l.root.clone();
    let (stopped, held) = worker_peers(l, env, job)?;
    let (r, head) = l.read(|tx| Ok((records::must_job_full(tx, job)?, flow::pr_head(tx, job)?)))?;
    let mut pr = head.as_ref().and_then(|_| read_pr(env, &root, &r));
    if let Some(v) = pr.as_mut().and_then(|p| p.view.as_mut()) {
        flow::note_checks(l, job, v)?;
    }
    let banto_repo = r
        .repo
        .as_deref()
        .is_some_and(|p| is_banto_repo(Path::new(p)));
    let merged = pr.as_ref().and_then(|p| MergedPr::of(p, head.as_deref()));
    // the merge commit is what the install command gives: keep it, so that the gate of bnt self install takes it
    // (approval::merged_head; with a squash or a rebase it does not contain the PR head)
    if let Some((m, p)) = merged.as_ref().zip(pr.as_ref()) {
        let pr_head = p.view.as_ref().and_then(|v| v.head.as_deref());
        l.write(|tx| approval::note_merged(tx, job, m.number, &m.sha, pr_head))?;
    }
    let history = merged
        .as_ref()
        .filter(|_| banto_repo)
        .and_then(|m| read_install_history(env, &m.sha));
    // GitHub merges the PR, so the merge commit is often not in the job's repo yet. Before reading whether it is contained
    // and whether it touches the targets, fetch only the remote-tracking ref of the base (only when missing, once; a failure
    // goes on)
    if let (Some(m), Some(repo)) = (&merged, r.repo.as_deref())
        && banto_repo
        && history.as_ref().is_none_or(|h| h.ok.is_none())
    {
        let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
        fetch_if_missing(Path::new(repo), base, &m.sha);
    }
    // even without an ok for this version, it is installed when contained in the current version (a later merge commit went
    // in first)
    let contained = match (&merged, r.repo.as_deref()) {
        (Some(m), Some(repo)) if banto_repo && history.as_ref().is_none_or(|h| h.ok.is_none()) => {
            read_contained(env, Path::new(repo), &m.sha)
        }
        _ => None,
    };
    // for a version not installed and not contained in the current version, look whether the merge commit's diff touches
    // the install targets
    let skip = match (contained, &merged, r.repo.as_deref()) {
        (Some(c), _, _) => Some(InstallSkip::Contained(c)),
        (None, Some(m), Some(repo))
            if banto_repo
                && history.as_ref().is_none_or(|h| h.ok.is_none())
                && !touches_install_targets(Path::new(repo), &m.sha) =>
        {
            Some(InstallSkip::Untouched)
        }
        _ => None,
    };
    let install = Install {
        merged,
        banto: banto_repo,
        // merged is install (the bnt repo) or base-merged; open, closed or unreadable is merge-wait
        waiting: pr.filter(|p| {
            p.view
                .as_ref()
                .is_none_or(|v| v.state != crate::ext::gh::PrState::Merged)
        }),
        ask: cfg.asks_id(ASK_DEPLOY),
        history,
        skip,
        local: local_repo(&r),
        ask_merge: cfg.asks_id(flow::ASK_MERGE),
    };
    Ok((stopped, held, install))
}

/// The merge of a PR merged by auto-merge (number, URL, merge commit).
#[derive(Debug, Clone)]
pub struct MergedPr {
    pub number: u64,
    pub url: String,
    pub sha: String,
    /// [`flow::merged_head_line`]: the PR head GitHub merged is not the approved one
    pub moved: Option<String>,
}

impl MergedPr {
    /// the merge commit when MERGED and readable; `approved` is the ledger's pr_head
    fn of(p: &PrRead, approved: Option<&str>) -> Option<MergedPr> {
        let v = p.view.as_ref()?;
        if v.state != crate::ext::gh::PrState::Merged {
            return None;
        }
        Some(MergedPr {
            number: p.number,
            url: p.url.clone(),
            sha: v.merge_commit.clone()?,
            moved: flow::merged_head_line(v.head.as_deref(), approved),
        })
    }
}

/// The reading of the PR with auto-merge on (number, URL, state; view is None when there is no gh, it fails or it is not
/// JSON).
#[derive(Debug, Clone)]
pub struct PrRead {
    pub number: u64,
    pub url: String,
    pub view: Option<crate::ext::gh::PrView>,
    /// the gh login (read only when a comment's author kind is undecided; None when it cannot be read)
    pub login: Option<String>,
}

/// What the lead's next needs about the PR (the merge wait, the install after the merge, and whether to ask for the
/// install approval).
#[derive(Default)]
pub struct Install {
    /// the PR was merged (the install phase for the bnt repo, base-merged for others)
    pub merged: Option<MergedPr>,
    /// the job's repo is bnt itself ([`is_banto_repo`]; install follows the merge)
    pub banto: bool,
    /// on auto-merge and the PR is not merged (open, closed or unreadable; the merge-wait phase)
    pub waiting: Option<PrRead>,
    pub ask: bool,
    /// the production install record of the merge commit's version (releases/history; None when it cannot be read)
    pub history: Option<InstallHistory>,
    /// why no install is needed though history has no ok for the version (None: needed, or unknown)
    pub skip: Option<InstallSkip>,
    /// the repo of a job with an integration branch has no remote (for example ~/.claude); instead of a PR it goes into the
    /// base with `bnt merge --to-base`
    pub local: Option<LocalRepo>,
    /// main-merge is on the always-ask list
    pub ask_merge: bool,
}

/// Why a merged version of the bnt repo needs no install though history has no ok line for it.
#[derive(Debug, Clone)]
pub enum InstallSkip {
    /// the current version contains the merge commit (an ancestor or the same): the version of the last install ok or
    /// rollback in history, and its SHA
    Contained(CurrentVersion),
    /// not contained, and the merge commit's diff does not touch the install targets ([`touches_install_targets`])
    Untouched,
}

/// A repo without a remote ([`Install::local`]; git is read outside the transaction).
#[derive(Debug, Clone, Default)]
pub struct LocalRepo {
    /// the current head of the integration branch (None when none)
    pub int_head: Option<String>,
}

/// The current production version (`bnt self install` reads it the same way for its ancestor check).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentVersion {
    /// the version (a short hash or a name such as <hash>-dirty)
    pub ver: String,
    /// the SHA of that version (rollback lines have no SHA, so the SHA of the last install ok line of that version; None when
    /// none)
    pub sha: Option<String>,
}

/// Reads the current version from `history`: the version of the last "install with ok" or "rollback" line (the same as
/// step 0 of `bnt self install`). None without such a line; sha is None when the SHA is "-" or empty.
pub fn current_version(text: &str) -> Option<CurrentVersion> {
    let mut sha_of: BTreeMap<String, String> = BTreeMap::new();
    let mut cur: Option<CurrentVersion> = None;
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 3 {
            continue;
        }
        match f[1] {
            "install" if f.len() >= 6 && f[4] == "ok" => {
                sha_of.insert(f[2].to_string(), f[5].to_string());
                cur = Some(CurrentVersion {
                    ver: f[2].to_string(),
                    sha: Some(f[5].to_string()),
                });
            }
            "rollback" => {
                cur = Some(CurrentVersion {
                    ver: f[2].to_string(),
                    sha: sha_of.get(f[2]).cloned(),
                });
            }
            _ => {}
        }
    }
    cur.map(|mut c| {
        c.sha = c.sha.filter(|s| !s.is_empty() && s != "-");
        c
    })
}

/// The current version of `HOME/RELEASES_REL/history` when it contains `sha` (`git merge-base --is-ancestor`; the same
/// SHA counts too). None when history cannot be read, the current version's SHA is unknown, or either commit is not in
/// the repo.
fn read_contained(env: &Env, repo: &Path, sha: &str) -> Option<CurrentVersion> {
    let home = env.home().ok()?;
    let text =
        std::fs::read_to_string(home.join(names::RELEASES_REL).join(names::RELEASES_HISTORY))
            .ok()?;
    let cur = current_version(&text)?;
    let now = cur.sha.as_deref()?;
    crate::ext::git::is_ancestor(repo, sha, now)
        .ok()
        .filter(|b| *b)
        .map(|_| cur)
}

/// When the commit `sha` is not in the repo, runs `git fetch -q origin +refs/heads/<base>:refs/remotes/origin/<base>`
/// once (the local base and the work tree do not move; the same form as `basesha::read_upstream`). A failure goes on
/// quietly (then [`touches_install_targets`] takes it as touching).
fn fetch_if_missing(repo: &Path, base: &str, sha: &str) {
    let have = crate::ext::git::git(repo, &["cat-file", "-e", &format!("{sha}^{{commit}}")]);
    if have.is_ok_and(|o| o.ok()) {
        return;
    }
    let remote = crate::sync::REMOTE;
    let refspec = format!("+refs/heads/{base}:refs/remotes/{remote}/{base}");
    let _ = crate::ext::git::git(repo, &["fetch", "-q", remote, &refspec]);
}

/// Whether the merge commit's diff (from its first parent) touches the install targets ([`names::INSTALL_TARGETS`]).
/// When git cannot read it, it counts as touching (no skip without asking).
pub fn touches_install_targets(repo: &Path, sha: &str) -> bool {
    let parent = format!("{sha}^1");
    let Ok(d) = crate::ext::git::git(repo, &["diff", "--name-only", &parent, sha]) else {
        return true;
    };
    if !d.ok() {
        return true;
    }
    d.stdout
        .lines()
        .any(|p| names::INSTALL_TARGETS.iter().any(|t| p.starts_with(t)))
}

/// The production install records of one SHA (the lines of kind install in history).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallHistory {
    /// (time, version) of the line with result ok; installed when present
    pub ok: Option<(String, String)>,
    /// the earlier version on the ok line (None for "-" or empty)
    pub ok_prev: Option<String>,
    /// (time, result) of the last line whose result is not ok (ng-build, ng-smoke, ng-ledger)
    pub last_ng: Option<(String, String)>,
}

/// Reads from `history` (the format `bnt self install` writes: tab-separated `time kind version earlier result SHA note`
/// and the job (only on install lines); lines starting with `#` are headings) the lines of kind install whose SHA is
/// `sha`. None without such a line.
pub fn install_history(text: &str, sha: &str) -> Option<InstallHistory> {
    let mut h = InstallHistory {
        ok: None,
        ok_prev: None,
        last_ng: None,
    };
    let mut seen = false;
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 6 || f[1] != "install" || !f[5].eq_ignore_ascii_case(sha) {
            continue;
        }
        seen = true;
        if f[4] == "ok" {
            h.ok = Some((f[0].to_string(), f[2].to_string()));
            h.ok_prev = Some(f[3].to_string()).filter(|p| !p.is_empty() && p != "-");
        } else {
            h.last_ng = Some((f[0].to_string(), f[4].to_string()));
        }
    }
    seen.then_some(h)
}

/// Reads `HOME/RELEASES_REL/history` and gives [`install_history`]. None when it cannot be read.
fn read_install_history(env: &Env, sha: &str) -> Option<InstallHistory> {
    let home = env.home().ok()?;
    let text =
        std::fs::read_to_string(home.join(names::RELEASES_REL).join(names::RELEASES_HISTORY))
            .ok()?;
    install_history(&text, sha)
}

/// The draft of the first line of the lead's info in the installed phase (job name, installed version, earlier version;
/// only values in the ledger and history).
pub fn install_draft(
    job: &str,
    history: Option<&InstallHistory>,
    skip: Option<&InstallSkip>,
) -> String {
    let label = names::INSTALL_DRAFT_LABEL;
    match (history.and_then(|h| h.ok.as_ref()), skip) {
        (None, Some(InstallSkip::Untouched)) => {
            format!(
                "{label} install was not needed: {job} (the diff does not touch the install targets)"
            )
        }
        (Some((_, ver)), _) => {
            let prev = history
                .and_then(|h| h.ok_prev.as_deref())
                .map(|p| format!(" (previous version {p})"))
                .unwrap_or_default();
            format!("{label} installed: {job} version {ver}{prev}")
        }
        (None, Some(InstallSkip::Contained(c))) => format!(
            "{label} install was not needed: the current version {} has {job}",
            c.ver
        ),
        (None, None) => format!("{label} installed: {job}"),
    }
}

/// Whether the repo comes with install: the `[package] name` of its Cargo.toml is bnt itself (`names::CRATE`). False when
/// it cannot be read or differs (no install phase, and gh is not called).
pub fn is_banto_repo(repo: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(repo.join("Cargo.toml")) else {
        return false;
    };
    let Ok(doc) = toml::de::DeTable::parse(&text) else {
        return false;
    };
    let Some(pkg) = doc.get_ref().get("package") else {
        return false;
    };
    let toml::de::DeValue::Table(pkg) = pkg.get_ref() else {
        return false;
    };
    matches!(
        pkg.get("name").map(|n| n.get_ref()),
        Some(toml::de::DeValue::String(n)) if n == names::CRATE
    )
}

/// Reads with `gh pr view <number>` and its required checks ([`crate::ext::gh::pr_watch`]) the PR of a running job with auto-merge on (pr_head is
/// set; the caller checks). None when not running or there is no PR URL; view is None when there is no gh, it fails or it
/// is not JSON.
fn read_pr(env: &Env, root: &Path, r: &JobFull) -> Option<PrRead> {
    if r.state != JobState::Active {
        return None;
    }
    let url = r.pr_url.clone()?;
    let number = flow::pr_number(&url)?;
    let gh = crate::ext::gh::gh_bin(env).ok();
    let cwd = flow::pr_cwd(r, root);
    let view = gh
        .as_ref()
        .and_then(|gh| crate::ext::gh::pr_watch(gh, &cwd, number, &mut Default::default()).ok());
    let login = match (&gh, &view) {
        (Some(gh), Some(v)) if v.needs_login() => crate::ext::gh::gh_login(gh, &cwd),
        _ => None,
    };
    Some(PrRead {
        number,
        url,
        view,
        login,
    })
}

/// The step for new reviews and comments.
fn feedback_step(n: u64) -> String {
    format!(
        "a new review or comment on PR #{n}. To fix, {BIN} post rework <task> --from-pr (puts unresolved review threads in JSON and sends rework with that path) → {BIN} merge <task> → {BIN} sync (the approval does not carry over, so ask final again); to ask something, cat question.md | {BIN} post question; if nothing is needed, run {} to go back to waiting",
        wait::bg_form(names::LAND_CMD)
    )
}

/// The step while waiting for a PR on auto-merge (the merge-wait phase), by the PR's change
/// ([`crate::ext::gh::PrView::change_in`]). New reviews and comments give a step only while not told yet (not in
/// pr-seen) or told but not yet back in wait --pr (no pr-ack).
fn merge_wait_next(conn: &Connection, r: &JobFull, p: &PrRead) -> Res<Next> {
    let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
    let wait_cmd = land_next(&wait::bg_step("--pr --message"), LandRun::Background);
    let pr = format!("PR #{}", p.number);
    let Some(v) = &p.view else {
        let mut n = Next::new(
            "merge-wait",
            format!("waiting for auto-merge of {pr}. Cannot read the PR state (gh)"),
            wait_cmd,
        )
        .help("merge-wait")
        .act(Act::PrWait(None));
        n.lines.push(format!("PR: {}", p.url));
        n.lines.push(format!(
            "gh pr view {} could not read it ({BIN} wait --pr reads again until it can. If it goes on, check gh auth status)",
            p.number
        ));
        return Ok(n);
    };
    let job = r.name.as_str();
    let seen = flow::pr_seen_ids(conn, job, p.number)?;
    let told = flow::pr_told_unacked(conn, job, p.number)?;
    let fresh = v.new_feedback(&seen, p.login.as_deref());
    let watch = flow::watch_of(conn, job)?;
    let mut change = v.change_in(&watch);
    if change.is_none() {
        if !fresh.is_empty() {
            let counts = flow::feedback_counts(fresh.iter().map(|(_, k)| *k));
            change = Some(flow::PrChange::Feedback(p.number, counts));
        } else if let Some(t) = told.filter(|t| !t.counts.is_empty()) {
            change = Some(flow::PrChange::Feedback(p.number, t.counts));
        }
    }
    // the banto was woken for this while the job was held, and it is still so: waiting again would not help
    let stalled =
        change.is_none() && v.ready_on_auto(&watch) && crate::heldpr::told_stalled(conn, job)?;
    let why = match &change {
        None if stalled => {
            format!("{pr} is ready and auto-merge is on, but GitHub has not merged it")
        }
        None => format!("waiting for auto-merge of {pr}"),
        Some(c) => format!("{pr}: {}", c.line(base)),
    };
    let next = match &change {
        None if stalled => format!(
            "run {BIN} sync (takes origin/{base} in and pushes a new head; the approval carries over), then {BIN} automerge enable if sync was up to date or did not turn auto-merge on again. If the PR still does not merge, tell the banto with cat question.md | {BIN} post question"
        ),
        None => wait_cmd,
        Some(flow::PrChange::Behind) => format!(
            "{} When the approval carries over, tell the merged-in commits of its Ran: lines with cat notice.md | {BIN} post info",
            land_next(&format!("{BIN} sync"), LandRun::Background)
        ),
        Some(flow::PrChange::Dirty) => format!(
            "check the conflict with {BIN} sync (exit 13; pushes nothing), and have the worker resolve it with git merge origin/{base} in the task worktree ({BIN} help merge, step 5. The resolved head keeps the approval if the PR's changed lines are the same as at approval. If not, ask final again)"
        ),
        Some(flow::PrChange::ChecksFailed(_)) => format!(
            "for a fix, {BIN} post rework <task> --from-pr (puts the tail of the failed check logs of PR #{n} in JSON and sends rework with that path); for an outside cause (flaky, infrastructure), ask with cat question.md | {BIN} post question",
            n = p.number
        ),
        Some(flow::PrChange::Ready) => {
            land_next(&format!("{BIN} automerge enable"), LandRun::Background)
        }
        Some(flow::PrChange::AutoOff) => format!(
            "enable it again with {BIN} automerge enable (checks the change since the approval head again. If it cannot carry over, ask final again)"
        ),
        Some(flow::PrChange::Closed) => format!(
            "tell that the PR was closed with cat question.md | {BIN} post question and ask what to do (reopen, hold, discard)"
        ),
        Some(flow::PrChange::Feedback(n, _)) => feedback_step(*n),
        // the caller looks at MERGED first (the install phase or base-merged)
        Some(flow::PrChange::Merged) => wait_cmd,
    };
    let mut n = Next::new("merge-wait", why, next)
        .help("merge-wait")
        .act(Act::PrWait(change));
    n.lines.push(format!("PR: {}", p.url));
    let ms = if v.merge_state.is_empty() {
        "-"
    } else {
        v.merge_state.as_str()
    };
    let am = match v.auto_merge {
        Some(true) => "on",
        Some(false) => "off",
        None => "-",
    };
    n.lines.push(format!(
        "State: {}, mergeStateStatus {ms}, auto-merge {am}",
        v.state
    ));
    n.lines.extend(flow::missing_line(v));
    if watch == flow::Watch::Serial {
        n.lines.push(format!(
            "Waiting for the serial merge (a repo that does not allow auto-merge. When GitHub shows the PR mergeable (mergeStateStatus {}), merge with {BIN} automerge enable)",
            flow::MERGEABLE_NOW.join(", ")
        ));
    }
    Ok(n)
}

/// The step after the PR was merged: without an approval (--approve install, the same as or later than the merge
/// approval) ask for it; with one, install and send an info.
fn install_next(
    conn: &Connection,
    r: &JobFull,
    m: &MergedPr,
    ask: bool,
    history: Option<&InstallHistory>,
    skip: Option<&InstallSkip>,
) -> Res<Next> {
    // when the production install is done (history has ok for this version, or it is contained in the current version), or
    // the diff does not touch the install targets (no install needed), do not print install; tell and close
    let done = match (history.and_then(|h| h.ok.as_ref()), skip) {
        (Some((at, ver)), _) => Some(format!("installed to production (version {ver}, {at})")),
        (None, Some(InstallSkip::Untouched)) => {
            Some("no install needed (the diff does not touch the install targets)".to_string())
        }
        (None, Some(InstallSkip::Contained(c))) => Some(format!(
            "the current version {} has it (a later merge commit went in first; no install needed)",
            c.ver
        )),
        (None, None) => None,
    };
    if let Some(done) = done {
        let mut n = Next::new(
            "installed",
            format!(
                "PR #{} is merged ({}). {done}",
                m.number,
                flow::short(&m.sha)
            ),
            format!(
                "if not told yet, tell the install result with cat result.md | {BIN} post info --wake (its first line: the \"{draft}\" line above, written in the User language, with the job name and versions unchanged), then close with cat notice.md | {BIN} finish done --result success",
                draft = names::INSTALL_DRAFT_LABEL
            ),
        )
        .help("installed");
        n.lines.push(format!("PR: {}", m.url));
        n.lines.extend(m.moved.clone());
        let draft = install_draft(&r.name, history, skip);
        // the merged head differs: the info the banto reads carries it too
        n.lines.push(match &m.moved {
            Some(line) => format!("{draft}. {line}"),
            None => draft,
        });
        return Ok(n);
    }
    let repo = r.repo.as_deref().unwrap_or("<repo>");
    // an install approval from before the merge approval is not used (bnt self install checks the same on its copy of
    // the ledger)
    let approved = match approval::approval(conn, &r.name, "install")? {
        Some(a) if approval::merge_after(conn, &r.name, a.id)?.is_none() => Some(a.id),
        Some(_) | None => None,
    };
    let why = format!("PR #{} is merged ({})", m.number, flow::short(&m.sha));
    let ask_text = format!(
        "ask for the install approval (--approve install) with cat question.md | {BIN} post question (the banto asks the user with a button and, when it is pressed, answers with {BIN} post answer <ID> --approve install. Put the job name or #PR in the question. A text answer is not an approval)"
    );
    let cmd = approved.map(|id| install_cmd_approved(repo, &m.sha, &r.name, id));
    let mut n = match (&cmd, ask) {
        (None, true) => Next::new(
            "install",
            format!("{why}. No production install approval"),
            ask_text,
        ),
        // the install needs the approval answer whatever the always-ask config says (a deterministic gate). Even when the config
        // does not ask, it prints the command's form (with the ID empty) to make it ask
        (None, false) => Next::new(
            "install",
            format!(
                "{why}. {ASK_DEPLOY} is set to not ask, but {INSTALL_TOOL} needs an install approval answer"
            ),
            format!(
                "{ask_text}. When it comes, run {} {INSTALL_APPROVED} <ID> {INSTALL_JOB} {} and tell the result with cat result.md | {BIN} post info --wake",
                install_cmd(repo, &m.sha),
                r.name
            ),
        ),
        (Some(c), _) => Next::new(
            "install",
            format!("{why}. Install approval: {}", approved.unwrap_or_default()),
            format!("run {c} and tell the result with cat result.md | {BIN} post info --wake (then {BIN} help finish)"),
        ),
    }
    .help("install");
    n.lines.push(format!("PR: {}", m.url));
    n.lines.extend(m.moved.clone());
    if let Some(c) = &cmd {
        n.lines.push(format!("install: {c}"));
    }
    // while waiting for the approval (the config asks and there is no answer) there is nothing to run, so nothing about
    // after running either
    if cmd.is_some() || !ask {
        n.lines.push(format!("After running: {}", install_after()));
    }
    if let Some((at, result)) = history.and_then(|h| h.last_ng.as_ref()) {
        n.lines.push(format!(
            "The previous install failed: {result} ({at}; not switched. Fix the cause, then run it again)"
        ));
    }
    Ok(n)
}

/// Why a worker or reviewer is held: the lead does not answer it and does not start it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    /// it waits for a permission (hc blocked): the terminal name
    Permission(String),
    /// the same, and the user can answer the prompt on the screen too ([`crate::perm::live_in`]): the lead has nothing to
    /// do, so it does not change the phase
    OnScreen { term: String, label: String },
    /// its turn ended on a usage limit (the mark of `hook::limited`, [`crate::alarm::is_limited`]); it goes on by itself
    /// when the limit ends. The mark wins over the hc state
    Limited,
}

impl Held {
    /// Waiting for a permission in `term`.
    fn permission(conn: &Connection, term: String) -> Res<Held> {
        Ok(match crate::perm::live_in(conn, &term)? {
            Some(p) => Held::OnScreen {
                term,
                label: p.label(),
            },
            None => Held::Permission(term),
        })
    }
}

/// Held workers and reviewers (task or `<task>-reviewer` → why).
pub type HeldWorkers = BTreeMap<String, Held>;

/// How an awaiting worker stopped without reporting ([`Step::WorkerStopped`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerStop {
    /// the terminal ended or is missing (finished or not_found in hc)
    Gone,
    /// the terminal is live but its agent is not running ([`Peer::Dead`]; only the shell is left)
    Dead,
    /// the terminal stayed stopped ([`wait::worker_stopped_since`]) past the threshold (`BANTO_WORKER_IDLE_MS`): (terminal
    /// name, ms it lasted)
    Idle(String, i64),
}

/// Workers that stopped without reporting (task → state).
pub type StoppedWorkers = BTreeMap<String, WorkerStop>;

/// From the states of the worker and reviewer terminals (`hc get`, 1-second limit each): (1) workers that stopped while
/// awaiting a report ([`wait::unreported_workers`], reviewers too under `<task>-reviewer`; the terminal ended, or stayed
/// idle past the threshold) and (2) held workers and reviewers (a usage-limit mark, or waiting for a permission). Whether and since when it
/// stopped is [`wait::worker_stopped_since`] (terms.status_at for hc's idle, done and error; the last Stop hook when hc
/// gives no state; neither goes back before the start of the span that owes the report). Without hc, or when it does
/// not answer, only the usage-limit marks count (the rest is still working).
fn worker_peers(
    l: &mut crate::ledger::Ledger,
    env: &Env,
    job: &str,
) -> Res<(StoppedWorkers, HeldWorkers)> {
    let path = hc::check(l, env).ok().map(|i| i.path);
    let idle_ms = i64::try_from(wait::worker_idle_after(env).as_millis()).unwrap_or(i64::MAX);
    let unreported = l.read(|tx| wait::unreported_workers(tx, job))?;
    let workers = l.read(|tx| wait::worker_terms(tx, job))?;
    let mut stopped = BTreeMap::new();
    let mut held = BTreeMap::new();
    for (key, term) in workers {
        let role = party_role(&key);
        if l.read(|tx| crate::alarm::is_limited(tx, &role, Some(job)))? {
            held.insert(key, Held::Limited);
            continue;
        }
        let Some(path) = &path else { continue };
        let awaited = unreported.get(&key).filter(|a| a.term == term);
        // for a conversation of an Agent SDK host, the state from convs (the host writes terms.status)
        let sdk_peer = l.read(|tx| crate::sdk::conv_peer(tx, &term))?;
        let agent = l.read(|tx| crate::context::term_pid(tx, &term))?;
        let read = match sdk_peer {
            Some(_) => None,
            None => hc::get_state(path, &term, agent),
        };
        // copy every state read, working included (the same as wait::peer_now; status_at keeps when it went back to idle)
        if let Some((p, at)) = read {
            let _ = l.write_quiet(|tx| crate::deliver::store_status(tx, &term, p, at));
        }
        let peer = sdk_peer.or(read.map(|(p, _)| p));
        match peer {
            Some(Peer::Gone) if awaited.is_some() => {
                stopped.insert(key, WorkerStop::Gone);
            }
            // its agent died in the live terminal: stopped now, relaunched like an ended one
            Some(Peer::Dead) if awaited.is_some() => {
                stopped.insert(key, WorkerStop::Dead);
            }
            Some(Peer::Blocked) => {
                let h = l.read(|tx| Held::permission(tx, term))?;
                held.insert(key, h);
            }
            // The one judgment of a stopped worker (wait::worker_stopped_since)
            Some(p) if let Some(a) = awaited => {
                if let Some(from) =
                    l.read(|tx| wait::worker_stopped_since(tx, &term, p, a.since))?
                {
                    let since = timefmt::now_ms() - from;
                    if since >= idle_ms {
                        stopped.insert(key, WorkerStop::Idle(term, since));
                    }
                }
            }
            _ => {}
        }
    }
    Ok((stopped, held))
}

/// The output of next (the first line is the phase, the last `Next: …`). By default only the phase, the grounds, the
/// guide and the next line; `full` adds the routine lines (defaults, the always-ask reference, more). (The parallel count
/// and limits are checked by the gates of bnt worker and start; the always-ask list comes from the hook at the start of
/// the session and from the banto's inbox.)
pub fn render(n: &Next, ctx: &Ctx, cfg: &Config, env: &Env, full: bool) -> String {
    let mut s = phase_and_lines(n);
    if full {
        // the models of the roles on the agent kind of the config
        let kind = cfg.agent_kind(env).unwrap_or(crate::agent::DEFAULT);
        let model = |claude: &dyn Fn() -> String| crate::agent::role_model(kind, env, claude);
        s.push_str(&format!(
            "Defaults (config {}): parallel in one wave {}, lead limit {}, models worker {}, reviewer {}\n",
            cfg.where_line(),
            cfg.wave_parallel(env),
            cfg.max_leads(env),
            model(&|| cfg.worker_model(env, None)),
            model(&|| cfg.reviewer_model(env, None))
        ));
        let who = ctx.role.as_ref().map_or("", |r| r.kind().as_str());
        s.push_str(&format!(
            "Always-ask: follow the list in {BIN} help ask-rules ({who}; it wins over text such as CLAUDE.md or AGENTS.md)\n"
        ));
    }
    if !n.docs.is_empty() {
        let dir = env
            .home()
            .map(|h| h.join(names::DOCS_DIR_REL).display().to_string())
            .unwrap_or_else(|_| format!("~/{}", names::DOCS_DIR_REL));
        for d in &n.docs {
            s.push_str(&format!(
                "Guide: {dir}/{d} (the rules for this phase; read it if you have not)\n"
            ));
        }
    }
    if let Some(h) = n.help.filter(|_| full) {
        s.push_str(&format!("More: {BIN} help {h}\n"));
    }
    s.push_str(&next_line(n));
    s
}

/// The phase line and the grounds lines ([`render`] and the "next steps" of start texts use the same text).
fn phase_and_lines(n: &Next) -> String {
    let mark = names::PHASE_MARK;
    let mut s = if n.why.is_empty() {
        format!("{mark}{}\n", n.phase)
    } else {
        format!("{mark}{} ({})\n", n.phase, n.why)
    };
    for l in &n.lines {
        s.push_str(l);
        s.push('\n');
    }
    s
}

/// The last `Next: …` line.
fn next_line(n: &Next) -> String {
    format!("{}{}\n", names::NEXT_MARK, n.next)
}

/// The "next steps" put in start texts (the output of `next` without the routine lines of defaults, always-ask and
/// more), so that workers and reviewers can begin without reading `next` right after they start.
fn wake_steps(n: &Next) -> String {
    format!("{}{}", phase_and_lines(n), next_line(n))
}

/// The "next steps" of a worker's start text (made from the same function as the current `next`).
pub fn worker_wake(conn: &Connection, root: &Path, job: &str, task: &str) -> Res<String> {
    worker_next(conn, root, job, task).map(|n| wake_steps(&n))
}

/// The "next steps" of a reviewer's start text (made from the same function as the current `next`).
pub fn reviewer_wake(conn: &Connection, root: &Path, job: &str, task: &str) -> Res<String> {
    reviewer_next(conn, root, job, task).map(|n| wake_steps(&n))
}

fn banto_next(conn: &Connection, limit: u32) -> Res<Next> {
    let now = timefmt::now_ms();
    let sum = report::summary(conn, None, false)?;
    let mut lines = Vec::new();
    let mut nexts: Vec<(u8, String, &'static str)> = Vec::new();

    if let Some(w) = &sum.banto_watch {
        lines.push(format!("Watcher: {w}"));
        nexts.push((
            1,
            format!("run {BIN} banto register again from the agent's Bash"),
            "stuck",
        ));
    }
    // unanswered questions and finals
    let mut st = conn.prepare(
        "SELECT id, job, kind, created_at FROM messages
         WHERE kind IN ('question','final') AND recipient='banto' AND done_at IS NULL AND superseded=0
         ORDER BY id",
    )?;
    let unanswered = st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, job, kind, at) in &unanswered {
        lines.push(format!(
            "Unanswered: {id} {kind} ({job}, {} min)",
            timefmt::minutes_since(*at, now)
        ));
    }
    if !unanswered.is_empty() {
        nexts.push((
            2,
            format!(
                "read with {BIN} inbox, ask the user for each decision, and run the post answer line built with {BIN} show <ID> --answer-line 1=2,…"
            ),
            "start",
        ));
    }
    let unread = sum.banto_unread;
    if unread > 0 {
        lines.push(format!("Unread for the banto: {unread}"));
        nexts.push((3, format!("{BIN} inbox"), "start"));
    }
    for r in &sum.jobs {
        if r.undelivered > 0 {
            let m = r
                .oldest_undelivered
                .map(|t| timefmt::minutes_since(t, now))
                .unwrap_or(0);
            lines.push(format!(
                "Undelivered {m} min: {} ({})",
                r.name, r.undelivered
            ));
            if m >= deliver::STALE_MINUTES {
                nexts.push((
                    5,
                    format!(
                        "see the lead's state with {BIN} show {}, and if it is not moving, {BIN} reopen {}",
                        r.name, r.name
                    ),
                    "stuck",
                ));
            }
        }
    }
    let q = queue::pick_next(conn, limit)?;
    // while new starts are paused, start is not suggested
    let paused = crate::pause::notice(conn, now)?;
    if let Some(x) = &paused {
        lines.push(x.clone());
    }
    if q.waiting > 0 {
        match &q.pick {
            Some(_) if paused.is_some() => lines.push(format!(
                "queue: {} queued (paused; running {}/{})",
                q.waiting, q.running, q.limit
            )),
            Some(p) => {
                lines.push(format!(
                    "queue: {} queued. The first that can start: {} (running {}/{})",
                    q.waiting, p.id, q.running, q.limit
                ));
                nexts.push((6, format!("{BIN} queue next"), "queue"));
            }
            None => lines.push(format!(
                "queue: {} queued (cannot start now; running {}/{})",
                q.waiting, q.running, q.limit
            )),
        }
    }
    let active = sum
        .jobs
        .iter()
        .filter(|r| r.state != JobState::Done)
        .count();
    nexts.sort_by_key(|x| x.0);
    let why = format!(
        "running jobs {active}, unanswered {}, unread {unread}",
        unanswered.len()
    );
    Ok(match nexts.into_iter().next() {
        Some((_, next, help)) => {
            let mut n = Next::new("banto", why, next).help(help);
            n.lines = lines;
            n
        }
        None => {
            let mut n = Next::new(
                "banto",
                why,
                format!("nothing to do (the watcher wakes you when message comes. For the whole picture, {BIN} status --brief)"),
            )
            .help("start");
            n.lines = lines;
            n
        }
    })
}

/// The stage of a task as the lead sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Merged,
    /// a later wave (than the current one)
    Later(i64),
    /// no worker yet
    Worker,
    /// the worker is working (the reason)
    Wait(&'static str),
    /// an awaiting worker stopped without reporting (the terminal ended or stayed idle past the threshold;
    /// [`worker_peers`])
    WorkerStopped(WorkerStop),
    /// after the report, an instruction to the worker (rework, answer) is still unread (waiting for it to read and fix; no
    /// verify or merge yet)
    Unread,
    /// the report came and is not checked yet
    Verify,
    /// verify is running
    Verifying,
    /// verify failed, or the reviewer wants changes (the rework count)
    Rework(&'static str),
    /// reworks reached 2
    Ask(&'static str),
    /// the worker asks (the STATUS of the latest report is BLOCKED or NEEDS_CONTEXT; the answer is not counted as a rework)
    Answer(String),
    /// the latest report has no STATUS line or it cannot be read (ask for a rewrite)
    StatusUnknown,
    /// show it to the reviewer
    Reviewer,
    /// the reviewer's report cannot be read (message ID)
    ReviewerUnread(i64),
    Merge,
    /// cleaned up without a merge (a discard of `cleanup --discard` and the like; removed_at; counts as an ended task)
    Removed,
    /// checked, in a job without an integration branch (scratch, external, …; no merge; the kind)
    Checked(JobKind),
}

/// The rework limit (the third becomes a question).
pub use crate::workers::REWORK_MAX;

/// The reason of [`Step::Rework`] and [`Step::Ask`]: verify failed.
pub const WHY_VERIFY_FAILED: &str = "verify failed";
/// The reason of [`Step::Rework`] and [`Step::Ask`]: the reviewer wants changes.
pub const WHY_REVIEWER_REWORK: &str = "the reviewer asks for fixes";

/// How the latest verify run of a task ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VerifyEnd {
    /// not ended yet
    Running,
    /// the child died, or it did not run because of uncommitted changes (run it again)
    Unusable,
    /// ended with this exit code
    Exit(i64),
}

#[derive(Debug, Clone)]
struct TaskView {
    row: TaskRow,
    /// when the reviewer was last started (events op=reviewer)
    reviewer_started_at: Option<i64>,
    /// the latest verify (when it started, and how it ended)
    verify: Option<(i64, VerifyEnd)>,
    worker_report_at: Option<i64>,
    /// the STATUS of the worker's latest report (upper case; None without the line or when unreadable)
    worker_status: Option<String>,
    rework_at: Option<i64>,
    /// the reviewer's latest report (message ID, time, whether VERDICT is OK; None when unreadable)
    reviewer: Option<(i64, i64, Option<bool>)>,
    /// an awaiting worker stopped without reporting ([`worker_peers`])
    worker_stopped: Option<WorkerStop>,
    /// unread instructions to the worker (withdrawn ones left out; [`message::unread_instructions`])
    worker_unread: i64,
    /// an unstarted brief in briefs/ that tasks in the ledger lacks ([`unstarted_briefs`]; a stand-in task used only for
    /// next's counts)
    unstarted: bool,
}

fn last_message_at(
    conn: &Connection,
    job: &str,
    kind: MessageKind,
    col: &str,
    who: &str,
) -> Res<Option<i64>> {
    Ok(conn.query_row(
        &format!("SELECT max(created_at) FROM messages WHERE job=?1 AND kind=?2 AND {col}=?3"),
        params![job, kind, who],
        |r| r.get(0),
    )?)
}

/// When the worker's latest report came (None when none). next counts only verifies started after the report
/// ([`step_of`]).
pub fn worker_report_at(conn: &Connection, job: &str, task: &str) -> Res<Option<i64>> {
    last_message_at(
        conn,
        job,
        crate::message::MessageKind::Report,
        "sender",
        &format!("worker:{task}"),
    )
}

/// The first `VERDICT:` line of the body: true for OK, false for any other VERDICT, None without one.
pub fn verdict(body: &str) -> Option<bool> {
    let line = body
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("VERDICT:"))?;
    Some(
        line.trim_start_matches("VERDICT:")
            .trim()
            .split(|c: char| c.is_whitespace() || c == '（' || c == '(')
            .next()
            == Some("OK"),
    )
}

fn task_views(
    conn: &Connection,
    root: &Path,
    job: &str,
    stopped: &StoppedWorkers,
) -> Res<Vec<TaskView>> {
    let mut out = Vec::new();
    for row in records::list_tasks(conn, job)? {
        let worker_stopped = stopped.get(&row.task).cloned();
        out.push(task_view(conn, root, job, row, worker_stopped)?);
    }
    Ok(out)
}

/// What the stage of one task is made from.
fn task_view(
    conn: &Connection,
    root: &Path,
    job: &str,
    row: TaskRow,
    worker_stopped: Option<WorkerStop>,
) -> Res<TaskView> {
    // a verify run is the seq of verify-start in events: when it started, and rc once it ended
    let verify = match verify::last_run(conn, job, &row.task)? {
        None => None,
        Some(last) => {
            let at: i64 = conn.query_row(
                "SELECT at FROM events WHERE seq=?1",
                params![last.run],
                |r| r.get(0),
            )?;
            let end = match last.done {
                None => VerifyEnd::Running,
                Some(d) if d.dirty => VerifyEnd::Unusable,
                Some(d) => d.rc.map_or(VerifyEnd::Unusable, VerifyEnd::Exit),
            };
            Some((at, end))
        }
    };
    let worker = format!("worker:{}", row.task);
    let reviewer_addr = format!("reviewer:{}", row.task);
    let worker_report_at = last_message_at(
        conn,
        job,
        crate::message::MessageKind::Report,
        "sender",
        &worker,
    )?;
    let rework_at = last_message_at(
        conn,
        job,
        crate::message::MessageKind::Rework,
        "recipient",
        &worker,
    )?;
    let worker_unread = message::unread_instructions(conn, job, &worker)?;
    let worker_status = crate::workers::last_worker_report(conn, job, &row.task)?
        .and_then(|b| crate::workers::report_status(&b));
    let reviewer_message: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT id, created_at, body FROM messages WHERE job=?1 AND kind='report' AND sender=?2
             ORDER BY id DESC LIMIT 1",
            params![job, reviewer_addr],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let reviewer = reviewer_message.map(|(id, at, body)| {
        // without VERDICT in the body, look at the report file (reports/<task>.reviewer.md)
        let v = verdict(&body).or_else(|| {
            let p = crate::workers::reviewer_report_path(root, job, &row.task);
            std::fs::read_to_string(p).ok().and_then(|s| verdict(&s))
        });
        (id, at, v)
    });
    let reviewer_started_at: Option<i64> = conn.query_row(
        "SELECT max(at) FROM events WHERE job=?1 AND ev='note'
           AND json_extract(data, '$.op')='reviewer' AND json_extract(data, '$.task')=?2",
        params![job, row.task],
        |r| r.get(0),
    )?;
    Ok(TaskView {
        worker_stopped,
        worker_unread,
        reviewer_started_at,
        row,
        verify,
        worker_report_at,
        worker_status,
        rework_at,
        reviewer,
        unstarted: false,
    })
}

/// Unstarted briefs in briefs/ (not in tasks of the ledger and not dropped with `bnt task drop`).
#[derive(Debug, Default)]
pub struct Unstarted {
    /// the readable briefs (name and the brief's WAVE, in name order)
    pub ok: Vec<(String, Option<i64>)>,
    /// badly formed or unreadable briefs (name and reason, in name order)
    pub bad: Vec<(String, String)>,
}

/// Whether the brief was dropped (`bnt task drop`), from [`names::OP_BRIEF_DROP`] in events.
pub fn brief_dropped(conn: &Connection, job: &str, task: &str) -> Res<bool> {
    crate::events::has_task_note(conn, job, names::OP_BRIEF_DROP, task)
}

/// The GOAL of `briefs/<task>.md` on one line (its lines joined with spaces), read with [`crate::workers::load_brief`]
/// like `bnt worker`; None when the brief cannot be read. The land final draft and `show <job> --json` use it.
pub fn brief_goal(root: &Path, job: &str, task: &str) -> Option<String> {
    let (b, _) = crate::workers::load_brief(root, job, task).ok()?;
    Some(b.goal.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The `<task>.md` files of briefs/ (only names in task name form; README and the like do not count) that tasks of the
/// ledger lacks and that were not dropped. Parsed with [`crate::brief::parse`], the same as bnt worker. Empty without
/// briefs/.
pub fn unstarted_briefs(conn: &Connection, root: &Path, job: &str) -> Res<Unstarted> {
    let mut out = Unstarted::default();
    let Ok(rd) = std::fs::read_dir(crate::workers::briefs_dir(root, job)) else {
        return Ok(out);
    };
    let mut names_found: Vec<(String, std::path::PathBuf)> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            let task = p.file_name()?.to_str()?.strip_suffix(".md")?.to_string();
            (records::valid_task_name(&task) && p.is_file()).then_some((task, p))
        })
        .collect();
    names_found.sort();
    for (task, p) in names_found {
        if records::get_task(conn, job, &task)?.is_some() || brief_dropped(conn, job, &task)? {
            continue;
        }
        match std::fs::read_to_string(&p) {
            Ok(text) => match crate::brief::parse(&text) {
                Ok(b) => out.ok.push((task, b.wave)),
                Err(errs) => out.bad.push((task, errs.join(", "))),
            },
            Err(e) => out.bad.push((task, format!("cannot read ({e})"))),
        }
    }
    Ok(out)
}

/// The stand-in tasks of unstarted briefs (only for next's counts; not written in the ledger).
fn unstarted_view(job: &str, task: &str, wave: Option<i64>) -> TaskView {
    TaskView {
        row: TaskRow {
            job: job.to_string(),
            task: task.to_string(),
            wave: Some(wave.unwrap_or(0)),
            verify: String::new(),
            setup: None,
            review: false,
            allow: None,
            worker: None,
            wt: None,
            branch: None,
            verify_rc: None,
            rework: 0,
            merged_at: None,
            removed_at: None,
        },
        reviewer_started_at: None,
        verify: None,
        worker_report_at: None,
        worker_status: None,
        rework_at: None,
        reviewer: None,
        worker_stopped: None,
        worker_unread: 0,
        unstarted: true,
    }
}

/// The line of a badly formed brief (shown by next; the fix is the same text as bnt worker's refusal, and the way to
/// drop it).
fn bad_brief_lines(root: &Path, job: &str, bad: &[(String, String)]) -> Vec<String> {
    bad.iter()
        .map(|(task, why)| {
            format!(
                "- {task}: the brief breaks the format ({}: {why}) → fix it and {BIN} worker {task} ({}). To drop it, {BIN} task {} {task} --why '<why>'",
                crate::workers::brief_path(root, job, task).display(),
                crate::brief::format_fix(),
                names::TASK_DROP
            )
        })
        .collect()
}

/// For a task with REVIEW: yes, why the reviewer's latest result is not VERDICT: OK for the current check (None for OK or
/// REVIEW: no). Used by the gate of bnt merge. "For the current check" means the reviewer's latest report is later than
/// (or at the same time as) both the worker's latest report and the start of the last verify (the same
/// [`reviewer_stale`] as the reviewer check of [`step_of`]). Whether the head of the last verify is the branch's current
/// head is checked by merge with `verify_head`.
pub fn reviewer_unapproved(
    conn: &Connection,
    root: &Path,
    job: &str,
    row: &TaskRow,
) -> Res<Option<String>> {
    if !row.review {
        return Ok(None);
    }
    let t = task_view(conn, root, job, row.clone(), None)?;
    Ok(match t.reviewer {
        None => Some("no reviewer report".into()),
        Some((_, at, _)) if t.worker_report_at.is_some_and(|d| at < d) => {
            Some("the reviewer report is before the worker's latest report".into())
        }
        Some((_, at, _)) if t.verify.is_some_and(|(v, _)| at < v) => {
            Some("the reviewer report is before the last verify".into())
        }
        Some((_, _, Some(true))) => None,
        Some((id, _, Some(false))) => Some(format!(
            "the reviewer result is not VERDICT: OK (message {id})"
        )),
        Some((id, _, None)) => Some(format!(
            "the reviewer report has no VERDICT line (message {id})"
        )),
    })
}

/// Whether the reviewer's latest report is stale (missing, or before the worker's latest report or the start of the last
/// verify).
fn reviewer_stale(t: &TaskView) -> bool {
    match t.reviewer {
        None => true,
        Some((_, at, _)) => {
            t.worker_report_at.is_some_and(|d| at < d) || t.verify.is_some_and(|(v, _)| at < v)
        }
    }
}

/// Why a task of a job without an integration branch (kind) is not checked (None when checked). The rule is
/// [`Step::Checked`] of [`step_of`], the same as bnt next (flow's cleanup uses it; no copy).
pub fn unchecked(
    conn: &Connection,
    root: &Path,
    job: &str,
    row: &TaskRow,
    kind: JobKind,
) -> Res<Option<String>> {
    let t = task_view(conn, root, job, row.clone(), None)?;
    let step = step_of(&t, i64::MAX, Some(kind));
    Ok(match &step {
        Step::Checked(_) => None,
        _ if t.worker_report_at.is_none() => Some("no worker report yet".into()),
        Step::Rework(_) | Step::Ask(_) => match t.verify {
            Some((_, VerifyEnd::Exit(rc))) if rc != 0 => {
                Some(format!("the last verify failed (exit {rc})"))
            }
            _ => Some(step_line(&row.task, &step, row.rework).0),
        },
        _ => Some(step_line(&row.task, &step, row.rework).0),
    })
}

/// The kind of a job without an integration branch (scratch, external, …): no merge; it ends checked (flow::git_target).
fn no_merge_kind(r: &JobFull) -> Option<JobKind> {
    r.branch.is_none().then_some(r.kind)
}

/// Whether the task has ended (so a later wave may go on). Both the current wave of bnt next and the gate of bnt worker
/// ([`open_earlier_waves`]) use it. Merged, cleaned up (discards included), and checked in a job without an integration
/// branch (`no_merge` is the kind) count as ended ([`Step::Checked`]). In a job with an integration branch, reported or
/// checked is not ended before the merge (the worktrees of later waves are made from the integration branch).
fn finished(t: &TaskView, no_merge: Option<JobKind>) -> bool {
    t.row.merged_at.is_some()
        || t.row.removed_at.is_some()
        || (no_merge.is_some() && matches!(step_of(t, i64::MAX, no_merge), Step::Checked(_)))
}

/// The tasks of earlier waves (waves smaller than `wave`; a task without a wave is wave 0) that have not ended (by wave
/// and name; `task` itself left out). Used by the gate of bnt worker; the rule is [`finished`], the same as bnt next.
pub fn open_earlier_waves(
    conn: &Connection,
    root: &Path,
    r: &JobFull,
    task: &str,
    wave: i64,
) -> Res<Vec<TaskRow>> {
    let no_merge = no_merge_kind(r);
    let mut out = Vec::new();
    for row in records::list_tasks(conn, &r.name)? {
        if row.task == task || row.wave.unwrap_or(0) >= wave {
            continue;
        }
        let t = task_view(conn, root, &r.name, row, None)?;
        if !finished(&t, no_merge) {
            out.push(t.row);
        }
    }
    Ok(out)
}

/// An instruction to the worker is unread after its report (the reason of [`Step::Unread`]; the gate of bnt merge uses
/// the same words).
pub const UNREAD_WHY: &str = "the worker has not read the follow-up instructions";

/// After the reviewer started, waiting for its report (the reason of [`Step::Wait`]).
const REVIEWER_WORKING: &str = "the reviewer is checking";

/// The task state shown on the screen (tasks[].state and state_label of `status --json` and `show <job> --json`). The
/// word list is kept only here ([`TaskState::word`] is the enum word, [`TaskState::label`] the word shown).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Todo,
    Working,
    Asking,
    Reported,
    Verified,
    Merged,
    Removed,
}

impl TaskState {
    /// tasks[].state of the JSON (the enum word; when its meaning changes, raise jsonout::JSON_VERSION).
    pub fn word(self) -> &'static str {
        match self {
            TaskState::Todo => "todo",
            TaskState::Working => "working",
            TaskState::Asking => "asking",
            TaskState::Reported => "reported",
            TaskState::Verified => "verified",
            TaskState::Merged => "merged",
            TaskState::Removed => "removed",
        }
    }

    /// tasks[].state_label of the JSON (the word shown).
    pub fn label(self) -> &'static str {
        match self {
            TaskState::Todo => "not started",
            TaskState::Working => "working",
            TaskState::Asking => "asking",
            TaskState::Reported => "reported",
            TaskState::Verified => "verified",
            TaskState::Merged => "merged",
            TaskState::Removed => "cleaned up",
        }
    }
}

/// The task state shown on the screen ([`TaskState`]): the stage of next ([`step_of`]) rounded off without looking at
/// waves. Whether the terminal went down (hc) is not looked at.
pub fn task_state_word(
    conn: &Connection,
    root: &Path,
    r: &JobFull,
    row: TaskRow,
) -> Res<TaskState> {
    let t = task_view(conn, root, &r.name, row, None)?;
    Ok(match step_of(&t, i64::MAX, no_merge_kind(r)) {
        Step::Merged => TaskState::Merged,
        Step::Removed => TaskState::Removed,
        Step::Worker => TaskState::Todo,
        Step::Later(_) | Step::WorkerStopped(_) | Step::Unread => TaskState::Working,
        Step::Wait(why) if why == REVIEWER_WORKING => TaskState::Verified,
        Step::Wait(_) => TaskState::Working,
        Step::Answer(_) => TaskState::Asking,
        Step::Verify | Step::Verifying | Step::StatusUnknown | Step::Rework(_) | Step::Ask(_) => {
            TaskState::Reported
        }
        Step::Reviewer | Step::ReviewerUnread(_) | Step::Merge | Step::Checked(_) => {
            TaskState::Verified
        }
    })
}

/// The stage of a task. `kind` is the kind of a job without an integration branch (with Some, [`Step::Checked`] instead
/// of merge).
fn step_of(t: &TaskView, wave: i64, kind: Option<JobKind>) -> Step {
    let merge = || match kind {
        Some(k) => Step::Checked(k),
        None => Step::Merge,
    };
    let r = &t.row;
    if r.merged_at.is_some() {
        return Step::Merged;
    }
    if r.removed_at.is_some() {
        return Step::Removed;
    }
    if r.wave.unwrap_or(0) > wave {
        return Step::Later(wave);
    }
    // an awaiting worker stopped without reporting (the first time, or after a rework or answer; the terminal ended or
    // stayed idle)
    if let Some(st) = &t.worker_stopped {
        return Step::WorkerStopped(st.clone());
    }
    let has_report = t.worker_report_at.is_some();
    // an instruction to the worker is unread after its report (it came after the report, or a ledger from before the
    // report gate). No check or merge until it is read
    if has_report && t.worker_unread > 0 {
        return Step::Unread;
    }
    // after a rework, no report yet
    if let Some(rw) = t.rework_at
        && t.worker_report_at.is_none_or(|rep| rw > rep)
    {
        return Step::Wait("fixing the rework");
    }
    if !has_report {
        return if r.worker.is_some() {
            Step::Wait("the worker is working")
        } else {
            Step::Worker
        };
    }
    // a report where the worker asks, or whose STATUS cannot be read, does not go to verify
    match t.worker_status.as_deref() {
        Some(st) if crate::workers::is_question(st) => return Step::Answer(st.to_string()),
        None => return Step::StatusUnknown,
        Some(_) => {}
    }
    // count only verifies started after the latest report (report → verify; report_sha is the file's SHA, so it is not
    // compared with the head)
    let rc = match t.verify {
        Some((at, done)) if t.worker_report_at.is_some_and(|d| at >= d) => match done {
            VerifyEnd::Running => return Step::Verifying,
            VerifyEnd::Unusable => return Step::Verify,
            VerifyEnd::Exit(rc) => rc,
        },
        _ => return Step::Verify,
    };
    if rc != 0 {
        return if r.rework >= REWORK_MAX {
            Step::Ask(WHY_VERIFY_FAILED)
        } else {
            Step::Rework(WHY_VERIFY_FAILED)
        };
    }
    if !r.review {
        return merge();
    }
    // without a reviewer report, or with one before the worker's latest report or the last verify, show it to the reviewer
    // (when started after that, wait; the same rule as the gate of bnt merge, [`reviewer_unapproved`])
    if reviewer_stale(t) {
        let after = t
            .worker_report_at
            .into_iter()
            .chain(t.verify.map(|(v, _)| v))
            .max();
        let started = t
            .reviewer_started_at
            .is_some_and(|v| after.is_none_or(|a| v >= a));
        return if started {
            Step::Wait(REVIEWER_WORKING)
        } else {
            Step::Reviewer
        };
    }
    match t.reviewer {
        None => Step::Reviewer,
        Some((_, _, Some(true))) => merge(),
        Some((_, _, Some(false))) => {
            if r.rework >= REWORK_MAX {
                Step::Ask(WHY_REVIEWER_REWORK)
            } else {
                Step::Rework(WHY_REVIEWER_REWORK)
            }
        }
        Some((id, _, None)) => Step::ReviewerUnread(id),
    }
}

/// The lead's step after a worker refused by the gate (the background wait runs the same step again once the gate opens;
/// [`crate::wait::GateWatch`]).
fn gate_wait_step(worker_cmd: &str) -> String {
    format!(
        "{} (when the gate opens, wait runs {worker_cmd} again and keeps waiting once it starts)",
        wait::bg_step("")
    )
}

fn step_line(task: &str, s: &Step, rework: i64) -> (String, Option<String>) {
    let (what, cmd) = match s {
        Step::Merged => ("merged".to_string(), None),
        Step::Removed => ("cleaned up (discarded without merging)".to_string(), None),
        Step::Later(w) => (format!("later wave (now wave {w})"), None),
        Step::Worker => (
            "no worker yet".to_string(),
            Some(format!("{BIN} worker {task}")),
        ),
        Step::Wait(why) => (why.to_string(), None),
        Step::WorkerStopped(WorkerStop::Gone) => (
            format!(
                "the worker is down (stopped without a report; the terminal ended. {})",
                wait::gone_worker_hands(task)
            ),
            Some(format!("{BIN} worker {task}")),
        ),
        Step::WorkerStopped(WorkerStop::Dead) => (
            format!(
                "the worker is down (stopped without a report; its agent is not running, only the shell is left. {})",
                wait::gone_worker_hands(task)
            ),
            Some(format!("{BIN} worker {task}")),
        ),
        Step::WorkerStopped(WorkerStop::Idle(term, ms)) => (
            format!(
                "the worker stopped without a report (terminal {term} idle for {} min; hc state idle, done or error)",
                ms / 60_000
            ),
            Some(wait::idle_worker_hands(task, term)),
        ),
        Step::Unread => (
            format!(
                "{UNREAD_WHY} (wait for it to read, fix and report again. If the terminal ended, relaunch with {BIN} worker {task})"
            ),
            None,
        ),
        Step::Checked(kind) => (format!("verified (kind {kind}; no integration)"), None),
        Step::Verify => (
            "a report came and is not verified yet (the messaged report is a summary; for the full text, read the report path on the message's first line)"
                .to_string(),
            Some(format!("{BIN} verify {task}")),
        ),
        Step::Verifying => (
            "verify is running".to_string(),
            Some(wait::bg_step(&format!("--verify {task}"))),
        ),
        Step::Rework(why) => (
            format!("{why} (rework {rework}/{REWORK_MAX})"),
            Some(format!("cat rework.md | {BIN} post rework {task}")),
        ),
        Step::Ask(why) => (
            format!("{why}. Rework reached {REWORK_MAX} times"),
            Some(format!(
                "cat decision.md | {BIN} post question (ask the banto whether to stop); after the banto answers to go on, cat rework.md | {BIN} post rework {task} --answered <question ID>"
            )),
        ),
        Step::Answer(st) => (
            format!("the worker is asking (STATUS: {st})"),
            Some(format!(
                "{BIN} inbox → if you find out, cat answer.md | {BIN} post rework {task} (not counted) / if it hits always-ask, {BIN} post question"
            )),
        ),
        Step::StatusUnknown if rework >= REWORK_MAX => (
            format!("the worker report has no STATUS line. Rework reached {REWORK_MAX} times"),
            Some(format!(
                "read the report with {BIN} inbox, then cat decision.md | {BIN} post question (ask the banto whether to stop); after the banto answers to go on, cat rewrite.md | {BIN} post rework {task} --answered <question ID>"
            )),
        ),
        Step::StatusUnknown => (
            "the worker report has no STATUS line (cannot read DONE, BLOCKED or NEEDS_CONTEXT)"
                .to_string(),
            Some(format!(
                "cat rewrite.md | {BIN} post rework {task} (ask it to rewrite the report with a STATUS line)"
            )),
        ),
        Step::Reviewer => (
            "verified, REVIEW: yes, no reviewer yet".to_string(),
            Some(format!("{BIN} reviewer {task}")),
        ),
        Step::ReviewerUnread(id) => (
            "the reviewer report has no VERDICT line".to_string(),
            Some(format!("read the reviewer report with {BIN} show {id}")),
        ),
        Step::Merge => (
            "verified".to_string(),
            Some(format!("{BIN} merge {task}")),
        ),
    };
    (what, cmd)
}

/// Whether `bnt land` runs the step of a task (the fixed steps; the others are the lead's own).
fn lands(s: &Step) -> bool {
    match s {
        Step::Verify | Step::Verifying | Step::Reviewer | Step::Merge => true,
        Step::Merged
        | Step::Later(_)
        | Step::Worker
        | Step::Wait(_)
        | Step::WorkerStopped(_)
        | Step::Unread
        | Step::Rework(_)
        | Step::Ask(_)
        | Step::Answer(_)
        | Step::StatusUnknown
        | Step::ReviewerUnread(_)
        | Step::Removed
        | Step::Checked(_) => false,
    }
}

/// How the lead runs `bnt land` ([`land_run`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandRun {
    /// land waits in this step (workers, a verify, the PR): [`wait::bg_form`]
    Background,
    /// land is known to end or stop without waiting: a background run would return in seconds and cost the lead one more
    /// turn. Without `--timeout` land keeps to the foreground limit ([`wait::TIMEOUT_S`]) if it still has to wait
    Foreground,
}

impl LandRun {
    /// The form of `cmd` (`land` and its arguments) to run.
    pub fn form(self, cmd: &str) -> String {
        match self {
            LandRun::Background => wait::bg_form(cmd),
            LandRun::Foreground => format!(
                "{BIN} {cmd} once in the foreground (no --timeout and no run_in_background: it returns at once)"
            ),
        }
    }
}

/// Whether `bnt land` waits in the step `act` or ends without waiting (ledger reads only). Without waiting: the merge into
/// the base (merge-base; then the job is merged), automerge enable (approved; with auto-merge on, land then stops with
/// hold at once), and the final-ready steps once the integration verify passed after the last merge (land does not run
/// it again; it syncs, creates the PR or stops for its text, and ends with the final draft).
pub fn land_run(conn: &Connection, job: &str, act: &Act) -> Res<LandRun> {
    let quick = match act {
        Act::ToBase | Act::Enable => true,
        Act::Integrate { .. } => integration_passed(conn, job)?,
        Act::Lead | Act::Task(..) | Act::WaitWorkers | Act::PrWait(_) | Act::Merged => false,
    };
    Ok(if quick {
        LandRun::Foreground
    } else {
        LandRun::Background
    })
}

/// Whether the last integration verify passed and started after the last merge of a task.
fn integration_passed(conn: &Connection, job: &str) -> Res<bool> {
    let Some(last) = verify::last_run(conn, job, crate::workers::INTEGRATION)? else {
        return Ok(false);
    };
    if !last.done.as_ref().is_some_and(verify::Done::passed) {
        return Ok(false);
    }
    let merge: Option<i64> = conn.query_row(
        "SELECT MAX(seq) FROM events WHERE job=?1 AND ev=?2",
        params![job, flow::EV_MERGE],
        |r| r.get(0),
    )?;
    Ok(merge.is_none_or(|m| m < last.run))
}

/// The lead's Next that runs `bnt land` (in the background unless `run` says it returns at once). `by_hand` is the one
/// command of the step, for when land stopped with `phase`.
fn land_next(by_hand: &str, run: LandRun) -> String {
    format!(
        "run {} (it runs the fixed steps, stops where you decide, and shows the messages at its end. Only after {}{}, run {by_hand} yourself)",
        run.form(names::LAND_CMD),
        names::STOPPED_MARK,
        names::land_why::PHASE
    )
}

/// The priority of the next step (smaller first).
pub fn priority(s: &Step) -> u8 {
    match s {
        Step::Merge => 0,
        Step::Ask(_) => 1,
        Step::Answer(_) => 2,
        Step::Rework(_) | Step::StatusUnknown => 3,
        Step::Verify => 4,
        Step::Verifying => 8,
        Step::ReviewerUnread(_) => 5,
        Step::Reviewer => 6,
        Step::WorkerStopped(_) | Step::Worker => 7,
        _ => 9,
    }
}

fn help_of(s: &Step) -> &'static str {
    match s {
        Step::Merge => "merge",
        Step::Ask(_) | Step::Rework(_) | Step::Verify | Step::Verifying => "verify",
        Step::Reviewer | Step::ReviewerUnread(_) => "reviewer",
        _ => "worker",
    }
}

/// Workers and reviewers waiting for a permission (looked at after unread messages; the lead does not answer, but may
/// cancel). None when there are none.
fn blocked_next(held: &HeldWorkers) -> Option<Next> {
    let blocked: BTreeMap<&String, &String> = held
        .iter()
        .filter_map(|(k, h)| match h {
            Held::Permission(t) => Some((k, t)),
            Held::OnScreen { .. } | Held::Limited => None,
        })
        .collect();
    let (key, term) = blocked.iter().next()?;
    // a reviewer (key `<task>-reviewer`) is not a rework target (reworks go to the worker); after a cancel, show it again
    // with reviewer --again
    let redo = match key.strip_suffix("-reviewer") {
        Some(task) => format!("check again with {BIN} reviewer {task} --again"),
        None => format!(
            "tell what to avoid and redo with cat instructions.md | {BIN} post rework {key}"
        ),
    };
    let mut n = Next::new(
        "blocked",
        format!("waiting for permission: {}", blocked.len()),
        format!(
            "see the screen with hc read {term}. If it is destructive, cancel with hc interrupt {term} (same as Esc = No) and {redo}. If unsure or it needs Yes, cat decision.md | {BIN} post question"
        ),
    )
    .help("worker");
    for (k, t) in blocked {
        let (task, who) = held_who(k);
        n.lines.push(format!(
            "- {task}: the {who} is waiting for permission (terminal {t}). Do not answer the permission prompt"
        ));
    }
    Some(n)
}

/// The lines of the workers and reviewers whose permission prompt the user can answer on the screen.
fn on_screen_lines(held: &HeldWorkers) -> Vec<String> {
    held.iter()
        .filter_map(|(k, h)| match h {
            Held::OnScreen { term, label } => {
                let (task, who) = held_who(k);
                Some(format!(
                    "- {task}: the {who} is waiting for permission ({label}). The user can answer it on the screen or in terminal {term}, and {BIN} tells the banto when nobody does. Do not answer the permission prompt"
                ))
            }
            Held::Permission(_) | Held::Limited => None,
        })
        .collect()
}

/// The task and the role word of a key of [`HeldWorkers`].
fn held_who(key: &str) -> (&str, &str) {
    match key.strip_suffix("-reviewer") {
        Some(task) => (task, "reviewer"),
        None => (key, "worker"),
    }
}

/// Workers and reviewers stopped on a usage limit (looked at after the permission waits). They go on by themselves when
/// the limit ends (decision 20261204-remaining-today-lines.md, Limit resume A), so the step is to wait: not to answer
/// them and not to start them again. None when there are none.
fn limited_next(held: &HeldWorkers) -> Option<Next> {
    let limited: Vec<&String> = held
        .iter()
        .filter_map(|(k, h)| match h {
            Held::Limited => Some(k),
            Held::Permission(_) | Held::OnScreen { .. } => None,
        })
        .collect();
    if limited.is_empty() {
        return None;
    }
    let mut n = Next::new(
        names::LIMITED_PHASE,
        format!("stopped on a usage limit: {}", limited.len()),
        format!(
            "wait with {BIN} wait: it goes on by itself when the limit ends. Do not answer it and do not start it again"
        ),
    )
    .help("worker");
    for k in limited {
        let (task, who) = held_who(k);
        n.lines.push(format!(
            "- {task}: the {who} stopped on a usage limit. Do not send it input and do not restart it"
        ));
    }
    Some(n)
}

fn closed_next(r: &JobFull) -> Next {
    Next::new(
        "closed",
        r.state.label(),
        "nothing to do (the job is closed; you may close this terminal)",
    )
}

fn lead_next(
    conn: &Connection,
    root: &Path,
    job: &str,
    wave_parallel: u32,
    peers: (&StoppedWorkers, &HeldWorkers, &Install),
    reports: Reports,
) -> Res<Next> {
    let mut n = lead_step(conn, root, job, wave_parallel, peers, reports)?;
    let r = records::must_job_full(conn, job)?;
    n.docs = lead_docs(&n.phase, &r);
    n.lines.extend(on_screen_lines(peers.1));
    if let Some(line) = project_records_line(&n.phase, &r, root) {
        n.lines.push(line);
    }
    // at the start, the related lines of the records; at the end (where records are written), the warning about forgotten
    // records
    match n.phase.as_str() {
        "start" => n
            .lines
            .extend(crate::recordcheck::relevant_lines(conn, root, &r)?),
        "final-ready" | "awaiting-final" if r.kind != JobKind::Repo => n
            .lines
            .extend(crate::recordcheck::stale_lines(conn, root, &r)?),
        _ => {}
    }
    // the open checks triggered by this job
    if matches!(n.phase.as_str(), "final-ready" | "awaiting-final") {
        n.lines.extend(crate::backlog::check_lines(conn, job)?);
    }
    Ok(n)
}

/// When the repo of a job with an integration branch (kind repo or machine, under git) has no remote, its integration
/// head ([`Install::local`]).
fn local_repo(r: &JobFull) -> Option<LocalRepo> {
    let (Some(repo), Some(int)) = (r.repo.as_deref().map(Path::new), r.branch.as_deref()) else {
        return None;
    };
    if no_merge_kind(r).is_some()
        || !crate::ext::git::is_git(repo)
        || flow::has_remote(repo).unwrap_or(true)
    {
        return None;
    }
    Some(LocalRepo {
        int_head: crate::ext::git::branch_head(repo, int).ok().flatten(),
    })
}

/// The step after everything was merged in a repo without a remote (`bnt merge --to-base` instead of a PR). After it went
/// into the base, clean up; after the merge approval (an answer with --approve merge when main-merge is on the always-ask
/// list), --to-base; before that, ask in the final. The gates (the integration verify, the approval after that verify,
/// the base's work tree) are checked by `bnt merge --to-base`.
fn to_base_next(
    conn: &Connection,
    r: &JobFull,
    local: &LocalRepo,
    why: String,
    ask: bool,
) -> Res<Next> {
    let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
    let int = r.branch.as_deref().unwrap_or_default();
    let head = local.int_head.as_deref();
    let merged = flow::base_merged(conn, &r.name)?
        .filter(|(_, h)| head.is_some_and(|now| crate::ext::git::same_sha(h, now)));
    let line = format!(
        "No remote: no PR, sync or automerge. After the merge approval, {BIN} merge --to-base puts the integration branch {int} into {base} with --no-ff ({BIN} help merge, step 7)"
    );
    let mut n = match (
        merged,
        approval::approval(conn, &r.name, "merge")?.map(|a| a.id),
    ) {
        (Some((m, _)), _) => Next::new(
            "base-merged",
            format!(
                "{why}. The integration branch {int} is in {base} ({})",
                m.as_deref()
                    .map(flow::short)
                    .unwrap_or("it was already there")
            ),
            format!("{BIN} cleanup --merged → cat notice.md | {BIN} finish done --result success"),
        )
        .help("finish")
        .act(Act::Merged),
        (None, ap) if ap.is_some() || !ask => Next::new(
            "merge-base",
            match ap {
                Some(id) => format!("{why}. Merge approval: {id}"),
                None => format!("{why}. {} is set to not ask", flow::ASK_MERGE),
            },
            land_next(
                &format!("{BIN} merge --to-base"),
                land_run(conn, &r.name, &Act::ToBase)?,
            ),
        )
        .help("merge")
        .act(Act::ToBase),
        (None, _) => Next::new(
            "final-ready",
            why,
            format!(
                "{} After the answer (--approve merge), {BIN} merge --to-base",
                land_next(
                    &format!("{BIN} verify --integration"),
                    land_run(conn, &r.name, &Act::Integrate { local: true })?
                )
            ),
        )
        .help("finish")
        .act(Act::Integrate { local: true }),
    };
    n.lines.push(line);
    Ok(n)
}

/// The step after the PR of a repo that is not bnt was merged (no install; clean up and close).
fn pr_merged_next(m: &MergedPr) -> Next {
    let mut n = Next::new(
        "base-merged",
        format!(
            "PR #{} is merged ({}). No install (not the bnt repo)",
            m.number,
            flow::short(&m.sha)
        ),
        format!(
            "{BIN} cleanup --merged → final records → cat notice.md | {BIN} finish done --result success"
        ),
    )
    .help("finish");
    n.lines.push(format!("PR: {}", m.url));
    n.lines.extend(m.moved.clone());
    n
}

/// The lead's guides per phase (split from the core `lead.md`). When a phase begins, next points to them by absolute
/// path. The merge column is only for the final-ready of a job with an integration branch (kind repo or machine, under
/// git).
pub fn lead_docs(phase: &str, r: &JobFull) -> Vec<&'static str> {
    let merges = no_merge_kind(r).is_none() && !flow::is_nogit_machine(r);
    match phase {
        "start" => vec![names::LEAD_START_DOC],
        "workers" | "blocked" | names::LIMITED_PHASE => vec![names::LEAD_WORKERS_DOC],
        "merge-wait" | "merge-base" | "approved" => vec![names::LEAD_MERGE_DOC],
        "base-merged" => vec![names::LEAD_FINISH_DOC],
        "install" => vec![names::LEAD_INSTALL_DOC, names::LEAD_DECISION_DOC],
        "installed" => vec![names::LEAD_INSTALL_DOC, names::LEAD_FINISH_DOC],
        "final-ready" if merges => vec![
            names::LEAD_MERGE_DOC,
            names::LEAD_DECISION_DOC,
            names::LEAD_FINISH_DOC,
        ],
        "final-ready" => vec![names::LEAD_DECISION_DOC, names::LEAD_FINISH_DOC],
        "awaiting-final" | "waiting" | "closing" | "declare-hold" => vec![names::LEAD_FINISH_DOC],
        _ => Vec::new(),
    }
}

/// The guidance on project records. At the start (start) they are read; at the end (final-ready, awaiting-final) only
/// jobs other than repo write them. Not shown when the project is none. bnt makes no files.
fn project_records_line(phase: &str, r: &JobFull, root: &Path) -> Option<String> {
    let p = records::ProjectRecords::of(root, &r.project)?;
    match phase {
        "start" => Some(format!(
            "Read the project records ({}) (only those that exist): {}",
            r.project,
            p.paths_text()
        )),
        "final-ready" | "awaiting-final" if r.kind != JobKind::Repo => Some(format!(
            "Records (kind {}): one line per failure that can happen again in {} as {}, one line per decision in {} (no duplicates; create the file if missing)",
            r.kind,
            p.pitfalls.display(),
            names::PITFALL_LINE_FORM,
            p.memory.display()
        )),
        _ => None,
    }
}

/// How many tasks were discarded: not merged, cleaned up, and the events of the last cleanup say `discard: true` (a
/// cleanup without events counts as a discard too). Closing a checked task of a job without an integration branch with
/// `cleanup <task>` is not a discard.
fn discarded_tasks(conn: &Connection, job: &str, tasks: &[TaskView]) -> Res<usize> {
    let mut n = 0;
    for t in tasks {
        if t.row.merged_at.is_some() || t.row.removed_at.is_none() {
            continue;
        }
        let discard: Option<bool> = conn
            .query_row(
                "SELECT json_extract(data, '$.discard') FROM events
                 WHERE job=?1 AND ev=?2 AND json_extract(data, '$.task')=?3
                 ORDER BY seq DESC LIMIT 1",
                params![job, flow::EV_CLEANUP, t.row.task],
                |x| x.get::<_, Option<bool>>(0),
            )
            .optional()?
            .flatten();
        if discard != Some(false) {
            n += 1;
        }
    }
    Ok(n)
}

fn lead_step(
    conn: &Connection,
    root: &Path,
    job: &str,
    wave_parallel: u32,
    (stopped, held, install): (&StoppedWorkers, &HeldWorkers, &Install),
    reports: Reports,
) -> Res<Next> {
    let r = records::must_job_full(conn, job)?;
    if r.state.is_closed() {
        return Ok(closed_next(&r));
    }
    // unread (job, answer, report, stop); the reports are left out when they are passed
    let pass = match reports {
        Reports::Count => "",
        Reports::Pass => " AND m.kind <> 'report'",
    };
    let mut st = conn.prepare(&format!(
        "SELECT id, kind, sender FROM messages m WHERE job=?1 AND recipient='lead' AND {}{pass}
         ORDER BY id LIMIT 6",
        crate::message::UNREAD_WHERE
    ))?;
    let unread = st
        .query_map(params![job], |x| {
            Ok((
                x.get::<_, i64>(0)?,
                x.get::<_, MessageKind>(1)?,
                x.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !unread.is_empty() {
        let total = message::unread_count(conn, "lead", Some(job))?;
        // only reports: land acts on them and shows them at its end
        let reports = usize::try_from(total).is_ok_and(|t| t == unread.len())
            && unread
                .iter()
                .all(|(_, kind, _)| *kind == MessageKind::Report);
        let read = format!("{BIN} inbox");
        let next = if reports {
            land_next(&read, LandRun::Background)
        } else {
            format!("read the full text with {read} (reading marks it done)")
        };
        let mut n = Next::new("message", format!("unread {total}"), next).help("worker");
        for (id, kind, sender) in unread.iter().take(5) {
            n.lines.push(format!("- {id} {kind} (from {sender})"));
        }
        if total > 5 {
            n.lines.push(format!("- {} more", total - 5));
        }
        return Ok(n);
    }
    // closing reads the unread messages first (with unread ones finish stops with exit 5)
    match r.state {
        JobState::Closing => {
            let last: Option<(Option<String>, Option<String>)> = conn
                .query_row(
                    "SELECT json_extract(data, '$.route'), json_extract(data, '$.result') FROM events
                     WHERE job=?1 AND ev='note' AND json_extract(data, '$.op') IN ('finish','finish-again')
                     ORDER BY seq DESC LIMIT 1",
                    params![job],
                    |x| Ok((x.get(0)?, x.get(1)?)),
                )
                .optional()?;
            let cmd = match last {
                Some((Some(route), Some(result))) if !result.is_empty() => {
                    format!("cat notice.md | {BIN} finish {route} --result {result}")
                }
                Some((Some(route), _)) => format!("cat notice.md | {BIN} finish {route}"),
                _ => {
                    format!("cat notice.md | {BIN} finish done|hold --result success|failure|abort")
                }
            };
            return Ok(Next::new(
                "closing",
                "closing; the previous finish stopped halfway",
                format!("{cmd} again (continues. The notice is the same body as the first time. The info to the banto is not sent yet)"),
            )
            .help("finish"));
        }
        JobState::AwaitingFinal => {
            return Ok(Next::new(
                "awaiting-final",
                "waiting for the final answer",
                format!(
                    "{} (it returns on the banto's answer or request)",
                    wait::bg_step("--message")
                ),
            )
            .help("finish"));
        }
        JobState::Waiting => {
            return Ok(Next::new(
                "waiting",
                "waiting",
                format!("{} (it returns on the banto's request or answer, which makes the job active again)", wait::bg_step("--message")),
            )
            .help("finish"));
        }
        JobState::Starting | JobState::Active | JobState::Held | JobState::Done => {}
    }
    // the banto answered the declaration info "hold and end" (a held job returned above; a reopened one counts only
    // newer answers)
    if let Some((d, message::DeclareAnswer::HoldAndEnd)) = message::last_declare_answer(conn, job)?
    {
        return Ok(Next::new(
            "declare-hold",
            format!(
                "the answer to declaration info {d} is \"{}\"",
                message::DeclareAnswer::HoldAndEnd.word()
            ),
            format!(
                "stop the work (start no more workers) and cat notice.md | {BIN} finish hold --result abort"
            ),
        )
        .help("finish"));
    }
    if let Some(n) = blocked_next(held).or_else(|| limited_next(held)) {
        return Ok(n);
    }
    // an --mcp job does not go to worker before the MCP check (bnt mcp check) is done (the gate is in worker and reviewer)
    let g = crate::mcpcheck::gate(conn, job)?;
    if let Some((why, fix)) = crate::mcpcheck::gate_lines(&g, job) {
        let phase = match g {
            crate::mcpcheck::Gate::Unchecked | crate::mcpcheck::Gate::Failed => {
                names::MCP_CHECK_PHASE
            }
            _ => names::MCP_WAIT_PHASE,
        };
        return Ok(Next::new(phase, why, fix).help("worker"));
    }
    let mut tasks = task_views(conn, root, job, stopped)?;
    // unstarted briefs in briefs/ (not in tasks of the ledger) count too; a badly formed one stops final-ready and shows the
    // fix
    let pending = unstarted_briefs(conn, root, job)?;
    let bad_lines = bad_brief_lines(root, job, &pending.bad);
    // jobs without an integration branch (scratch, external, …) do not merge; they end checked (bnt merge refuses;
    // flow::git_target)
    let no_merge = no_merge_kind(&r);
    // ended tasks (looked at whatever the wave; the same rule as the gate of bnt worker)
    let finished = |t: &TaskView| finished(t, no_merge);
    if tasks.is_empty() {
        let brief = crate::workers::briefs_dir(root, job);
        let mut n = Next::new(
            "start",
            "no tasks yet",
            format!(
                "write a brief and {BIN} worker <task> (copies VERIFY, SETUP, REVIEW and WAVE of the brief to the task table, SCOPE to allow. The wave is the brief's WAVE or {BIN} task <task> --wave N)"
            ),
        )
        .help("worker");
        n.lines
            .push(format!("Briefs go in: {}/<task>.md", brief.display()));
        // briefs written but not yet started with bnt worker (smallest wave first)
        if let Some(w) = pending.ok.iter().map(|(_, w)| w.unwrap_or(0)).min() {
            let first: Vec<&str> = pending
                .ok
                .iter()
                .filter(|(_, x)| x.unwrap_or(0) == w)
                .map(|(t, _)| t.as_str())
                .collect();
            for (t, x) in &pending.ok {
                n.lines.push(format!(
                    "- {t}: has a brief (wave {}; no {BIN} worker yet)",
                    x.unwrap_or(0)
                ));
            }
            n.next = format!("{BIN} worker {}", first[0]);
            if first.len() > 1 {
                n.next.push_str(&format!(
                    " (same wave {w}: {})",
                    first
                        .iter()
                        .map(|t| format!("{BIN} worker {t}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        n.lines.extend(bad_lines);
        return Ok(n);
    }
    tasks.extend(pending.ok.iter().map(|(t, w)| unstarted_view(job, t, *w)));
    // the current wave: the smallest wave of the tasks not ended
    let wave = tasks
        .iter()
        .filter(|t| !finished(t))
        .map(|t| t.row.wave.unwrap_or(0))
        .min();
    // with a badly formed brief, final-ready does not come even when all tasks ended (fix it or drop it)
    if wave.is_none() && !bad_lines.is_empty() {
        let mut n = Next::new(
            "brief-invalid",
            format!(
                "briefs that break the format: {} (no {BIN} worker yet)",
                pending.bad.len()
            ),
            format!(
                "fix the brief and {BIN} worker {task}; if not needed, {BIN} task {} {task} --why '<why>'",
                names::TASK_DROP,
                task = pending.bad[0].0
            ),
        )
        .help("worker");
        n.lines = bad_lines;
        return Ok(n);
    }
    // the breakdown when everything ended: discarded ([`discarded_tasks`]) and the rest (merged, or checked and cleaned up)
    let removed = discarded_tasks(conn, job, &tasks)?;
    let done = tasks.len() - removed;
    // "all N tasks <word> (<note>)" or "N tasks finished (<word> M, discarded K; <note>)"
    let finished_why = |word: &str, note: &str| match (removed, note.is_empty()) {
        (0, true) => format!("all {} tasks {word}", tasks.len()),
        (0, false) => format!("all {} tasks {word} ({note})", tasks.len()),
        (_, true) => format!(
            "{} tasks finished ({word} {done}, discarded {removed})",
            tasks.len()
        ),
        (_, false) => format!(
            "{} tasks finished ({word} {done}, discarded {removed}; {note})",
            tasks.len()
        ),
    };
    // everything discarded: nothing to integrate and no results (no verify --integration, sync or PR needed); ask how to
    // close in the final
    if wave.is_none() && done == 0 && install.merged.is_none() {
        let mut n = Next::new(
            "final-ready",
            format!("all {} tasks discarded (nothing to integrate)", tasks.len()),
            format!(
                "sum up why they were discarded and ask how to close with cat final.md | {BIN} post final (no integration verify or PR needed. Close with {BIN} finish after the answer)"
            ),
        )
        .help("finish");
        if let Some(url) = &r.pr_url {
            n.lines.push(format!(
                "PR: {url} (ask in final whether to close it without merging)"
            ));
        }
        return Ok(n);
    }
    if let (None, Some(kind)) = (wave, no_merge) {
        return Ok(Next::new(
            "final-ready",
            finished_why("verified", &format!("kind {kind}; no integration")),
            format!(
                "check the output in {}/, then cat final.md | {BIN} post final (ask what to do with the output)",
                crate::workers::reports_dir(root, job).display()
            ),
        )
        .help("finish"));
    }
    // a machine outside git (no integration branch or worktree; merge only records; no sync, pr, automerge or install)
    let nogit = flow::is_nogit_machine(&r);
    if let (None, true) = (wave, nogit) {
        let mut n = Next::new(
            "final-ready",
            finished_why("verified", "outside git; no integration"),
            format!(
                "check the changes and how to undo (the backup before the change {}/<task>/), then cat final.md | {BIN} post final (write the changes and how to undo)",
                launch::job_dir(root, job).join(names::JOB_BACKUP_DIR).display()
            ),
        )
        .help("finish");
        n.lines.push(nogit_line(&r));
        return Ok(n);
    }
    let Some(wave) = wave else {
        if let Some(m) = install.merged.as_ref().filter(|_| !install.banto) {
            return Ok(pr_merged_next(m).act(Act::Merged));
        }
        if let Some(m) = &install.merged {
            return Ok(install_next(
                conn,
                &r,
                m,
                install.ask,
                install.history.as_ref(),
                install.skip.as_ref(),
            )?
            .act(Act::Merged));
        }
        if let Some(p) = &install.waiting {
            return merge_wait_next(conn, &r, p);
        }
        let why = finished_why("merged", "");
        if let (Some(local), None) = (&install.local, &r.pr_url) {
            return to_base_next(conn, &r, local, why, install.ask_merge);
        }
        // there is a PR before auto-merge and a merge approval (--approve merge): automerge enable is next
        if let (Some(url), None) = (&r.pr_url, crate::flow::pr_head(conn, job)?)
            && let Some(ap) = approval::approval(conn, job, "merge")?
            && !ap.refused(conn, job)?
        {
            let id = ap.id;
            let mut n = Next::new(
                "approved",
                format!("{why}. Merge approval: {id}"),
                land_next(
                    &format!("{BIN} automerge enable"),
                    land_run(conn, job, &Act::Enable)?,
                ),
            )
            .help("pr")
            .act(Act::Enable);
            n.lines.push(format!("PR: {url}"));
            return Ok(n);
        }
        let mut n = Next::new(
            "final-ready",
            why,
            land_next(
                &format!("{BIN} verify --integration"),
                land_run(conn, job, &Act::Integrate { local: false })?,
            ),
        )
        .help("finish")
        .act(Act::Integrate { local: false });
        n.lines.push(format!(
            "If the integration verify or {BIN} sync takes long and returns with exit 16, wait for the rest: {}",
            wait::bg_step("--integration")
        ));
        if let Some(url) = &r.pr_url {
            n.lines.push(format!("PR: {url}"));
            if crate::flow::pr_head(conn, job)?.is_none() {
                n.next = format!(
                    "run {BIN} verify --integration, catch up with origin/{} with {BIN} sync (up to the push), and when it passes, cat final.md | {BIN} post final",
                    r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT)
                );
                n.help = Some("pr");
            }
        } else if matches!(r.kind, JobKind::Repo | JobKind::Machine) {
            n.lines.push(format!("How to create the PR: {BIN} help pr"));
        }
        return Ok(n);
    };
    // workers running in the same wave (started and not ended)
    let busy = tasks
        .iter()
        .filter(|t| !finished(t) && t.row.wave.unwrap_or(0) == wave && t.row.worker.is_some())
        .count();
    let busy = crate::num::count_u32(busy);
    let mut slots = wave_parallel.saturating_sub(busy);
    let mut lines = Vec::new();
    let mut best: Option<(u8, String, &'static str, Step, &str)> = None;
    let mut counts = [0usize; 3]; // merged, act, wait
    // the worker steps the gate (load exit 12, space exit 11) refused and that were not run again (task → refusal). The
    // lead's next step is the background wait (it runs them again once the gate opens)
    let gated: BTreeMap<String, crate::loadgate::GateWait> =
        crate::loadgate::pending_refusals(conn, Some(job))?
            .into_iter()
            .filter(|w| w.cmd == crate::loadgate::CMD_WORKER)
            .map(|w| (w.task.clone(), w))
            .collect();
    for t in &tasks {
        let mut s = step_of(t, wave, no_merge);
        if s == Step::Worker {
            if slots == 0 {
                s = Step::Wait("waiting for a free slot (parallel limit of the wave)");
            } else {
                slots -= 1;
            }
        }
        let (mut what, mut cmd) = step_line(&t.row.task, &s, t.row.rework);
        if t.unstarted && s == Step::Worker {
            what = format!("has a brief (no {BIN} worker yet)");
        }
        let worker_cmd = format!("{BIN} worker {}", t.row.task);
        if let Some(g) = gated.get(&t.row.task)
            && cmd.as_deref().is_some_and(|c| c.starts_with(&worker_cmd))
        {
            what = format!(
                "{worker_cmd} was refused at the gate ({})",
                g.line().trim_start_matches("Gate wait: ")
            );
            cmd = Some(gate_wait_step(&worker_cmd));
        }
        if nogit && s == Step::Merge {
            what = "verified (outside git; merge only records, no integration)".to_string();
        }
        match (&s, &cmd) {
            (Step::Merged | Step::Checked(_) | Step::Removed, _) => counts[0] += 1,
            (_, Some(_)) => counts[1] += 1,
            _ => counts[2] += 1,
        }
        match &cmd {
            Some(c) => lines.push(format!("- {}: {what} → {c}", t.row.task)),
            None => lines.push(format!("- {}: {what}", t.row.task)),
        }
        if let Some(c) = cmd {
            let p = priority(&s);
            if best.as_ref().is_none_or(|b| p < b.0) {
                let h = help_of(&s);
                best = Some((p, c, h, s, &t.row.task));
            }
        }
    }
    let why = format!(
        "wave {wave}, {} tasks: {} {}, act {}, wait {}",
        tasks.len(),
        if no_merge.is_some() {
            "verified"
        } else {
            "merged"
        },
        counts[0],
        counts[1],
        counts[2]
    );
    let mut n = match best {
        Some((_, c, h, s, task)) => {
            let c = if lands(&s) {
                land_next(&c, LandRun::Background)
            } else {
                c
            };
            Next::new("workers", why, c)
                .help(h)
                .act(Act::Task(s, task.to_string()))
        }
        None => Next::new(
            "workers",
            why,
            land_next(&wait::bg_form("wait"), LandRun::Background),
        )
        .help("worker")
        .act(Act::WaitWorkers),
    };
    n.lines = lines;
    n.lines.extend(bad_lines);
    if nogit {
        n.lines.push(nogit_line(&r));
    }
    Ok(n)
}

/// The description of a machine job outside git (the lead's next).
fn nogit_line(r: &JobFull) -> String {
    format!(
        "Outside git: repo {} is not a git repository (no integration branch or worktree. {BIN} merge only records. No verify --integration, sync, pr, automerge or install. How to undo: {BIN} help worker)",
        r.repo.as_deref().unwrap_or("-")
    )
}

/// Whether ACCEPTANCE asks for a test: the word "test" or "tests" in any case, as a word.
fn asks_for_test(acceptance: &str) -> bool {
    acceptance
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case("test") || w.eq_ignore_ascii_case("tests"))
}

/// The worker's judgment (shown every time). The new-test rule only when the brief's ACCEPTANCE asks for a test
/// (or the brief is missing or does not parse).
fn worker_rules(r: &JobFull, t: Option<&TaskRow>, root: &Path) -> Vec<String> {
    let task = t.map_or("<task>", |t| t.task.as_str());
    let new_test = std::fs::read_to_string(crate::workers::brief_path(root, &r.name, task))
        .ok()
        .and_then(|text| crate::brief::parse(&text).ok())
        .is_none_or(|b| asks_for_test(&b.acceptance));
    let mut v = vec![if new_test {
        "Run the VERIFY target tests first. Make sure a new test fails before the change (if existing tests are already broken, change nothing and report NEEDS_CONTEXT)"
    } else {
        "Run the VERIFY target tests first (if existing tests are already broken, change nothing and report NEEDS_CONTEXT)"
    }
    .to_string()];
    let no_wt =
        matches!(r.kind, JobKind::Scratch | JobKind::External) || t.is_none_or(|t| t.wt.is_none());
    if flow::is_nogit_machine(r) {
        v.push(format!(
            "Outside git (kind machine): change repo {} in place (commit to no branch). {BIN} worker copied the files matching SCOPE paths: to {}/ (no overwrite). To change anything outside or not copied, copy it yourself before changing it (do not copy secrets or large things; write them in the report)",
            r.repo.as_deref().unwrap_or("-"),
            flow::nogit_backup_dir(root, &r.name, task).display()
        ));
        v.push("Write the changed paths and how to undo (the command to restore from the backup) in the report. VERIFY checks the current content of the repo".to_string());
    } else if no_wt {
        v.push(format!(
            "No worktree (kind {}): commit to no branch and write the output to {}/",
            r.kind,
            crate::workers::reports_dir(root, &r.name).display()
        ));
    } else if let Some(t) = t {
        v.push(format!(
            "worktree: {} (commit to branch {})",
            t.wt.as_deref().unwrap_or("-"),
            flow::task_branch(t).unwrap_or("-")
        ));
    }
    v
}

fn worker_closed(r: &JobFull) -> Option<Next> {
    matches!(r.state, JobState::Held | JobState::Done | JobState::Closing).then(|| {
        Next::new(
            "closed",
            r.state.label(),
            "do nothing and stop (the job is closed or closing)",
        )
    })
}

fn worker_next(conn: &Connection, root: &Path, job: &str, task: &str) -> Res<Next> {
    let r = records::must_job_full(conn, job)?;
    if let Some(n) = worker_closed(&r) {
        return Ok(n);
    }
    let addr = format!("worker:{task}");
    let t = records::get_task(conn, job, task)?;
    let brief = crate::workers::brief_path(root, job, task);
    let report_file = crate::workers::worker_report_path(root, job, task);
    let unread = message::unread_count(conn, &addr, Some(job))?;
    let mut n = if unread > 0 {
        Next::new(
            "message",
            format!("unread {unread} (rework and so on)"),
            format!("read with {BIN} inbox and follow it"),
        )
    } else {
        let report_at = last_message_at(
            conn,
            job,
            crate::message::MessageKind::Report,
            "sender",
            &addr,
        )?;
        let rework_at = last_message_at(
            conn,
            job,
            crate::message::MessageKind::Rework,
            "recipient",
            &addr,
        )?;
        match (report_at, rework_at) {
            (Some(rep), rw) if rw.is_none_or(|rw| rw < rep) => {
                Next::new("reported", "reported", "end the turn (a rework wakes you)")
            }
            (_, Some(_)) => Next::new(
                "rework",
                "fix the rework",
                format!(
                    "fix as the rework or the answer says, commit, rewrite the report fields and run up to {BIN} report (the \"Report step:\" line; run VERIFY too)"
                ),
            ),
            _ => Next::new(
                "work",
                "finish the task",
                format!(
                    "commit, fill in the report template fields and run up to {BIN} report (the \"Report step:\" line; run VERIFY too)"
                ),
            ),
        }
    };
    n.help = Some("worker");
    n.lines.push(format!("Brief: {}", brief.display()));
    // the report is the template bnt worker placed plus the one step of `report --verify-log`
    n.lines.push(format!(
        "Report: {} (the template {BIN} worker placed. Write only the STATUS word (DONE, BLOCKED, NEEDS_CONTEXT) and the {} of ## ASSUMED, ## CONCERNS and ## QUESTION. {BIN} report writes BRANCH, HEAD and ## VERIFY. Ask the lead in ## QUESTION)",
        report_file.display(),
        crate::reportdoc::PLACEHOLDER
    ));
    if let Some(t) = &t {
        let log = crate::reportdoc::verify_log_path(&crate::workers::reports_dir(root, job), task);
        n.lines.push(format!(
            "VERIFY: {} (runs in a VERIFY slot. If taken, it waits its turn in the slot queue; on exit 16, run the same again. Do not run it directly outside the slot)",
            crate::slot::slot_cmd(&t.verify)
        ));
        n.lines.push(format!(
            "Report step: {} (run at the top of the worktree after committing. {BIN} records a pass on a clean HEAD in the ledger, and the lead's verify does not run the same HEAD again)",
            crate::reportdoc::report_step(BIN, &t.verify, &log)
        ));
    }
    n.lines.extend(worker_rules(&r, t.as_ref(), root));
    Ok(n)
}

fn reviewer_next(conn: &Connection, root: &Path, job: &str, task: &str) -> Res<Next> {
    let r = records::must_job_full(conn, job)?;
    if let Some(n) = worker_closed(&r) {
        return Ok(n);
    }
    let addr = format!("reviewer:{task}");
    let worker = format!("worker:{task}");
    let t = records::get_task(conn, job, task)?;
    let mine = last_message_at(
        conn,
        job,
        crate::message::MessageKind::Report,
        "sender",
        &addr,
    )?;
    let worker_at = last_message_at(
        conn,
        job,
        crate::message::MessageKind::Report,
        "sender",
        &worker,
    )?;
    let mut n = match mine {
        Some(m) if worker_at.is_none_or(|d| d <= m) => Next::new(
            "reported",
            "result delivered",
            "end the turn (do not change files)",
        ),
        _ => Next::new(
            "review",
            "check the worker's work (read-only)",
            format!(
                "write the result to {} (first line VERDICT: OK or {}), then {BIN} report",
                crate::workers::reviewer_report_path(root, job, task).display(),
                names::VERDICT_NEEDS_FIX_LINE
            ),
        ),
    };
    n.help = Some("reviewer");
    n.lines.push(format!(
        "Brief: {}",
        crate::workers::brief_path(root, job, task).display()
    ));
    n.lines.push(format!(
        "Worker report: {}",
        crate::workers::worker_report_path(root, job, task).display()
    ));
    if flow::is_nogit_machine(&r) {
        n.lines.push(format!(
            "Diff: outside git. Compare the backup before the change {}/ with repo {} using diff -r",
            flow::nogit_backup_dir(root, job, task).display(),
            r.repo.as_deref().unwrap_or("-")
        ));
    } else if let Some(t) = &t {
        let int = r
            .branch
            .clone()
            .unwrap_or_else(|| "<integration branch>".into());
        let br = flow::task_branch(t).unwrap_or("<task branch>");
        n.lines.push(format!("Diff: git diff {int}...{br}"));
    }
    n.lines.push(
        "Findings may only be bugs, unmet ACCEPTANCE, FORBIDDEN violations and additions nobody asked for (each with file:line, a concrete input and result, and a direction for the fix)".into(),
    );
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::Ledger;

    const JOB: &str = "20261118-gate-t";
    const SHA: &str = "cafe0000000000000000000000000000000000ab";

    /// One job in the ledger of a throwaway root (drop removes the root).
    struct Tmp(crate::testdir::TestDir, Ledger);
    fn ledger() -> Tmp {
        let root = crate::testdir::TestDir::new("guide-install");
        let l = Ledger::open(&root).unwrap();
        l.conn
            .execute(
                "INSERT INTO jobs(name, short, theme, project, kind, repo, model, state, created_at)
                 VALUES (?1, 'gate-t', 't', 'p', 'repo', '/r', 'opus', 'active', 0)",
                [JOB],
            )
            .unwrap();
        Tmp(root, l)
    }
    fn answer(l: &Ledger, approve: Option<&str>) -> i64 {
        l.conn
            .execute(
                "INSERT INTO messages(job, kind, sender, recipient, body, approve, created_at)
                 VALUES (?1, 'answer', 'banto', 'lead', 'go on', ?2, 0)",
                params![JOB, approve],
            )
            .unwrap();
        l.conn.last_insert_rowid()
    }
    fn next(l: &Ledger, ask: bool) -> Next {
        let r = records::must_job_full(&l.conn, JOB).unwrap();
        let m = MergedPr {
            number: 7,
            url: "https://example.invalid/pr/7".into(),
            sha: SHA.into(),
            moved: None,
        };
        install_next(&l.conn, &r, &m, ask, None, None).unwrap()
    }
    /// installed (history has ok for this version) gives the installed phase, with more in help installed
    #[test]
    fn installed_next_points_to_help_installed() {
        let t = ledger();
        let l = &t.1;
        let r = records::must_job_full(&l.conn, JOB).unwrap();
        let m = MergedPr {
            number: 7,
            url: "https://example.invalid/pr/7".into(),
            sha: SHA.into(),
            moved: None,
        };
        let h = InstallHistory {
            ok: Some(("2026-11-18".into(), "abc1234".into())),
            ok_prev: Some("old9999".into()),
            last_ng: None,
        };
        let n = install_next(&l.conn, &r, &m, true, Some(&h), None).unwrap();
        assert_eq!(n.phase, "installed");
        assert_eq!(n.help, Some("installed"));
        // the draft of the first line of the lead's info carries the job name, the installed and the earlier version
        let draft = |n: &Next| {
            n.lines
                .iter()
                .find(|x| x.starts_with(names::INSTALL_DRAFT_LABEL))
                .cloned()
                .unwrap_or_default()
        };
        let d = draft(&n);
        for v in [r.name.as_str(), "abc1234", "old9999"] {
            assert!(d.contains(v), "{v} not in {d:?}");
        }
        // without a known earlier version it is left out; when it was contained in the current version (not installed), it says
        // so
        let h = InstallHistory { ok_prev: None, ..h };
        let n = install_next(&l.conn, &r, &m, true, Some(&h), None).unwrap();
        let d = draft(&n);
        assert!(d.contains("abc1234") && !d.contains("old9999"), "{d:?}");
        let c = CurrentVersion {
            ver: "zzz0000".into(),
            sha: None,
        };
        let c = InstallSkip::Contained(c);
        let n = install_next(&l.conn, &r, &m, true, None, Some(&c)).unwrap();
        assert_eq!(n.phase, "installed");
        let d = draft(&n);
        assert!(d.contains("zzz0000") && d.contains(&r.name), "{d:?}");
    }
    /// Makes a first commit and a commit that changes only `path` in a throwaway repo, and returns the SHA of the latter.
    fn commit_only(root: &Path, path: &str) -> String {
        let repo = root.join("repo");
        let git = |args: &[&str]| {
            let o = std::process::Command::new("git")
                .env_clear()
                .env("HOME", root)
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@example.invalid",
                    "-C",
                ])
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        std::fs::create_dir_all(&repo).unwrap();
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "a\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "a"]);
        let f = repo.join(path);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "b\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "b"]);
        git(&["rev-parse", "HEAD"])
    }
    /// The lead's next after a merge (not installed, not contained in the current version): the merge commit's diff decides
    /// the phase.
    fn merged_next(t: &Tmp, sha: &str) -> Next {
        let r = records::must_job_full(&t.1.conn, JOB).unwrap();
        let m = MergedPr {
            number: 7,
            url: "https://example.invalid/pr/7".into(),
            sha: sha.into(),
            moved: None,
        };
        let skip =
            (!touches_install_targets(&t.0.join("repo"), sha)).then_some(InstallSkip::Untouched);
        install_next(&t.1.conn, &r, &m, true, None, skip.as_ref()).unwrap()
    }
    /// A diff only in docs/ asks no install and gives the installed phase (no install command).
    #[test]
    fn merged_docs_only_needs_no_install() {
        let t = ledger();
        let sha = commit_only(&t.0, "docs/a.md");
        let n = merged_next(&t, &sha);
        assert_eq!(n.phase, "installed", "{}", all(&n));
        assert!(!all(&n).contains(INSTALL_TOOL), "{}", all(&n));
        assert!(!all(&n).contains("--approve install"), "{}", all(&n));
    }
    /// A diff that touches src/ gives the install phase (asks for the approval).
    #[test]
    fn merged_src_needs_install() {
        let t = ledger();
        let sha = commit_only(&t.0, "src/a.rs");
        let n = merged_next(&t, &sha);
        assert_eq!(n.phase, "install", "{}", all(&n));
    }
    fn all(n: &Next) -> String {
        format!("{}\n{}\n{}", n.why, n.lines.join("\n"), n.next)
    }

    /// The install phase fills --approved and --job with the message ID of the approve=install answer and the job. Without
    /// an answer, only the text that waits for the approval (no install command).
    #[test]
    fn install_next_embeds_approved_id_or_waits() {
        let t = ledger();
        let l = &t.1;
        answer(l, Some("merge"));
        answer(l, None);
        let n = next(l, true);
        let s = all(&n);
        assert!(n.next.contains("post question"), "{s}");
        // more in the phase's help (the source of the procedure)
        assert_eq!(n.help, Some("install"), "{s}");
        assert!(
            !s.contains(INSTALL_TOOL),
            "printed the install command before the approval: {s}"
        );
        assert!(!s.contains(INSTALL_APPROVED), "{s}");

        let id = answer(l, Some("install"));
        let n = next(l, true);
        let want = format!(
            "sh /r/{INSTALL_TOOL} {SHA} {INSTALL_SKIP_CONTAINED} {INSTALL_APPROVED} {id} {INSTALL_JOB} {JOB}"
        );
        assert_eq!(install_cmd_approved("/r", SHA, JOB, id), want);
        assert!(n.next.contains(&want), "{}", all(&n));
        assert!(n.lines.contains(&format!("install: {want}")), "{}", all(&n));

        // an install approval from before the merge approval is not used
        answer(l, Some("merge"));
        let n = next(l, true);
        assert!(!all(&n).contains(INSTALL_APPROVED), "{}", all(&n));
        assert!(n.next.contains("post question"), "{}", all(&n));
        let both = answer(l, Some("merge,install"));
        let n = next(l, true);
        assert!(
            n.next
                .contains(&format!("{INSTALL_APPROVED} {both} {INSTALL_JOB} {JOB}")),
            "{}",
            all(&n)
        );
    }

    /// Even when the config does not ask about claude-home-deploy, the install needs the approval answer. Without an answer it
    /// makes it ask, and the command is only the form with the ID empty (not a form that can run as is); with one it is
    /// filled in.
    #[test]
    fn install_next_without_ask_still_needs_answer() {
        let t = ledger();
        let l = &t.1;
        let n = next(l, false);
        let s = all(&n);
        assert!(n.next.contains("post question"), "{s}");
        assert!(
            n.next
                .contains(&format!("{INSTALL_APPROVED} <ID> {INSTALL_JOB} {JOB}")),
            "{s}"
        );
        assert!(!n.lines.iter().any(|x| x.starts_with("install: ")), "{s}");
        let id = answer(l, Some("install"));
        let n = next(l, false);
        assert!(
            n.next.contains(&install_cmd_approved("/r", SHA, JOB, id)),
            "{}",
            all(&n)
        );
    }
}
