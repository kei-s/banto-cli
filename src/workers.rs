//! Workers and reviewers (`bnt worker`, `bnt reviewer`, `bnt report`, `bnt post rework`).
//!
//! - worker: reads the brief and copies it into tasks, makes the worktree from the integration branch (kind repo or
//!   machine), copies `.worktreeinclude`, runs SETUP, then starts the agent with `hc run` and gets past the trust prompt
//! - Outside commands (git, SETUP, hc) run outside the transaction; the ledger writes are short `BEGIN IMMEDIATE` ones

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use crate::brief::{self, Brief};
use crate::context::{Ctx, JobTerm, Role, RoleKind};
use crate::env::Env;
use crate::error::{Code, Fail, Reason, Res};
use crate::flow;
use crate::hc;
use crate::ledger::Ledger;
use crate::message::{self, BODY_MAX, MessageKind, NewMessage, PostResult, Posted};
use crate::names::{self, BIN};
use crate::records::{self, JobFull, JobKind, JobState, TaskPatch};
use crate::sha;
use crate::space;
use crate::timefmt;

/// The name used for the integration worktree and verify (task names are lowercase letters, digits and hyphens, so they
/// never clash with it).
pub const INTEGRATION: &str = flow::INTEGRATION_DIR;
pub const TRUST_POLL_MS: u64 = 2_000;
/// The mark of the added-folder prompt (when an `--add-dir` folder is not trusted; the next line shows the folder's
/// absolute path).
pub const ADD_DIR_MARK: &str = "Adding a new directory:";
/// The longest terminal name `hc run` accepts, [`names::TERM_PREFIX`] included (its `--name` help: "1-32 of a-z 0-9 -
/// _"; a longer name fails with exit 6 "bad name"). A reviewer's name is as long as its worker's
/// ([`names::REVIEWER_TERM_SEP`]), so only the worker's is checked.
pub const TERM_MAX: usize = 32;
/// The limit of reworks (the third is refused unless the banto answered a question to go on: [`QuestionId`]).
pub const REWORK_MAX: i64 = 2;

const MB: u64 = 1024 * 1024;

pub fn briefs_dir(root: &Path, job: &str) -> PathBuf {
    crate::launch::job_dir(root, job).join(names::BRIEFS_DIR)
}

pub fn brief_path(root: &Path, job: &str, task: &str) -> PathBuf {
    briefs_dir(root, job).join(format!("{task}.md"))
}

pub fn reports_dir(root: &Path, job: &str) -> PathBuf {
    crate::launch::job_dir(root, job).join(names::REPORTS_DIR)
}

/// The worker's report (`reports/<task>.md`).
pub fn worker_report_path(root: &Path, job: &str, task: &str) -> PathBuf {
    reports_dir(root, job).join(format!("{task}.md"))
}

/// The reviewer's report (`reports/<task>.reviewer.md`).
pub fn reviewer_report_path(root: &Path, job: &str, task: &str) -> PathBuf {
    reports_dir(root, job).join(format!("{task}.reviewer.md"))
}

pub fn wt_dir(root: &Path, job: &str) -> PathBuf {
    crate::launch::job_dir(root, job).join("wt")
}

pub fn wt_path(root: &Path, job: &str, task: &str) -> PathBuf {
    wt_dir(root, job).join(task)
}

/// The branch a new worker makes (`<theme>--<task>`). The name is stored in tasks.branch, and only that column is read
/// afterwards, so a row made with another form keeps its name.
pub fn worker_branch(theme: &str, task: &str) -> String {
    format!("{theme}{}{task}", names::TASK_BRANCH_SEP)
}

fn ms_env(env: &Env, k: &str, d: u64) -> Duration {
    Duration::from_millis(env.banto(k).and_then(|v| v.parse().ok()).unwrap_or(d))
}

use crate::ext::git::{git, is_git};
use crate::ext::proc::Ran;

fn git_ok(repo: &Path, args: &[&str]) -> Res<String> {
    Ok(crate::ext::git::git_ok(repo, args, &args.join(" "))?.stdout)
}

pub fn branch_exists(repo: &Path, b: &str) -> bool {
    crate::ext::git::branch_head(repo, b)
        .ok()
        .flatten()
        .is_some()
}

/// HEAD and whether the work tree is clean (`git status --porcelain` is empty; untracked files that are not ignored count
/// as dirty). None when it is not the top of a git worktree.
pub fn tree_state(dir: &Path) -> Option<(String, bool)> {
    let head = head_of(dir)?;
    let st = git(dir, &["status", "--porcelain"]).ok()?;
    st.ok().then(|| (head, st.stdout.trim().is_empty()))
}

/// Environment variables not passed to SETUP and VERIFY (role, binding, terminal), so that a bnt called inside them does
/// not write as the lead or a worker.
pub fn is_context_var(k: &str) -> bool {
    k.starts_with(names::ENV_PREFIX)
        || crate::agent::is_session_var(k)
        || k == crate::env::HC_TERMINAL_VAR
}

/// The HEAD hash (None when `dir` is not the top of a git worktree, so the HEAD of an outer repository is not picked up).
pub fn head_of(dir: &Path) -> Option<String> {
    if !is_git(dir) {
        return None;
    }
    let r = git(dir, &["rev-parse", "HEAD"]).ok()?;
    r.ok().then(|| r.stdout.trim().to_string())
}

/// The current branch name (None when `dir` is not the top of a git worktree or HEAD is detached).
pub fn branch_of(dir: &Path) -> Option<String> {
    if !is_git(dir) {
        return None;
    }
    let r = git(dir, &["symbolic-ref", "--short", "-q", "HEAD"]).ok()?;
    let b = r.stdout.trim();
    (r.ok() && !b.is_empty()).then(|| b.to_string())
}

pub fn tail(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Reads and parses the brief. Missing or badly formed is exit 5.
pub fn load_brief(root: &Path, job: &str, task: &str) -> Res<(Brief, String)> {
    let p = brief_path(root, job, task);
    let text = fs::read_to_string(&p).map_err(|_| {
        Fail::new(
            Code::Guard,
            format!("no brief: {}", p.display()),
            format!(
                "write the brief at {}, then run {BIN} worker {task} again ({})",
                p.display(),
                brief::format_fix()
            ),
        )
    })?;
    let b = brief::parse(&text).map_err(|errs| {
        Fail::new(
            Code::Guard,
            format!(
                "the brief breaks the format ({}): {}",
                p.display(),
                errs.join("; ")
            ),
            brief::format_fix(),
        )
    })?;
    Ok((b, sha::hex(text.as_bytes())))
}

// ---------------------------------------------------------------- worktree

#[derive(Debug, Clone)]
pub struct Worktree {
    pub path: PathBuf,
    /// the branch, for a git worktree
    pub branch: Option<String>,
    /// made this time (SETUP runs)
    pub created: bool,
    /// how many `.worktreeinclude` files were copied
    pub included: usize,
}

/// exit 11 (nothing made) when the free space is below the worktree threshold. For entries without `--force` (verify
/// --integration); worker uses the resource gate ([`crate::loadgate::enter`]: the same text and exit 11, passable with
/// --force).
pub fn check_worktree_space(env: &Env, at: &Path) -> Res<()> {
    let need = crate::config::Config::load(env)
        .worktree_min_free_mb(env)
        .saturating_mul(MB);
    let Some(free) = space::free_bytes(at) else {
        return Ok(());
    };
    if free >= need {
        return Ok(());
    }
    Err(crate::loadgate::space_fail(at, free / MB, need / MB, None))
}

/// Prepares the task's worktree; an existing one is reused (SETUP does not run again). For kind repo or machine (a git
/// repository) it is `git worktree add -b <branch> <wt> <integration branch>` and `.worktreeinclude`, where `<branch>`
/// is `stored` (tasks.branch, which may have a form older versions made) or else [`worker_branch`]; otherwise only a
/// folder.
pub fn ensure_worktree(
    root: &Path,
    r: &JobFull,
    task: &str,
    stored: Option<&str>,
) -> Res<Worktree> {
    let path = wt_path(root, &r.name, task);
    let repo = r.repo.as_deref().map(PathBuf::from);
    let gitrepo = match r.kind {
        JobKind::Repo => {
            let repo = repo
                .clone()
                .ok_or_else(|| Fail::internal(format!("job {} has no repo (kind repo)", r.name)))?;
            if !is_git(&repo) {
                return Err(Fail::new(
                    Code::External,
                    format!("repo {} is not a git repository", repo.display()),
                    "start again as kind machine, or make the repo a git repository",
                ));
            }
            Some(repo)
        }
        JobKind::Machine => repo.filter(|p| is_git(p)),
        JobKind::Scratch | JobKind::External => None,
    };
    if path.exists() {
        let branch = gitrepo
            .as_ref()
            .and_then(|_| git(&path, &["rev-parse", "--abbrev-ref", "HEAD"]).ok())
            .filter(Ran::ok)
            .map(|r| r.stdout.trim().to_string());
        return Ok(Worktree {
            path,
            branch,
            created: false,
            included: 0,
        });
    }
    // the caller (worker) checks the free space first with the resource gate (not here, so that --force can pass it)
    let Some(repo) = gitrepo else {
        fs::create_dir_all(&path)?;
        return Ok(Worktree {
            path,
            branch: None,
            created: true,
            included: 0,
        });
    };
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let int = flow::ensure_integration_branch(&repo, r)?;
    let b = stored.map_or_else(|| worker_branch(&r.theme, task), str::to_string);
    let p = path.display().to_string();
    if branch_exists(&repo, &b) {
        // a restart after the worktree was removed (the branch is still there)
        git_ok(&repo, &["worktree", "add", "-q", &p, &b])?;
    } else {
        git_ok(&repo, &["worktree", "add", "-q", "-b", &b, &p, &int])?;
    }
    let included = copy_worktreeinclude(&repo, &path)?;
    Ok(Worktree {
        path,
        branch: Some(b),
        created: true,
        included,
    })
}

/// Where a task's VERIFY runs (for the worker and the lead alike). A git job runs it in the task's worktree `wt`. A job
/// without one (scratch, external) gets only an empty folder there and writes its output to the job's reports/, so it runs
/// in the job folder, and a relative path such as `reports/<file>` means the same file for everyone.
pub fn verify_dir(root: &Path, r: &JobFull, wt: PathBuf) -> PathBuf {
    match r.kind {
        JobKind::Repo | JobKind::Machine => wt,
        JobKind::Scratch | JobKind::External => crate::launch::job_dir(root, &r.name),
    }
}

/// Copies the untracked files matched by `.worktreeinclude` (`.env` and the like) into the worktree. Returns how many.
pub fn copy_worktreeinclude(repo: &Path, wt: &Path) -> Res<usize> {
    let inc = repo.join(".worktreeinclude");
    if !inc.is_file() {
        return Ok(0);
    }
    let list = git_ok(
        repo,
        &[
            "ls-files",
            "-o",
            "-i",
            "-z",
            &format!("--exclude-from={}", inc.display()),
        ],
    )?;
    let mut n = 0;
    for f in list.split('\0').filter(|f| !f.is_empty()) {
        let from = repo.join(f);
        if !from.is_file() {
            continue;
        }
        let to = wt.join(f);
        if let Some(d) = to.parent() {
            fs::create_dir_all(d)?;
        }
        fs::copy(&from, &to)?;
        n += 1;
    }
    Ok(n)
}

/// Runs SETUP in the worktree (`<shell> -lic <SETUP>`; the output goes to `reports/<task>.setup.log`). A failure is
/// exit 13.
pub fn run_setup(env: &Env, wt: &Path, setup: &str, log: &Path) -> Res<()> {
    let sh = crate::shell::of(env);
    let r = crate::ext::proc::run_ext_without(
        Path::new(&sh),
        &["-lic", setup],
        wt,
        Duration::from_secs(crate::config::Config::load(env).setup_timeout_s(env)),
        is_context_var,
    )?;
    if let Some(d) = log.parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(log, format!("{}{}", r.stdout, r.stderr))?;
    if !r.ok() {
        return Err(Fail::new(
            Code::External,
            format!(
                "SETUP failed (exit {:?}): {}\n{}",
                r.code,
                log.display(),
                tail(&format!("{}{}", r.stdout, r.stderr), 20)
            ),
            "fix the SETUP of the brief or the worktree, then run the same command again (the worktree stays; SETUP runs again)",
        ));
    }
    Ok(())
}

/// Prepares the integration worktree (only once, while `_integration` has no `setup-ok`): copies `.worktreeinclude` and
/// runs the SETUPs of tasks (without duplicates, in the order written) joined with ` && `. It also covers a worktree
/// that merge (pr-flow) made first. Returns one line when it ran.
pub fn prepare_integration(
    env: &Env,
    l: &mut crate::ledger::Ledger,
    r: &JobFull,
    iwt: &Path,
) -> Res<Option<String>> {
    if l.read(|tx| setup_done(tx, &r.name, INTEGRATION))? {
        return Ok(None);
    }
    let mut included = 0;
    if let Some(repo) = r.repo.as_deref().map(Path::new)
        && fs::canonicalize(repo).ok() != fs::canonicalize(iwt).ok()
    {
        included = copy_worktreeinclude(repo, iwt)?;
    }
    let tasks = l.read(|tx| records::list_tasks(tx, &r.name))?;
    let mut setups: Vec<String> = Vec::new();
    for t in tasks {
        if let Some(s) = t.setup
            && !setups.contains(&s)
        {
            setups.push(s);
        }
    }
    let root = l.root.clone();
    let log = reports_dir(&root, &r.name).join(format!("{INTEGRATION}.setup.log"));
    if !setups.is_empty() {
        run_setup(env, iwt, &crate::verify::and_chain(&setups), &log)?;
    }
    l.write(|tx| {
        message::event(
            tx,
            Some(&r.name),
            "lead",
            "note",
            &json!({"op": "setup-ok", "task": INTEGRATION, "included": included, "setups": setups.len()}),
        )
        .map(|_| ())
    })?;
    Ok(Some(format!(
        "Prepared the integration worktree ({included} from .worktreeinclude, {} SETUP{})",
        setups.len(),
        if setups.is_empty() {
            String::new()
        } else {
            format!(". Log: {}", log.display())
        }
    )))
}

/// Whether SETUP is done (events setup-ok).
pub fn setup_done(conn: &Connection, job: &str, task: &str) -> Res<bool> {
    crate::events::has_task_note(conn, job, "setup-ok", task)
}

/// The state of the started terminal (status.state and status.msg; None before the first report).
struct Status {
    state: String,
    msg: String,
}

impl Status {
    /// Whether it is the trust prompt. Claude Code (checked with 2.1.326) reports `{state:"blocked", kind:"permission",
    /// msg:"trust this folder"}` to hc while the prompt is up; the screen is read too, for versions without msg.
    fn is_trust_dialog(&self, scr: &str, mark: &str) -> bool {
        self.state == "blocked" && (self.msg.contains(mark) || scr.contains(mark))
    }
}

fn status_state(path: &Path, term: &str) -> Option<Result<Status, ()>> {
    let c = hc::get_json(path, term).ok()?;
    if c.code != Some(0) {
        return match c.error_kind().as_deref() {
            Some("not_found" | "finished") => Some(Err(())),
            _ => None,
        };
    }
    let v = c.json()?;
    if hc::peer_of_terminal(&v, None) == hc::Peer::Gone {
        return Some(Err(()));
    }
    let status = v.get("status")?;
    let word = |k: &str| status.get(k).and_then(|s| s.as_str()).unwrap_or("");
    let state = word("state");
    if state.is_empty() {
        return None;
    }
    Some(Ok(Status {
        state: state.to_string(),
        msg: word("msg").to_string(),
    }))
}

/// Reads only the visible screen (`hc read` defaults to 0 history lines): without hc status,
/// reading history scrolls a full-screen app and overruns the 1-second limit.
fn screen(path: &Path, term: &str) -> String {
    hc::read_visible(path, term)
        .map(|c| c.stdout)
        .unwrap_or_default()
}

/// Whether the trust prompt may be answered for the folder: only under `jobs/` of the state root (workspaces,
/// worktrees) or the job's repo itself (the one the banto named at start). A person answers any other. Existing paths
/// are compared by their real paths, so symlinks, `..` and a trailing `/` do not change the result (a path that cannot
/// be resolved and has `..` is not answered).
pub fn trust_allowed(root: &Path, cwd: &Path, repo: Option<&Path>) -> bool {
    let Some(cwd) = real_path(cwd) else {
        return false;
    };
    real_path(&root.join(names::JOBS_DIR)).is_some_and(|job| cwd.starts_with(job))
        || repo.and_then(real_path).is_some_and(|r| cwd == r)
}

/// The real path (canonicalize when it exists, else as it is; None for a missing path with `..`).
fn real_path(p: &Path) -> Option<PathBuf> {
    match std::fs::canonicalize(p) {
        Ok(r) => Some(r),
        Err(_) if p.components().any(|c| c == std::path::Component::ParentDir) => None,
        Err(_) => Some(p.to_path_buf()),
    }
}

/// The prompts answered while checking the start.
#[derive(Debug, Default)]
pub struct Answered {
    /// the keys sent to the trust prompt, one entry per send in order (empty when it was not answered)
    pub trust: Vec<&'static [&'static str]>,
    /// the folders whose added-folder prompt was answered (the paths on the screen)
    pub add_dirs: Vec<PathBuf>,
    /// The start could not be confirmed within the limit (no SessionStart binding, the terminal live and not at a
    /// prompt). The line to print; the ledger has the events row [`names::OP_BOOT_PENDING`]
    pub pending: Option<String>,
}

impl Answered {
    /// The notice of what was answered (one line each; empty when nothing was).
    pub fn lines(&self) -> Vec<String> {
        let mut v = Vec::new();
        if !self.trust.is_empty() {
            v.push(format!(
                "Answered the trust prompt (hc keys {})",
                trust_keys(&self.trust)
            ));
        }
        for d in &self.add_dirs {
            v.push(format!(
                "Answered the added-folder prompt ({}. hc keys down enter)",
                d.display()
            ));
        }
        v.extend(self.pending.clone());
        v
    }
}

/// The sends to the trust prompt in order ("down, then enter").
fn trust_keys(sent: &[&[&str]]) -> String {
    sent.iter()
        .map(|k| k.join(" "))
        .collect::<Vec<_>>()
        .join(", then ")
}

/// The prompts that show during the start.
enum Dialog {
    /// the trust prompt (the cwd is not trusted)
    Trust,
    /// the added-folder prompt (the folder on the screen; None when it cannot be read)
    AddDir(Option<PathBuf>),
}

/// The kind of prompt on the screen. The added-folder prompt is checked first (so that text left from the trust prompt
/// after it was answered is not misread).
fn dialog_of(scr: &str, trust_status: bool, trust_mark: &str) -> Option<Dialog> {
    if let Some(i) = scr.rfind(ADD_DIR_MARK) {
        return Some(Dialog::AddDir(add_dir_path(&scr[i + ADD_DIR_MARK.len()..])));
    }
    (trust_status || scr.contains(trust_mark)).then_some(Dialog::Trust)
}

/// Reads the first non-empty line after the mark as the folder's absolute path (None when it is not absolute).
fn add_dir_path(after: &str) -> Option<PathBuf> {
    let line = after
        .lines()
        .skip(1)
        .map(|l| l.trim_matches(|c: char| c.is_whitespace() || c == '│'))
        .find(|l| !l.is_empty())?;
    line.starts_with('/').then(|| PathBuf::from(line))
}

/// Whether the folder on the screen is one of the `--add-dir` folders bnt passed. The agent may show it normalized
/// (/tmp → /private/tmp on macOS and so on), so the real paths of both are compared too.
fn add_dir_matches(shown: &Path, add_dirs: &[PathBuf]) -> bool {
    let shown_real = real_path(shown);
    add_dirs.iter().any(|d| {
        d == shown || {
            let r = real_path(d);
            r.as_deref() == Some(shown) || (r.is_some() && r == shown_real)
        }
    })
}

/// What is answered: the trust prompt with its keys for the screen (a new selection is a new screen), or the
/// added-folder prompt of a path.
#[derive(Debug, PartialEq)]
enum Answer {
    Trust(&'static [&'static str]),
    AddDir(PathBuf),
}

/// Whether to answer the current screen. A screen seen for the first time is answered. When an answered screen is still there past the rereads right after the answer (two
/// of `BANTO_TRUST_POLL_MS`), the answer is taken as lost (it came before input was accepted) and sent again. The reread
/// right after an answer does not send (a slow redraw must not send twice).
fn should_answer(last: &mut Option<(Answer, u32)>, key: Answer) -> bool {
    match last {
        Some((k, n)) if *k == key => {
            *n += 1;
            if *n >= 2 {
                *n = 0;
                true
            } else {
                false
            }
        }
        _ => {
            *last = Some((key, 0));
            true
        }
    }
}

crate::word::word_enum! {
    /// What a launch last saw when it stopped with exit 5 (events [`names::OP_BOOT_STUCK`], `seen`).
    pub enum Seen {
        /// the trust prompt was still up
        TrustDialog => "trust-dialog",
        /// only the shell is left: the agent quit at the trust prompt, or at the limit hc had no status and the screen
        /// showed only a shell prompt ([`crate::hc::shows_only_shell`])
        AgentGone => "agent-gone",
        /// another prompt (an added-folder prompt bnt does not answer)
        Other => "other",
    }
}

/// What a launch last saw: the kind, the last hc status (`none` when it had none) and the end of the screen.
#[derive(Debug)]
pub struct LastSeen {
    pub kind: Seen,
    pub state: String,
    pub msg: String,
    /// the last non-empty lines of the screen on one line (short; the full screen is in `hc read`)
    pub tail: String,
}

/// The last non-empty lines of a screen joined with ` | `, cut to a few hundred characters.
fn tail_line(scr: &str) -> String {
    let lines: Vec<&str> = scr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let joined = lines[lines.len().saturating_sub(5)..].join(" | ");
    joined.chars().take(300).collect()
}

/// The terminal being launched, for [`wait_started`] (the job, the role kind, the terminal and the bind that the
/// SessionStart hook binds)
pub struct Boot<'a> {
    pub job: &'a str,
    pub role: crate::context::RoleKind,
    pub term: &'a str,
    pub bind: &'a str,
    /// the agent in the terminal (its trust prompt, and whether it needs the SessionStart mark)
    pub agent: crate::agent::AgentKind,
    /// the folder the agent starts in (the one its trust prompt asks about)
    pub cwd: &'a Path,
    /// the launch resumes a saved session ([`crate::launch::Resume`])
    pub resume: bool,
}

impl Boot<'_> {
    /// It counts as started only when SessionStart bound the bind (a state alone does not), and without that mark in
    /// time the terminal is stopped (exit 13): an agent that runs only the hooks the user trusted, and a resume (a state
    /// does not tell whether the resumed session is the saved one in the launch's mode).
    pub fn needs_mark(&self) -> bool {
        self.resume || crate::agent::caps(self.agent).trust == crate::agent::HookTrust::Reviewed
    }
}

/// Checks that the started agent is running: the SessionStart hook bound the bind (terms.session_id), or a state shows
/// that is not the blocked of the trust prompt. When the trust prompt of the agent is up, it answers with `hc keys
/// <terminal>` and the keys for the screen ([`crate::agent::TrustAnswer::keys`]) only with `allow_trust`. When the added-folder
/// prompt is up (state null), it answers with `down enter` only when the folder on the screen is one of the `add_dirs`
/// bnt passed (the path is checked on every send; any other is not answered and is told about at the timeout). An
/// answered screen that stays is answered again (`should_answer`). When it cannot be confirmed within the limit:
/// stopped at a prompt is exit 5 (with the end of the screen; the events row [`names::OP_BOOT_STUCK`] keeps the last hc
/// status and the end of the screen; the agent's quit words on the screen end it at once with exit 5, as nothing more
/// should be typed into the shell left; at the limit, no hc status and a screen that shows only a shell prompt is exit
/// 5 with [`Seen::AgentGone`] too), an ended terminal is exit 13, and otherwise (the
/// terminal lives and shows no prompt; usually just slow under load) it is not a failure: it returns a `pending` line
/// and writes [`names::OP_BOOT_PENDING`] in events (when it binds later, `bind_session` writes
/// [`names::OP_BOOT_CONFIRMED`]). An agent that needs the SessionStart mark ([`Boot::needs_mark`]) counts as started
/// only when bound; without the mark in time its terminal is stopped and it is exit 13.
pub fn wait_started(
    env: &Env,
    l: &mut Ledger,
    path: &Path,
    boot: &Boot,
    allow_trust: bool,
    add_dirs: &[PathBuf],
) -> Res<Answered> {
    let term = boot.term;
    let prompt = crate::agent::profile(boot.agent).trust_prompt;
    let bound = |l: &mut Ledger| {
        l.read(|tx| crate::context::is_bound(tx, boot.bind))
            .unwrap_or(false)
    };
    let ended = || {
        Fail::new(
            Code::External,
            format!("terminal {term} ended right after it started"),
            format!(
                "look at the screen with hc read {term}. After fixing it, run the same command again"
            ),
        )
    };
    let max = Duration::from_millis(crate::config::Config::load(env).trust_wait_ms(env));
    let poll = ms_env(env, "TRUST_POLL_MS", TRUST_POLL_MS);
    let start = Instant::now();
    let mut answered = Answered::default();
    // the last screen answered (kind and keys or path) and the rereads since the answer
    let mut last: Option<(Answer, u32)> = None;
    // the last hc status seen (state, msg; `none` when it had none)
    let mut status: (String, String);
    // writes what was seen in events and gives the failure (exit 5)
    let stuck = |l: &mut Ledger,
                 kind: Seen,
                 status: &(String, String),
                 scr: &str,
                 what: String,
                 fix: String| {
        let seen = LastSeen {
            kind,
            state: status.0.clone(),
            msg: status.1.clone(),
            tail: tail_line(scr),
        };
        l.write(|tx| {
            crate::context::record_boot_stuck(tx, boot.job, boot.role, term, boot.bind, &seen)
        })?;
        Ok::<_, Fail>(Fail::new(
            Code::Guard,
            format!("{what} (end of the screen):\n{}", tail(scr, 10)),
            fix,
        ))
    };
    let by_hand = || {
        let again = match boot.role {
            crate::context::RoleKind::Lead => format!("run {BIN} reopen {}", boot.job),
            crate::context::RoleKind::Worker
            | crate::context::RoleKind::Reviewer
            | crate::context::RoleKind::Banto
            | crate::context::RoleKind::Ui => "run the same command again".to_string(),
        };
        format!(
            "trust the folder by hand: {} ({}). Then stop the terminal (hc kill {term}) and {again} (it is written in the ledger: {BIN} show {} --full)",
            prompt.by_hand,
            boot.cwd.display(),
            boot.job
        )
    };
    loop {
        // a resume refused by SessionStart (another permission mode) does not wait out the limit
        if boot.resume
            && l.read(|tx| crate::context::resume_refused(tx, boot.bind))
                .unwrap_or(false)
        {
            return Err(Fail::new(
                Code::External,
                format!("the resumed session in terminal {term} runs in another permission mode"),
                format!(
                    "run the same command again (it is written in the ledger: {BIN} show {} --full)",
                    boot.job
                ),
            ));
        }
        // a state shows during the trust prompt too (blocked); that does not count as running
        let (scr, dialog) = match status_state(path, term) {
            Some(Ok(st)) => {
                status = (st.state.clone(), st.msg.clone());
                if st.state != "blocked" {
                    if !boot.needs_mark() || bound(l) {
                        return Ok(answered);
                    }
                    std::thread::sleep(poll);
                    if start.elapsed() < max {
                        continue;
                    }
                    if hc::is_live(path, term) == Some(false) {
                        return Err(ended());
                    }
                    return Err(no_mark(path, term, max));
                }
                let scr = screen(path, term);
                let trust = st.is_trust_dialog(&scr, prompt.mark);
                match dialog_of(&scr, trust, prompt.mark) {
                    Some(d) => (scr, Some(d)),
                    // a screen bnt does not answer: started, unless the agent needs the SessionStart mark (its hook review
                    // or another prompt can be blocked too); then wait for the mark, and stop it at the limit
                    None if !boot.needs_mark() || bound(l) => return Ok(answered),
                    None => (scr, None),
                }
            }
            Some(Err(())) => return Err(ended()),
            // SessionStart came after the trust and added-folder prompts: the agent started
            _ if bound(l) => return Ok(answered),
            None => {
                status = (String::from("none"), String::new());
                let scr = screen(path, term);
                let d = dialog_of(&scr, false, prompt.mark);
                (scr, d)
            }
        };
        // the agent quit at the trust prompt (the words it leaves are on the screen): only the shell is left, so do not
        // type anything more into it
        if prompt.quit_mark.is_some_and(|m| scr.contains(m)) {
            return Err(stuck(
                l,
                Seen::AgentGone,
                &status,
                &scr,
                format!(
                    "the agent in terminal {term} quit at the trust prompt (the folder is not trusted); only the shell is left"
                ),
                by_hand(),
            )?);
        }
        let mut refused = None;
        let at_prompt = dialog.is_some();
        let trust_up = matches!(dialog, Some(Dialog::Trust));
        match dialog {
            Some(Dialog::Trust) => {
                if !allow_trust {
                    return Err(stuck(
                        l,
                        Seen::TrustDialog,
                        &status,
                        &scr,
                        format!(
                            "terminal {term} is stuck at the trust prompt (a folder outside the workspace)"
                        ),
                        format!(
                            "a person checks the screen and answers (hc keys {term} …), or {}",
                            by_hand()
                        ),
                    )?);
                }
                // the keys follow the selection on the screen (down until the trust choice is selected, then enter
                // only), so a resend never moves the cursor off it
                let keys = prompt.answer.keys(&scr);
                if should_answer(&mut last, Answer::Trust(keys)) {
                    let _ = hc::keys(path, term, keys);
                    answered.trust.push(keys);
                }
            }
            Some(Dialog::AddDir(Some(d))) if add_dir_matches(&d, add_dirs) => {
                if should_answer(&mut last, Answer::AddDir(d.clone())) {
                    let _ = hc::keys(path, term, &["down", "enter"]);
                    if !answered.add_dirs.contains(&d) {
                        answered.add_dirs.push(d);
                    }
                }
            }
            Some(Dialog::AddDir(d)) => {
                refused = Some(d.map_or_else(
                    || "(cannot read the folder)".to_string(),
                    |d| d.display().to_string(),
                ));
            }
            None => {}
        }
        if start.elapsed() >= max {
            if !at_prompt {
                // Not at a prompt: unless hc says the terminal is gone, do not call it a failure (the load can delay
                // both the SessionStart hook and hc's status)
                if hc::is_live(path, term) == Some(false) {
                    return Err(ended());
                }
                if boot.needs_mark() {
                    return Err(no_mark(path, term, max));
                }
                // no hc status and only a shell prompt on the screen: the agent is not running there (checked only at
                // the limit, as the shell prompt shows right after launch before the agent draws)
                if status.0 == "none" && hc::shows_only_shell(boot.agent, &scr) {
                    return Err(stuck(
                        l,
                        Seen::AgentGone,
                        &status,
                        &scr,
                        format!(
                            "cannot confirm in {} s that terminal {term} started: hc has no status for it and the screen shows only a shell prompt (the agent is not running)",
                            max.as_secs()
                        ),
                        format!(
                            "look at the screen with hc read {term}. After fixing it, run the same command again"
                        ),
                    )?);
                }
                let waited = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                let pending = l.write(|tx| {
                    crate::context::record_boot_pending(
                        tx, boot.job, boot.role, term, boot.bind, waited,
                    )
                })?;
                if pending {
                    answered.pending = Some(format!(
                        "Still confirming that terminal {term} started: no SessionStart binding within {} s, but the terminal is live and not at a prompt (recorded {} in events; {} is recorded when the binding comes). Check: {BIN} show {} --full (events, terminal bound=yes) or hc read {term}",
                        max.as_secs(),
                        names::OP_BOOT_PENDING,
                        names::OP_BOOT_CONFIRMED,
                        boot.job
                    ));
                }
                return Ok(answered);
            }
            let secs = max.as_secs();
            let fail = if trust_up {
                stuck(
                    l,
                    Seen::TrustDialog,
                    &status,
                    &scr,
                    format!(
                        "cannot confirm in {secs} s that terminal {term} started: the trust prompt is still up (hc state {}; the answer {} did not take)",
                        status.0,
                        trust_keys(&answered.trust)
                    ),
                    by_hand(),
                )?
            } else {
                let why = refused.map_or_else(String::new, |d| {
                    format!(": the added-folder prompt ({d}) was not answered, it is not a folder bnt passed to --add-dir")
                });
                stuck(
                    l,
                    Seen::Other,
                    &status,
                    &scr,
                    format!("cannot confirm in {secs} s that terminal {term} started{why}"),
                    format!(
                        "look at the screen with hc read {term} and deal with it (it is written in the ledger)"
                    ),
                )?
            };
            return Err(fail);
        }
        std::thread::sleep(poll);
    }
}

/// The failure of a terminal whose agent did not bind within `max` though it needs the SessionStart mark
/// ([`Boot::needs_mark`]): the hooks of bnt did not run there, so its gate is not alive. The terminal is stopped.
fn no_mark(path: &Path, term: &str, max: Duration) -> Fail {
    let _ = hc::kill_and_rm(path, term);
    Fail::new(
        Code::External,
        format!(
            "terminal {term} started, but the SessionStart hook of {BIN} did not run there within {} s, so its gate is not alive (the agent skips hooks the user has not trusted). The terminal was stopped",
            max.as_secs()
        ),
        format!(
            "check with {BIN} doctor, trust the {BIN} hooks in /hooks of codex, then run the same command again (it is written in the ledger)"
        ),
    )
}

/// The checks before worker (the lead, running, the task name, the length of the terminal name): (job, terminal name).
pub fn worker_precheck(
    conn: &Connection,
    ctx: &Ctx,
    task: &str,
    reviewer: bool,
) -> Res<(JobFull, String)> {
    let what = if reviewer { "reviewer" } else { "worker" };
    ctx.require_role(&[crate::context::RoleKind::Lead], &format!("{BIN} {what}"))?;
    if !records::valid_task_name(task) {
        return Err(Fail::usage(
            format!("bad task name: {task}"),
            "a task name is lowercase letters, digits and hyphens, up to 24 characters",
        ));
    }
    let r = records::must_job_full(conn, ctx.job_name()?)?;
    if r.state != JobState::Active {
        return Err(Fail::new(
            Code::Transition,
            format!("the job is {} now", r.state.label()),
            format!(
                "workers and reviewers can be launched only while active (if awaiting final or waiting, read the banto's answer with {BIN} inbox)"
            ),
        ));
    }
    let jt = if reviewer {
        JobTerm::Reviewer(task)
    } else {
        JobTerm::Worker(task)
    };
    let term = crate::context::job_term(conn, &r.name, &r.short, jt)?;
    term_fits(&term, task)?;
    Ok((r, term))
}

/// Refuses a terminal name longer than [`TERM_MAX`]; the fix names the longest task name that fits in `term`.
pub fn term_fits(term: &str, task: &str) -> Res<()> {
    let n = term.chars().count();
    if n <= TERM_MAX {
        return Ok(());
    }
    let fit = TERM_MAX.saturating_sub(n - task.chars().count());
    Err(Fail::usage(
        format!("terminal name {term} is {n} characters; hc run takes at most {TERM_MAX}"),
        format!("use a task name of at most {fit} characters"),
    ))
}

/// The ledger writes of worker (copies the brief into tasks, writes the terminal and the bind).
#[allow(clippy::too_many_arguments)]
pub fn worker_tx(
    conn: &Connection,
    ctx: &Ctx,
    task: &str,
    b: &Brief,
    brief_sha: &str,
    term: &str,
    bind: &str,
    wt: &Worktree,
    model: &str,
) -> Res<()> {
    let (r, _) = worker_precheck(conn, ctx, task, false)?;
    let p = TaskPatch {
        wave: b.wave,
        verify: Some(b.verify.clone()),
        setup: None,
        review: Some(b.review),
        allow: None,
    };
    records::upsert_task(conn, &r.name, task, &p, "lead")?;
    conn.execute(
        "UPDATE tasks SET setup=?3, allow=?4, worker=?5, wt=?6, branch=?7, removed_at=NULL WHERE job=?1 AND task=?2",
        params![
            r.name,
            task,
            b.setup,
            b.scope,
            term,
            wt.path.display().to_string(),
            wt.branch
        ],
    )?;
    crate::context::register_term(conn, term, &r.name, &Role::Worker(task.into()), bind)?;
    message::event(
        conn,
        Some(&r.name),
        "lead",
        "note",
        &json!({"op": names::OP_WORKER_LAUNCH, "task": task, "term": term, "model": model, "brief_sha": brief_sha,
               "wt": wt.path.display().to_string(), "branch": wt.branch}),
    )?;
    Ok(())
}

/// The checks before reviewer (the task exists, after its worker started, REVIEW: yes).
pub fn reviewer_task(conn: &Connection, job: &str, task: &str) -> Res<records::TaskRow> {
    let t = records::get_task(conn, job, task)?.ok_or_else(|| {
        Fail::new(
            Code::Guard,
            format!("no task {task}"),
            format!("launch the worker first with {BIN} worker {task}"),
        )
    })?;
    if !t.review {
        return Err(Fail::new(
            Code::Guard,
            format!("task {task} is REVIEW: no"),
            "a reviewer is only for REVIEW: yes tasks (if needed, set REVIEW: yes in the brief and run bnt worker again)",
        ));
    }
    if t.wt.as_deref().is_none_or(|w| !Path::new(w).is_dir()) {
        return Err(Fail::new(
            Code::Guard,
            format!("task {task} has no worktree"),
            format!("launch the worker first with {BIN} worker {task}"),
        ));
    }
    Ok(t)
}

pub fn reviewer_tx(
    conn: &Connection,
    ctx: &Ctx,
    task: &str,
    term: &str,
    bind: &str,
    model: &str,
) -> Res<()> {
    let (r, _) = worker_precheck(conn, ctx, task, true)?;
    reviewer_task(conn, &r.name, task)?;
    crate::context::register_term(conn, term, &r.name, &Role::Reviewer(task.into()), bind)?;
    message::event(
        conn,
        Some(&r.name),
        "lead",
        "note",
        &json!({"op": "reviewer", "task": task, "term": term, "model": model}),
    )?;
    Ok(())
}

/// The worker's start text. It holds the whole brief and the "next steps" that `next` gives now
/// ([`crate::guide::worker_wake`]), so the worker need not read worker.md, the brief and next right after it starts (the
/// brief file stays the source). `external` (the wrapped text of `bnt worker --external-file`) goes right after the
/// brief text.
pub fn worker_prompt(
    env: &Env,
    root: &Path,
    job: &str,
    task: &str,
    steps: &str,
    external: Option<&str>,
) -> Res<String> {
    let home = env.home()?;
    let doc = home.join(names::DOCS_DIR_REL).join(names::WORKER_DOC);
    let bin = home.join(names::BIN_LINK_REL);
    let brief = brief_path(root, job, task);
    let body = std::fs::read_to_string(&brief)?;
    Ok(format!(
        "You are the {BIN} worker. Start right away from the brief and the next step below (no need to read the brief or {BIN} next again). Run {BIN} with the absolute path {}. The three levels of judgment and what you do not do are in {} (read it when in doubt and before you stop). {}\n\n## Brief ({})\n{}\n\n## Next step\n{}",
        bin.display(),
        doc.display(),
        crate::launch::quiet_rule(env),
        brief.display(),
        crate::external::append_external(body.trim_end(), external).trim_end(),
        steps.trim_end()
    ))
}

/// The reviewer's start text. It holds the whole brief, what to review that `next` gives now (the worker's report, the
/// diff) and where to write the result ([`crate::guide::reviewer_wake`]), so the reviewer need not read reviewer.md, the
/// brief and next.
pub fn reviewer_prompt(
    env: &Env,
    root: &Path,
    r: &JobFull,
    t: &records::TaskRow,
    steps: &str,
) -> Res<String> {
    let home = env.home()?;
    let doc = home.join(names::DOCS_DIR_REL).join(names::REVIEWER_DOC);
    let bin = home.join(names::BIN_LINK_REL);
    let target = match (&t.branch, &r.branch) {
        (Some(b), Some(int)) => {
            format!("branch {b} (the diff against the integration branch {int})")
        }
        _ => format!("worktree {}", t.wt.as_deref().unwrap_or("-")),
    };
    let brief = brief_path(root, &r.name, &t.task);
    let body = std::fs::read_to_string(&brief)?;
    Ok(format!(
        "You are the {BIN} reviewer. Read-only, you review the brief below and {target} (no need to read the brief or {BIN} next again). Run {BIN} with the absolute path {}. The rules are in {} (read it when in doubt and before you stop). {}\n\n## Brief ({})\n{}\n\n## Next step\n{}",
        bin.display(),
        doc.display(),
        crate::launch::quiet_rule(env),
        brief.display(),
        body.trim_end(),
        steps.trim_end()
    ))
}

// ---------------------------------------------------------------- report

/// The mark on the first line of a report (`STATUS: DONE`, `VERDICT: OK`, …; from the message body).
pub fn report_mark(body: &str) -> Option<String> {
    body.lines()
        .map(str::trim)
        .find(|l| l.starts_with("STATUS:") || l.starts_with("VERDICT:"))
        .map(|l| l.chars().take(40).collect())
}

/// The first word after the first `STATUS:` line of a report, in upper case (`BLOCKED`, `NEEDS_CONTEXT`, `DONE`, …).
/// None without the line or the word (it reads the same line as [`report_mark`]).
pub fn report_status(body: &str) -> Option<String> {
    let line = body
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("STATUS:"))?;
    let word = line
        .trim_start_matches("STATUS:")
        .trim()
        .split(|c: char| c.is_whitespace() || c == '（' || c == '(' || c == '。' || c == '、')
        .next()
        .filter(|w| !w.is_empty())?;
    Some(word.to_uppercase())
}

/// The STATUS words a worker's report may have (report refuses others and none).
pub const STATUS_WORDS: &[&str] = &["DONE", "BLOCKED", "NEEDS_CONTEXT"];

/// A format violation of a report (a worker's [`report_status`] must be one of [`STATUS_WORDS`]; a reviewer's
/// [`crate::guide::verdict`] must be readable). A violation is a Fail with exit GUARD (the fix shows the right format).
/// report checks this before posting (no message is posted).
pub fn report_format_problem(role: &Role, body: &str) -> Option<Fail> {
    match role {
        Role::Reviewer(_) => crate::guide::verdict(body).is_none().then(|| {
            Fail::new(
                Code::Guard,
                "the report has no VERDICT line (the report was not posted; the file was kept)",
                format!(
                    "write a line `VERDICT: OK` or `{}` at the start of a line (no `- `, `**` or `#` before it), then {BIN} report again",
                    names::VERDICT_NEEDS_FIX_LINE
                ),
            )
        }),
        _ => {
            let word = report_status(body);
            if word
                .as_deref()
                .is_some_and(|w| STATUS_WORDS.contains(&w))
            {
                return None;
            }
            let what = match word {
                None => "the report has no STATUS line".to_string(),
                Some(w) => format!("cannot read the STATUS word {w} of the report"),
            };
            Some(Fail::new(
                Code::Guard,
                format!("{what} (the report was not posted; the file is kept)"),
                format!(
                    "write a line that starts with `STATUS: DONE`, `STATUS: BLOCKED` or `STATUS: NEEDS_CONTEXT` (it need not be the first line; put no `- `, `**` or `#` in front), then run {BIN} report again"
                ),
            ))
        }
    }
}

/// The STATUS of a worker that asks (a rework that answers it does not count as a rework).
pub fn is_question(status: &str) -> bool {
    matches!(status, "BLOCKED" | "NEEDS_CONTEXT")
}

/// The limit of answers to questions (reworks for BLOCKED or NEEDS_CONTEXT) and instructions before the report
/// (reworks while there is no report yet), together, per task (the 4th is exit 5).
pub const ANSWER_MAX: i64 = 3;
/// The op of the events note that counts the answer and pre-report reworks.
pub const OP_REWORK_ANSWER: &str = "rework-answer";
/// The op of the events note that records a rework sent past [`REWORK_MAX`] on the banto's answer (task, question).
pub const OP_REWORK_OVER: &str = "rework-over-limit";
/// The op of the events note that says a rework to a merged task undid its merged state.
pub const OP_REWORK_REOPEN: &str = "rework-reopen";

/// A rework to a merged task undoes the merged state (sets `merged_at` back to empty). next, land, merge, the wave gate
/// and the state in the UI all read `merged_at`, so this goes back to "report → verify → merge again". A task that was
/// also cleaned up gets `removed_at` back to empty too (else it would count as ended), so next asks to relaunch the
/// worker. The time of the earlier merge stays in events (merge, and `merged_at` of this note).
fn reopen_merged(conn: &Connection, job: &str, t: &records::TaskRow) -> Res<Option<String>> {
    let Some(at) = t.merged_at else {
        return Ok(None);
    };
    let n = conn.execute(
        "UPDATE tasks SET merged_at=NULL, removed_at=NULL WHERE job=?1 AND task=?2 AND merged_at IS NOT NULL",
        params![job, t.task],
    )?;
    if n == 0 {
        return Ok(None);
    }
    message::event(
        conn,
        Some(job),
        "lead",
        "note",
        &json!({"op": OP_REWORK_REOPEN, "task": t.task, "merged_at": at}),
    )?;
    Ok(Some(format!(
        "Cleared merged (after the new report, merge again with {BIN} verify {task} → {BIN} merge {task})",
        task = t.task
    )))
}

/// The body of the worker's latest report (None when none).
pub fn last_worker_report(conn: &Connection, job: &str, task: &str) -> Res<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT body FROM messages WHERE job=?1 AND kind='report' AND sender=?2
             ORDER BY id DESC LIMIT 1",
            params![job, Role::Worker(task.into()).addr()],
            |r| r.get(0),
        )
        .optional()?)
}

/// When the worker or reviewer (`role`) owes a report, the mark of that span. None when its own report came after the
/// start of the span, when the task is merged, cleaned up or has no row, when the job is closed (held, done; report
/// refuses), or when the role is not a worker or reviewer.
///
/// - Worker: the span starts at the last rework or answer to `worker:<task>` (0 when none). The mark is `message:<ID>`.
///   It owes a report while no report from `worker:<task>` came after that ID
/// - Reviewer: reworks go to the worker, not the reviewer, so the span starts at the later of the last reviewer start
///   (events note op=reviewer, the same query as reviewer_started_at of guide) and the last rework or answer to
///   `reviewer:<task>`. The mark is `event:<seq>` or `message:<ID>`. It owes a report while no report from
///   `reviewer:<task>` came after that time
///
/// The Stop hook uses it to find "stopped without reporting". [`crate::wait::unreported_workers`] differs: any report at
/// all counts as reported (it does not look after a rework).
pub fn report_due(conn: &Connection, job: &str, role: &Role) -> Res<Option<String>> {
    let Some(task) = role.task() else {
        return Ok(None);
    };
    let addr = role.addr();
    let open: bool = conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM tasks t JOIN jobs r ON r.name=t.job
           WHERE t.job=?1 AND t.task=?2 AND t.removed_at IS NULL AND t.merged_at IS NULL
             AND {})",
            crate::lifecycle::sql_not_closed("r.state")
        ),
        params![job, task],
        |r| r.get(0),
    )?;
    if !open {
        return Ok(None);
    }
    // the last rework or answer to itself (ID, time)
    let last_message: Option<(i64, i64)> = conn
        .query_row(
            "SELECT id, created_at FROM messages WHERE job=?1 AND recipient=?2 AND kind IN ('rework','answer')
             ORDER BY id DESC LIMIT 1",
            params![job, addr],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if matches!(role, Role::Reviewer(_)) {
        let launch: Option<(i64, i64)> = conn
            .query_row(
                "SELECT seq, at FROM events WHERE job=?1 AND ev='note'
                   AND json_extract(data, '$.op')='reviewer' AND json_extract(data, '$.task')=?2
                 ORDER BY seq DESC LIMIT 1",
                params![job, task],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (mark, since) = match (launch, last_message) {
            (Some((_, la)), Some((id, ma))) if ma > la => (format!("message:{id}"), ma),
            (Some((seq, la)), _) => (format!("event:{seq}"), la),
            (None, Some((id, ma))) => (format!("message:{id}"), ma),
            (None, None) => ("message:0".to_string(), 0),
        };
        let reported: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE job=?1 AND sender=?2 AND kind='report' AND created_at>?3)",
            params![job, addr, since],
            |r| r.get(0),
        )?;
        return Ok((!reported).then_some(mark));
    }
    let start = last_message.map(|(id, _)| id).unwrap_or(0);
    let reported: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE job=?1 AND sender=?2 AND kind='report' AND id>?3)",
        params![job, addr, start],
        |r| r.get(0),
    )?;
    Ok((!reported).then(|| format!("message:{start}")))
}

/// The body of report (the path and sha on the first line, then the content; cut when it does not fit the message limit).
/// With `summarize`, the content shrinks to [`report_summary`] and one line with the path of the whole text goes at the
/// end.
pub fn report_body(path: &Path, text: &str, sha: &str, summarize: bool) -> String {
    let head = format!("Report: {} (sha {})\n\n", path.display(), &sha[..12]);
    let summary;
    let text = if summarize {
        summary = format!(
            "{}\n\n{SUMMARY_TRAILER}{}){SUMMARY_MARK}\n",
            report_summary(text),
            path.display()
        );
        summary.as_str()
    } else {
        text
    };
    let room = BODY_MAX - head.len() - 200;
    if text.len() <= room {
        return format!("{head}{text}");
    }
    format!(
        "{head}{}\n\n{CUT_TRAILER}{}){CUT_MARK}\n",
        message::cut_at(text, room),
        path.display()
    )
}

/// The start of the last line of a summarized report body ([`report_body`]; not counted as section content).
pub const SUMMARY_TRAILER: &str = "(summary. Full text: ";
/// The start of the last line of a report body that was cut for length.
pub const CUT_TRAILER: &str = "(cut here. Full text: ";

/// A mark on the last line of a summarized report that does not depend on the language (it still tells it apart when the
/// text of [`SUMMARY_TRAILER`] changes).
pub const SUMMARY_MARK: &str = "<!-- bnt:summary -->";
/// A mark on the last line of a cut report that does not depend on the language.
pub const CUT_MARK: &str = "<!-- bnt:cut -->";

/// The heading words of the sections a summary keeps (case-sensitive).
pub const SUMMARY_HEADINGS: &[&str] = &[
    "STATUS",
    "VERIFY",
    "ASSUMED",
    "CONCERNS",
    "QUESTION",
    "未確認",
    "前提",
    "懸念",
    "推測",
];
/// How many first lines are kept when no section is kept.
pub const SUMMARY_HEAD_LINES: usize = 40;

/// Whether the worker's report goes into the message summarized (only for kind repo or machine and a report whose STATUS
/// is DONE).
pub fn report_summarized(kind: JobKind, role: &Role, text: &str) -> bool {
    matches!(role, Role::Worker(_))
        && matches!(kind, JobKind::Repo | JobKind::Machine)
        && report_status(text).as_deref() == Some("DONE")
}

/// The heading depth of each line (None for lines that are not headings; `#` inside ``` is not a heading).
pub fn heading_levels(lines: &[&str]) -> Vec<Option<usize>> {
    let mut fence = false;
    lines
        .iter()
        .map(|l| {
            let t = l.trim_start();
            if t.starts_with("```") {
                fence = !fence;
                return None;
            }
            if fence || !t.starts_with('#') {
                return None;
            }
            Some(t.chars().take_while(|&c| c == '#').count())
        })
        .collect()
}

/// The summary of a report: the STATUS line and the sections whose heading holds a word of [`SUMMARY_HEADINGS`] (up to
/// the next heading of the same or a higher level). Without such sections, the first [`SUMMARY_HEAD_LINES`] lines (and
/// the STATUS line). `#` inside ``` is not a heading.
pub fn report_summary(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let level = heading_levels(&lines);
    let mut keep = vec![false; lines.len()];
    let mut any = false;
    let mut i = 0;
    while i < lines.len() {
        match level[i] {
            Some(lv) if SUMMARY_HEADINGS.iter().any(|w| lines[i].contains(w)) => {
                any = true;
                let end = (i + 1..lines.len())
                    .find(|&j| level[j].is_some_and(|l| l <= lv))
                    .unwrap_or(lines.len());
                keep[i..end].iter_mut().for_each(|k| *k = true);
                i = end;
            }
            _ => i += 1,
        }
    }
    if !any {
        let n = lines.len().min(SUMMARY_HEAD_LINES);
        keep[..n].iter_mut().for_each(|k| *k = true);
    }
    if let Some(s) = lines.iter().position(|l| l.trim().starts_with("STATUS:")) {
        keep[s] = true;
    }
    // the kept lines in their order, with one empty line where lines were skipped
    let mut out: Vec<&str> = Vec::new();
    let mut prev: Option<usize> = None;
    for (j, l) in lines.iter().enumerate().filter(|(j, _)| keep[*j]) {
        if prev.is_some_and(|p| p + 1 != j) && out.last().is_some_and(|l| !l.trim().is_empty()) {
            out.push("");
        }
        out.push(l);
        prev = Some(j);
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out.join("\n")
}

/// The post of `bnt report` (exit 6 when the job is held or done; closing still posts). The body is the whole text or
/// the summary, by the job's kind and the report's STATUS ([`report_summarized`]).
pub fn report_tx(
    conn: &Connection,
    ctx: &Ctx,
    path: &Path,
    text: &str,
    sha: &str,
) -> Res<PostResult> {
    let role = ctx.require_role(
        &[
            crate::context::RoleKind::Worker,
            crate::context::RoleKind::Reviewer,
        ],
        &format!("{BIN} report"),
    )?;
    let task = role.task().unwrap_or_default().to_string();
    let job = records::must_job_full(conn, ctx.job_name()?)?;
    if job.state == JobState::Held || job.state == JobState::Done {
        return Err(Fail::new(
            Code::Closed,
            format!(
                "job {} is {} (the report was not posted; the file is kept)",
                job.name,
                job.state.label()
            ),
            "the lead has already closed it. Leave the report file as it is and end the turn",
        ));
    }
    // no report while unread messages to itself (reworks, answers, more instructions) are left: reporting without reading
    // them would make the lead think the instructions are in (withdrawn ones do not count)
    let unread = message::unread_instructions(conn, &job.name, &role.addr())?;
    if unread > 0 {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "you have {unread} unread messages (the report was not posted; the file is kept)"
            ),
            format!(
                "read it with {BIN} inbox, then report again (apply the instructions, rewrite the report file and run {BIN} report)"
            ),
        ));
    }
    // refuse the report of an earlier attempt (cmd_report's [`superseded_attempt`] refuses the terminal from before a
    // restart first)
    match role {
        Role::Reviewer(_) => {
            if let Some((reviewer_at, worker_at)) =
                reviewer_older_than_report(conn, &job.name, &task)?
            {
                return Err(Fail::new(
                    Code::Guard,
                    format!(
                        "a reviewer report of an earlier attempt (a new worker report came at {1} after this reviewer was launched at {0}; the report was not posted; the file is kept)",
                        timefmt::local_full(reviewer_at),
                        timefmt::local_full(worker_at)
                    ),
                    format!(
                        "end the turn (the reviewer the lead relaunches with {BIN} reviewer {task} reviews the current report)"
                    ),
                ));
            }
        }
        _ => {
            if let Some(rw) = stale_after_rework(conn, &job.name, &task, sha)? {
                return Err(Fail::new(
                    Code::Guard,
                    format!(
                        "the report file is the same as the report before the rework (message {rw}) (sha {}). It is a report of an earlier attempt, so it was not posted",
                        &sha[..12]
                    ),
                    format!(
                        "apply the rework, rewrite {}, then run {BIN} report",
                        path.display()
                    ),
                ));
            }
        }
    }
    let body = &report_body(path, text, sha, report_summarized(job.kind, role, text));
    let posted = message::insert_message(
        conn,
        &NewMessage {
            job: &job.name,
            kind: crate::message::MessageKind::Report,
            sender: &role.addr(),
            recipient: "lead",
            ref_: None,
            body,
            decisions: None,
            approve: None,
            wait_ok: false,
            dedup: true,
            head: None,
        },
        timefmt::now_ms(),
    )?;
    if matches!(role, Role::Worker(_)) {
        conn.execute(
            "UPDATE tasks SET report_sha=?3 WHERE job=?1 AND task=?2",
            params![job.name, task, sha],
        )?;
    }
    let mut notes = Vec::new();
    if job.state == JobState::Closing {
        notes.push("Delivery: closing (the job does not close until the lead reads it)".into());
    }
    Ok(PostResult {
        posted,
        kind: MessageKind::Report,
        job: job.name,
        recipient: "lead".into(),
        state: job.state,
        notes,
        next: format!("end the turn (if a rework comes, read it with {BIN} inbox)"),
    })
}

/// Whether the worker's report came after the reviewer was last started (events op=reviewer). If so, (when it was
/// started, when the worker's latest report came). `bnt reviewer` restarts that reviewer as the earlier round, and
/// `bnt report` refuses it as the reviewer's report of an earlier attempt.
pub fn reviewer_older_than_report(
    conn: &Connection,
    job: &str,
    task: &str,
) -> Res<Option<(i64, i64)>> {
    let started: Option<i64> = conn.query_row(
        "SELECT max(at) FROM events WHERE job=?1 AND ev='note'
           AND json_extract(data, '$.op')='reviewer' AND json_extract(data, '$.task')=?2",
        params![job, task],
        |r| r.get(0),
    )?;
    let report: Option<i64> = conn.query_row(
        "SELECT max(created_at) FROM messages WHERE job=?1 AND kind='report' AND sender=?2",
        params![job, Role::Worker(task.into()).addr()],
        |r| r.get(0),
    )?;
    Ok(match (started, report) {
        (Some(v), Some(d)) if d > v => Some((v, d)),
        _ => None,
    })
}

/// When a rework (not withdrawn) came after the worker's latest report and the sha of the report about to be posted
/// equals the earlier report (tasks.report_sha), the ID of that rework message (the earlier attempt's report is posted
/// again as it is).
pub fn stale_after_rework(conn: &Connection, job: &str, task: &str, sha: &str) -> Res<Option<i64>> {
    let worker = Role::Worker(task.into()).addr();
    let last_sha: Option<String> = conn
        .query_row(
            "SELECT report_sha FROM tasks WHERE job=?1 AND task=?2",
            params![job, task],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if last_sha.as_deref() != Some(sha) {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT id FROM messages WHERE job=?1 AND kind='rework' AND recipient=?2 AND superseded=0
               AND id > coalesce((SELECT max(id) FROM messages WHERE job=?1 AND kind='report' AND sender=?2), 0)
             ORDER BY id DESC LIMIT 1",
            params![job, worker],
            |r| r.get(0),
        )
        .optional()?)
}

/// Whether it is a worker or reviewer from before a restart (`BANTO_BIND` is not in the ledger, and a terminal of the
/// same job and role is registered with another bind). If so, the text that refuses it as an earlier attempt (exit 3, the
/// same code as no binding, with its own fix).
pub fn superseded_attempt(conn: &Connection, ctx: &Ctx, bind: Option<&str>) -> Res<Option<Fail>> {
    let (Some(role @ (Role::Worker(_) | Role::Reviewer(_))), Some(job), Some(bind)) =
        (&ctx.role, &ctx.job, bind)
    else {
        return Ok(None);
    };
    if matches!(ctx.binding, crate::context::Binding::Bound) {
        return Ok(None);
    }
    let known: i64 = conn.query_row(
        "SELECT count(*) FROM terms WHERE bind=?1",
        params![bind],
        |r| r.get(0),
    )?;
    if known > 0 {
        return Ok(None);
    }
    let Some(crate::context::LatestTerm { name: term, .. }) =
        crate::context::latest_term(conn, &role.addr(), Some(job))?
    else {
        return Ok(None);
    };
    let cmd = if matches!(role, Role::Reviewer(_)) {
        "reviewer"
    } else {
        "worker"
    };
    Ok(Some(Fail::context(
        format!(
            "a {} of an earlier attempt (terminal {term} was relaunched with {BIN} {cmd} and the current attempt has another bind; the report was not posted; the file is kept)",
            role.kind()
        ),
        format!(
            "end the turn (the {} of the current attempt goes on; do not write from this terminal)",
            role.kind()
        ),
    )))
}

// ---------------------------------------------------------------- rework

/// When the next rework is an answer (not counted as a rework), its name: there is no report yet (an instruction before
/// the report), or the latest report is BLOCKED or NEEDS_CONTEXT (an answer to a question). Together they have their own
/// limit of [`ANSWER_MAX`]. None for a rework.
pub fn rework_what(conn: &Connection, job: &str, task: &str) -> Res<Option<&'static str>> {
    Ok(match last_worker_report(conn, job, task)? {
        None => Some("instructions before the report"),
        Some(b) => report_status(&b)
            .is_some_and(|st| is_question(&st))
            .then_some("answer to a question"),
    })
}

/// How many answers and pre-report instructions the task got (compared with [`ANSWER_MAX`]).
pub fn answer_count(conn: &Connection, job: &str, task: &str) -> Res<i64> {
    Ok(conn.query_row(
        "SELECT count(*) FROM events WHERE job=?1 AND ev='note'
           AND json_extract(data, '$.op')=?2 AND json_extract(data, '$.task')=?3",
        params![job, OP_REWORK_ANSWER, task],
        |r| r.get(0),
    )?)
}

/// The id of a question the lead posted, given to `post rework --answered` (parsed once from the command line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuestionId(pub i64);

/// Checks that question `q` is a question of `job` that the banto answered and that no rework went past the limit on it
/// yet. Returns `q` for the events note.
fn check_over_answer(conn: &Connection, job: &str, q: QuestionId) -> Res<QuestionId> {
    let fix = format!(
        "give the ID of a question of this job that the banto answered to go on (post one with {})",
        message::ask_banto()
    );
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT job, kind FROM messages WHERE id=?1",
            params![q.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let question = MessageKind::Question.as_str();
    match row {
        Some((j, k)) if j == job && k == question => {}
        _ => {
            return Err(Fail::new(
                Code::Guard,
                format!("message {} is not a question of job {job}", q.0),
                fix,
            ));
        }
    }
    let answered: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE kind=?1 AND ref=?2)",
        params![MessageKind::Answer.as_str(), q.0],
        |r| r.get(0),
    )?;
    if !answered {
        return Err(Fail::new(
            Code::Guard,
            format!("question {} has no answer from the banto yet", q.0),
            format!("wait for the answer with {}", crate::wait::bg_step("")),
        ));
    }
    let used: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev='note'
           AND json_extract(data, '$.op')=?2 AND json_extract(data, '$.question')=?3)",
        params![job, OP_REWORK_OVER, q.0],
        |r| r.get(0),
    )?;
    if used {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "a rework already went past the limit on the answer to question {}",
                q.0
            ),
            format!("one answer lets one rework through. {fix}"),
        ));
    }
    Ok(q)
}

/// `bnt post rework <task>` (lead → worker). Up to [`REWORK_MAX`] reworks (the next is exit 5 unless `answered` names a
/// question the banto answered, once per question); answers and pre-report instructions up to [`ANSWER_MAX`] on their
/// own.
pub fn rework_tx(
    conn: &Connection,
    ctx: &Ctx,
    task: &str,
    body: &str,
    answered: Option<QuestionId>,
) -> Res<PostResult> {
    ctx.require_role(
        &[crate::context::RoleKind::Lead],
        &format!("{BIN} post rework"),
    )?;
    let job = records::must_job_full(conn, ctx.job_name()?)?;
    if job.state != JobState::Active {
        return Err(Fail::new(
            Code::Transition,
            format!("the job is {} now", job.state.label()),
            "rework only while active",
        ));
    }
    if body.trim().is_empty() {
        return Err(Fail::usage(
            "the body is empty",
            format!(
                "pass what to fix on stdin or with --file ({BIN} post rework {task} < findings.md)"
            ),
        ));
    }
    if body.len() > BODY_MAX {
        return Err(Fail::new(
            Code::TooLarge,
            format!(
                "the body is {} bytes, over the limit {BODY_MAX}",
                body.len()
            ),
            "put long content in a file and write its path in the body",
        ));
    }
    let t = records::get_task(conn, &job.name, task)?
        .filter(|t| t.worker.is_some())
        .ok_or_else(|| {
            Fail::new(
                Code::Guard,
                format!("task {task} has no worker"),
                format!("launch it first with {BIN} worker {task}"),
            )
        })?;
    let recipient = Role::Worker(task.into()).addr();
    let m = NewMessage {
        job: &job.name,
        kind: crate::message::MessageKind::Rework,
        sender: "lead",
        recipient: &recipient,
        ref_: None,
        body,
        decisions: None,
        approve: None,
        wait_ok: false,
        dedup: true,
        head: None,
    };
    // a rerun (the same body, still unread, within 60 seconds) does not count; check for duplicates before counting
    let dup: Option<i64> = conn
        .query_row(
            &format!(
                "SELECT id FROM messages m WHERE job=?1 AND kind='rework' AND recipient=?2 AND body=?3
               AND {} AND created_at>=?4 ORDER BY id DESC LIMIT 1",
                message::UNREAD_WHERE
            ),
            params![
                job.name,
                recipient,
                body,
                timefmt::now_ms() - message::DEDUP_MS
            ],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(what) = rework_what(conn, &job.name, task)? {
        let answers = answer_count(conn, &job.name, task)?;
        if dup.is_none() && answers >= ANSWER_MAX {
            return Err(Fail::new(
                Code::Guard,
                format!(
                    "task {task} already had {answers} answers to questions and instructions before the report (up to {ANSWER_MAX} in all)"
                ),
                format!("answers are up to {ANSWER_MAX}. Ask the banto with {}", message::ask_banto()),
            )
            .with_reason(Reason::AnswerLimit));
        }
        let posted = message::insert_message(conn, &m, timefmt::now_ms())?;
        let n = match posted {
            Posted::New(_) => {
                message::event(
                    conn,
                    Some(&job.name),
                    "lead",
                    "note",
                    &json!({"op": OP_REWORK_ANSWER, "task": task, "what": what}),
                )?;
                answers + 1
            }
            Posted::Rerun(_) => answers,
        };
        let mut notes = vec![format!(
            "{what} {n}/{ANSWER_MAX} (not counted as a rework; rework {}/{REWORK_MAX})",
            t.rework
        )];
        notes.extend(reopen_merged(conn, &job.name, &t)?);
        return Ok(PostResult {
            posted,
            kind: MessageKind::Rework,
            job: job.name,
            recipient,
            state: job.state,
            notes,
            next: format!("wait for the worker's report: {}", crate::wait::bg_step("")),
        });
    }
    // past the limit only on a question the banto answered, once per question
    let over = match (dup, answered) {
        (None, _) if t.rework < REWORK_MAX => None,
        (None, None) => {
            return Err(Fail::new(
                Code::Guard,
                format!(
                    "task {task} already had {} reworks (up to {REWORK_MAX})",
                    t.rework
                ),
                format!(
                    "rework is up to {REWORK_MAX}. Ask the banto with {} whether to stop or go on; after the banto answers to go on, {BIN} post rework {task} --answered <question ID>",
                    message::ask_banto()
                ),
            ));
        }
        (None, Some(q)) => Some(check_over_answer(conn, &job.name, q)?),
        (Some(_), _) => None,
    };
    let posted = message::insert_message(conn, &m, timefmt::now_ms())?;
    let n = match posted {
        Posted::New(_) => {
            conn.execute(
                "UPDATE tasks SET rework=rework+1 WHERE job=?1 AND task=?2",
                params![job.name, task],
            )?;
            if let Some(q) = over {
                message::event(
                    conn,
                    Some(&job.name),
                    "lead",
                    "note",
                    &json!({"op": OP_REWORK_OVER, "task": task, "question": q.0}),
                )?;
            }
            t.rework + 1
        }
        Posted::Rerun(_) => t.rework,
    };
    let mut notes = vec![match over {
        Some(q) => format!(
            "Rework {n} (past the limit {REWORK_MAX} on the answer to question {})",
            q.0
        ),
        None => format!("Rework {n}/{REWORK_MAX}"),
    }];
    notes.extend(reopen_merged(conn, &job.name, &t)?);
    Ok(PostResult {
        posted,
        kind: MessageKind::Rework,
        job: job.name,
        recipient,
        state: job.state,
        notes,
        next: format!("wait for the worker's report: {}", crate::wait::bg_step("")),
    })
}

/// The name cleanup --stray writes in events.
pub const EV_STRAY_CLEANUP: &str = "stray_cleanup";

/// A live worker or reviewer terminal of a job that is closed (done, held).
#[derive(Debug, Clone, serde::Serialize)]
pub struct Stray {
    pub term: String,
    pub job: String,
    /// the job's state (done, held)
    pub state: JobState,
    pub task: String,
    /// worker or reviewer
    pub role: crate::context::RoleKind,
}

/// Where the candidate worker and reviewer terminals are picked from.
#[derive(Debug, Clone, Copy)]
pub enum Scope<'a> {
    /// all done and held jobs (the banto's cleanup --stray, the warning of status)
    Closed,
    /// one job (any state; finish)
    Job(&'a str),
    /// only the tasks of one job (any state; cleanup <task>, --merged)
    Tasks(&'a str, &'a [String]),
}

/// The candidates (picked from the ledger only): the worker: and reviewer: terms of the jobs in the range ([`Scope`])
/// and tasks.worker not cleaned up. A terminal name bound again in the terms of another job is left out (so that a new
/// job's worker with the same short name is not removed), and so are those removed by cleanup --stray, finish or
/// cleanup (terms.status gone).
pub fn stray_candidates_in(conn: &Connection, scope: Scope) -> Res<Vec<Stray>> {
    let states = crate::lifecycle::sql_list(crate::lifecycle::CLOSED_STATES);
    // ?1: the job (NULL for all closed jobs); ?2: a JSON array of tasks (NULL for all)
    let (job, tasks) = match scope {
        Scope::Closed => (None, None),
        Scope::Job(r) => (Some(r), None),
        Scope::Tasks(r, t) => (Some(r), Some(serde_json::to_string(t)?)),
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT t.name, t.job, r.state, t.role FROM terms t JOIN jobs r ON r.name=t.job
          WHERE (t.role LIKE 'worker:%' OR t.role LIKE 'reviewer:%') AND t.status IS NOT '{gone}'
            AND (CASE WHEN ?1 IS NULL THEN r.state IN ({states}) ELSE t.job=?1 END)
            AND (?2 IS NULL OR substr(t.role, instr(t.role, ':') + 1) IN (SELECT value FROM json_each(?2)))
         UNION
         SELECT k.worker, k.job, r.state, 'worker:' || k.task FROM tasks k JOIN jobs r ON r.name=k.job
          WHERE k.worker IS NOT NULL AND k.removed_at IS NULL
            AND (CASE WHEN ?1 IS NULL THEN r.state IN ({states}) ELSE k.job=?1 END)
            AND (?2 IS NULL OR k.task IN (SELECT value FROM json_each(?2)))
            AND NOT EXISTS(SELECT 1 FROM terms o WHERE o.name=k.worker AND (o.job IS NOT k.job OR o.status IS '{gone}'))
         ORDER BY 1, 2",
        gone = crate::context::TermStatus::Gone
    ))?;
    let rows = stmt
        .query_map(params![job, tasks], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, JobState>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out: Vec<Stray> = Vec::new();
    for (term, job, state, role) in rows {
        if out.iter().any(|s| s.term == term) {
            continue;
        }
        // the rows are worker:<task> or reviewer:<task> (anything else reads as a worker)
        let (kind, task) = role.split_once(':').unwrap_or(("worker", ""));
        let role = match crate::context::RoleKind::parse(kind) {
            Some(RoleKind::Reviewer) => RoleKind::Reviewer,
            Some(RoleKind::Worker | RoleKind::Banto | RoleKind::Lead | RoleKind::Ui) | None => {
                RoleKind::Worker
            }
        };
        out.push(Stray {
            term,
            job,
            state,
            task: task.to_string(),
            role,
        });
    }
    Ok(out)
}

/// The candidates of closed (done, held) jobs ([`Scope::Closed`]).
pub fn stray_candidates(conn: &Connection) -> Res<Vec<Stray>> {
    stray_candidates_in(conn, Scope::Closed)
}

/// A candidate terminal as hc sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    /// live, and its banto.job label is the candidate's job
    Ours,
    /// missing or ended
    Ended,
    /// live, but its banto.job label is another job, or it has none (another program on the same hc took the name; do
    /// not touch)
    Other,
}

/// Looks at the owner of a candidate terminal with `hc get`. None when hc does not answer (get fails, hangs or cannot be
/// read).
fn term_owner(hc_path: &Path, s: &Stray) -> Option<Owner> {
    let c = hc::get_json(hc_path, &s.term).ok()?;
    if c.code != Some(0) {
        return match c.error_kind().as_deref() {
            Some("not_found" | "finished") => Some(Owner::Ended),
            _ => None,
        };
    }
    let t = c.json()?;
    if hc::peer_of_terminal(&t, None) == hc::Peer::Gone {
        return Some(Owner::Ended);
    }
    let ours = t
        .get("labels")
        .and_then(|l| l.get(names::label("job")))
        .and_then(|r| r.as_str())
        .is_some_and(|r| r == s.job);
    Some(if ours { Owner::Ours } else { Owner::Other })
}

/// The candidates that hc says are live. None when hc does not answer (ls fails, get hangs, cannot be read), to avoid
/// false alarms. It takes the live names in one `hc ls --json` and checks only the overlapping ones with `hc get`; one
/// whose banto.job label from get is another job, or missing, is left out.
pub fn live_strays(hc_path: &Path, cands: Vec<Stray>) -> Option<Vec<Stray>> {
    if cands.is_empty() {
        return Some(cands);
    }
    let ls = hc::ls_json(hc_path).ok()?;
    if ls.code != Some(0) {
        return None;
    }
    let v = ls.json()?;
    let live: Vec<String> = v
        .get("terminals")?
        .as_array()?
        .iter()
        .filter(|t| {
            !t.get("state")
                .and_then(|s| s.as_str())
                .is_some_and(hc::is_finished_state)
        })
        .filter_map(|t| t.get("name").and_then(|n| n.as_str()).map(str::to_string))
        .collect();
    let mut out = Vec::new();
    for s in cands {
        if !live.contains(&s.term) {
            continue;
        }
        if term_owner(hc_path, &s)? == Owner::Ours {
            out.push(s);
        }
    }
    Some(out)
}

/// For the warning of status (None when hc cannot be used or does not answer; it does not write the ledger).
pub fn find_strays(l: &mut Ledger, env: &Env) -> Option<Vec<Stray>> {
    let cands = l.read(|tx| stray_candidates(tx)).ok()?;
    if cands.is_empty() {
        return Some(cands);
    }
    let p = hc::hc_path(env).ok()?;
    live_strays(&p, cands)
}

/// hc kill → rm of one terminal, terms.status set to gone and one line in events (shared by cleanup --stray, finish and
/// cleanup).
fn stop_term(
    l: &mut Ledger,
    hc_path: &Path,
    s: &Stray,
    actor: &str,
    ev: &str,
    data: &serde_json::Value,
) -> Res<()> {
    hc::kill_and_rm(hc_path, &s.term)?;
    l.write(|tx| {
        let wrote = crate::context::set_status(
            tx,
            &s.term,
            crate::context::TermStatus::Gone,
            crate::context::StatusWrite::OfJob(&s.job, timefmt::now_ms()),
        )?;
        // The terminal is gone: its per-terminal meta is not read again (only when the row is still this job's)
        if wrote {
            crate::context::forget_term_meta(tx, &s.term)?;
        }
        message::event(tx, Some(&s.job), actor, ev, data)?;
        Ok(())
    })
}

/// `bnt cleanup --stray` (banto). Runs hc kill → rm on the left-behind terminals, sets terms.status to gone and writes
/// events. Worktrees and branches are not removed. exit 13 when hc does not answer (nothing removed).
pub fn cleanup_stray(l: &mut Ledger, env: &Env, ctx: &Ctx) -> Res<Vec<Stray>> {
    ctx.require_role(
        &[crate::context::RoleKind::Banto],
        &format!("{BIN} cleanup --stray"),
    )?;
    let cands = l.read(|tx| stray_candidates(tx))?;
    if cands.is_empty() {
        return Ok(cands);
    }
    let p = hc::check(l, env)?.path;
    let strays = live_strays(&p, cands).ok_or_else(|| {
        Fail::new(
            Code::External,
            "hc does not answer about terminal states (cannot check stray terminals)",
            format!(
                "{}, then run {BIN} cleanup --stray again",
                crate::hc::FIX_RUNNING
            ),
        )
    })?;
    for s in &strays {
        let data = json!({"term": s.term, "task": s.task, "role": s.role, "state": s.state});
        stop_term(l, &p, s, "banto", EV_STRAY_CLEANUP, &data)?;
    }
    Ok(strays)
}

/// finish and cleanup (lead) stop and remove the worker and reviewer terminals in the range ([`Scope::Job`],
/// [`Scope::Tasks`]). The candidates are picked as for cleanup --stray ([`stray_candidates_in`]). Live terminals whose
/// label from hc get is another job, or missing, are left out; live ones and ended or missing ones (finished terminals are removed from
/// hc) get hc kill → rm, terms.status gone and an events note (op [`names::OP_WORKER_STOP`], `by`). Everything is
/// checked first; when hc cannot be used or does not answer, nothing is stopped and the exit is 13. Returns what was
/// stopped (ledger-only candidates too).
pub fn stop_workers(l: &mut Ledger, env: &Env, scope: Scope, by: &str) -> Res<Vec<Stray>> {
    let cands = l.read(|tx| stray_candidates_in(tx, scope))?;
    if cands.is_empty() {
        return Ok(cands);
    }
    let p = hc::check(l, env)?.path;
    let mut picked = Vec::new();
    for s in cands {
        match term_owner(&p, &s) {
            Some(Owner::Other) => continue,
            Some(_) => picked.push(s),
            None => {
                return Err(Fail::new(
                    Code::External,
                    format!(
                        "hc does not answer about the state of terminal {} (cannot check whether it may be stopped)",
                        s.term
                    ),
                    format!(
                        "{}, then run the same command again (the banto picks up leftover terminals with {BIN} cleanup --stray)",
                        crate::hc::FIX_RUNNING
                    ),
                ));
            }
        }
    }
    for s in &picked {
        let data = json!({"op": names::OP_WORKER_STOP, "term": s.term, "task": s.task, "role": s.role, "by": by});
        stop_term(l, &p, s, "lead", "note", &data)?;
    }
    Ok(picked)
}

/// The cleanup of a closed job (finish, done or held) after its workers and reviewers were stopped: deletes the
/// per-terminal meta of every terminal whose ledger row is this job's ([`crate::context::forget_term_meta`]) and
/// the lock files under `locks/` tied to the job, its tasks and its terminals (`verify-<job>--<task>` for each
/// task and the integration, `deliver-<term>`, `wait-<job>-<addr>` and its `.mark`). A lock file is removed only when nobody holds
/// its flock ([`crate::sys::remove_lock_if_free`]); a held one (a verify child or a delivery still running) stays.
/// Re-taking a lock after the removal just creates the file again (all takers open with create), and nothing takes
/// these locks while the job stays closed. Returns the lock files kept because someone held them
pub fn forget_job(l: &mut Ledger, job: &str) -> Res<Vec<PathBuf>> {
    let (terms, tasks) = l.write(|tx| {
        let terms: Vec<(String, String)> = tx
            .prepare("SELECT name, role FROM terms WHERE job=?1")?
            .query_map(params![job], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (name, _) in &terms {
            crate::context::forget_term_meta(tx, name)?;
        }
        let tasks: Vec<String> = records::list_tasks(tx, job)?
            .into_iter()
            .map(|t| t.task)
            .collect();
        Ok((terms, tasks))
    })?;
    let root = l.root.clone();
    let mut paths = vec![
        crate::verify::lock_path(&root, job, INTEGRATION),
        crate::wait::wait_lock_path(&root, job, &Role::Lead.addr()),
        crate::wait::wait_mark_path(&root, job, &Role::Lead.addr()),
    ];
    paths.extend(
        tasks
            .iter()
            .map(|t| crate::verify::lock_path(&root, job, t)),
    );
    for (name, role) in &terms {
        paths.push(crate::deliver::deliver_lock_path(&root, name));
        paths.push(crate::wait::wait_lock_path(&root, job, role));
        paths.push(crate::wait::wait_mark_path(&root, job, role));
    }
    paths.sort();
    paths.dedup();
    let mut kept = Vec::new();
    for p in paths {
        if !crate::sys::remove_lock_if_free(&p)? {
            kept.push(p);
        }
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = "trust this folder";

    #[test]
    fn add_dir_path_reads_line_after_mark() {
        let scr = " Adding a new directory:\n /a/b c\n\n ❯ No, exit\n   Yes, add it\n";
        match dialog_of(scr, false, T) {
            Some(Dialog::AddDir(Some(p))) => assert_eq!(p, PathBuf::from("/a/b c")),
            _ => panic!("not read as the added-folder prompt"),
        }
        assert!(matches!(
            dialog_of(" Adding a new directory:\n なにか\n", false, T),
            Some(Dialog::AddDir(None))
        ));
        assert!(matches!(
            dialog_of("Yes, I trust this folder\n", false, T),
            Some(Dialog::Trust)
        ));
        assert!(dialog_of("❯ \n", false, T).is_none());
    }

    #[test]
    fn add_dir_matches_through_symlink_both_ways() {
        let base = crate::testdir::TestDir::new("adddir");
        let real = base.join("real");
        let link = base.join("link");
        std::fs::create_dir_all(&real).unwrap();
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let real_c = std::fs::canonicalize(&real).unwrap();
        // bnt passes the link and the screen shows the real path (as the agent normalized it)
        assert!(add_dir_matches(&real_c, std::slice::from_ref(&link)));
        // bnt passes the real path and the screen shows the link
        assert!(add_dir_matches(&link, std::slice::from_ref(&real_c)));
        assert!(!add_dir_matches(&base, std::slice::from_ref(&link)));
        assert!(!add_dir_matches(
            &base.join("real/../other"),
            std::slice::from_ref(&real)
        ));
    }

    /// An answered screen that stays is answered again, but not on the reread right after the answer (a slow redraw must
    /// not send twice).
    #[test]
    fn should_answer_skips_the_first_reread_after_answering() {
        let mut last = None;
        // a screen seen first is answered; the reread right after does not send; when it is still there after that, it sends
        // again
        let down = || Answer::Trust(&["down"]);
        assert!(should_answer(&mut last, down()));
        for _ in 0..3 {
            assert!(!should_answer(&mut last, down()));
            assert!(should_answer(&mut last, down()));
        }
        // the selection moved (other keys): a new screen, answered at once
        assert!(should_answer(&mut last, Answer::Trust(&["enter"])));
        // another screen (the added-folder prompt) is seen for the first time, so it is answered; counted the same way
        let d = || Answer::AddDir(PathBuf::from("/r/x"));
        assert!(should_answer(&mut last, d()));
        assert!(!should_answer(&mut last, d()));
        assert!(should_answer(&mut last, d()));
    }
}
