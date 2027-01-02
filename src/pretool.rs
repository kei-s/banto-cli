//! The body of `bnt hook pre-tool` (PreToolUse): denies the forbidden operations that the agent of a worker or reviewer
//! runs. For a lead's agent it denies `bnt wait … &` (detached with a background `&`) and merges into main and
//! publishing that do not go through bnt; for the banto's agent the latter become ask (the user's permission button).
//!
//! - Telling the role: whether `CLAUDE_PID` in the hook's environment is the agent pid of a worker or reviewer in the
//!   ledger (remembered by session-start). If not, it walks up to [`ANCESTOR_MAX`] ancestors of the hook looking for a
//!   pid in the ledger (in the hook of a child agent, `CLAUDE_PID` is the child's own pid). `BANTO_ROLE` and other env
//!   values do not decide it (a child can drop env)
//! - When nothing is found or it cannot decide (no ledger, it cannot be opened, ps failed), it lets it through
//! - Matching words is a guard against slips. It only looks at the first word and the arguments of each command
//!   separated by `;`, `&&`, `|` or a newline; the inside of script files and strings built with `$(…)` are not seen. A cd
//!   inside `( … )` does not leak out of the parentheses (the `)` of a `case … esac` pattern is not read as a closing
//!   parenthesis). The range of `$(…)` and `<(…)` is found by reading the inside with the same rules (the `)` of a case
//!   pattern inside, or a parenthesis inside quotes, does not close it)
//! - The command behind a wrapper is read like one written directly, by every check that looks inside `bash -c`: the script
//!   of a shell, `eval` and `bnt slot --`, and what `mise exec`, `op run`, `uv run`, `npx`, `find -exec` and the like run
//!   ([`inner_cmds`]). Only the heavy check stays out of `bnt slot --`
//! - A worker, even inside its own worktree, is stopped from git that writes by name any refs other than its own task's
//!   branch (base, the integration branch, other tasks' branches, tags, remotes, notes, …) ([`shared_ref`],
//!   [`fetch_refspec`])
//! - pkill, killall and yes are stopped only in command position (inside `$(…)`, parentheses and `bash -c` too)
//!   ([`check_procs`])
//! - `mcp__*` is stopped, unless the job may use MCP (`start --mcp`, the events mark). The same for leads; in addition
//!   the lead of a `start --artifact` job may use only the Claude Docs and Artifact MCP tools ([`lead_mcp`])
//! - A `git checkout` that writes files back (`-- <path>`, `--theirs`, `--ours`, a positional argument that is an
//!   existing file) is stopped for workers and reviewers with the fix (`git show <rev>:<path> > <path>`)
//!   ([`Checker::checkout_files`])
//! - A lead's (the lead's agent pid in the ledger, matched the same way as workers and reviewers) `bnt wait … &` or
//!   `bnt land … &` is stopped with run_in_background as the fix ([`lead_bg_wait`])
//! - A lead's Bash that writes a file with an output redirection (`>`, `>>`, `&>`, `>|`; `cat > f <<'EOF'` included; not
//!   `/dev/…` nor `2>&1`) is stopped with the Write tool as the fix, so the lead does not stop on a permission prompt
//!   ([`lead_file_write`])
//! - For a lead and the banto (the banto's agent pid in the ledger, matched the same way; the nearer role wins), merges
//!   into main and publishing that do not go through bnt (`gh pr merge`, a push to main or the base, a `gh api` write of
//!   a file to them, a force push, `gh repo edit`) are denied with the fix for the lead and are ask for the banto
//!   ([`check_publish`], [`find_leader`]).
//!   While auto-merge of the lead's job may be on ([`crate::ground::may_be_on`]), its plain `git push` that may send the integration branch
//!   is denied too ([`check_auto_merge_push`]). Other commands of the lead and the banto pass
//! - An operation of the built-in table ([`crate::optable`]: deleting, publishing, costs, secrets and permissions) needs the
//!   approval of its category, and the banto is asked ([`op_gate`])
//! - A child agent (`claude`, `codex` and their npm packages, [`crate::agent::child_agent`]) started from the Bash of a
//!   lead or the banto is denied, as for workers and reviewers, with starting the work through bnt as the fix
//!   ([`leader_child_agent`]). An agent not in the ledger still passes, and a child started from a script file is not
//!   seen
//! - The banto's tools are an allowlist ([`crate::agent::banto_may_use`]). Tools not in it (Artifact, Skill, Workflow,
//!   Claude Docs writes, run_script of AWS MCP, unknown MCP, …) and Edit or Write outside the roots it may write
//!   ([`banto_may_write`]) are denied
//! - Edit and Write of the workers and reviewers of a kind scratch job are denied outside the roots they may write
//!   ([`worker_may_write`]: the job's reports/, their own workspace tasks.wt, the scratchpad). `[[guard]]` also works on
//!   WebFetch, Edit and Write
//! - The Bash of the workers and reviewers of a kind scratch job is a read-only allowlist ([`crate::roallow::check`];
//!   words read with [`split_strict`]). It is checked after `guard_gate` and before the other checks, and what passes it
//!   still goes through the other checks
//! - An assignment of `BANTO_ROLE=` (`env BANTO_ROLE=…` and `export BANTO_ROLE=…` included) in the Bash of the banto and
//!   of the roles bnt starts (agents bound to terminals in the ledger) is denied ([`check_role_assign`]; nobody makes
//!   ui's answers themselves)
//! - `hc keys` and `hc send` of a lead or the banto can press Yes on a permission prompt: deny for the lead, ask for the
//!   banto ([`check_hc_press`]). For workers and reviewers they are among the hc writes ([`hc`])

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::context::{self, Role};
use crate::env::Env;
use crate::error::Res;
use crate::ledger::Ledger;
use crate::names;

/// The most ancestors to walk (measured: the parent agent is 6 levels up from the hook of a child agent).
pub const ANCESTOR_MAX: usize = 10;
/// How long to wait for the ledger lock (it runs on every Bash, so short).
const BUSY_MS: u64 = 200;

/// The kind of the stopped operation (for the reason text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Worker,
    Reviewer,
}

/// The role name in the deny text (`The worker cannot run …`).
fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Worker => "worker",
        Kind::Reviewer => "reviewer",
    }
}

/// A worker or reviewer found in the ledger.
#[derive(Debug, Clone)]
pub struct Worker {
    pub role: Role,
    /// its own worktree (for a reviewer, the worktree of its task)
    pub wt: Option<PathBuf>,
    /// its own task's branch (tasks.branch; None before `bnt worker` wrote it, and for a job without git)
    pub branch: Option<String>,
    /// the job may use MCP (`start --mcp`); then mcp__* passes
    pub mcp: bool,
    /// its own task's VERIFY (tasks.verify of the ledger; empty when none)
    pub verify: String,
    /// the job's workspace (`<state root>/jobs/<job>`)
    pub job_dir: PathBuf,
    /// the job's kind (None when the job is not in the ledger)
    pub job_kind: Option<crate::records::JobKind>,
}

impl Worker {
    fn kind(&self) -> Kind {
        match self.role {
            Role::Reviewer(_) => Kind::Reviewer,
            _ => Kind::Worker,
        }
    }
}

/// What the pre-tool hook answers when it does not leave the tool to the agent's own permission flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// the tool runs without the agent asking anyone (an approved guard hit that every other check passed)
    Allow,
    /// the tool does not run; the reason goes back to the agent
    Deny,
    /// the agent asks the person at the screen (the banto's merges, publishing and always-ask actions)
    Ask,
}

/// The PreToolUse answer: every answer of the hook is built here.
fn gate_json(decision: Decision, reason: impl Into<String>) -> Value {
    let decision = match decision {
        Decision::Allow => "allow",
        Decision::Deny => "deny",
        Decision::Ask => "ask",
    };
    json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": decision,
            "permissionDecisionReason": reason.into(),
        }
    })
}

/// The deny for every tool of a role on an agent that runs only the hooks the user trusted
/// ([`crate::agent::HookTrust::Reviewed`]) when its terminal has no SessionStart mark (no agent pid in the ledger). The
/// role is told from that pid, so without it every check below would let the tool through. Only `BANTO_ROLE` and
/// `BANTO_BIND`, which bnt sets at launch, with a bind the ledger has; anything else passes on to the checks.
fn unmarked_role(env: &Env) -> Res<Option<Value>> {
    if crate::agent::caps(crate::agent::running(env)).trust != crate::agent::HookTrust::Reviewed {
        return Ok(None);
    }
    let (Some(role), Some(bind)) = (env.banto("ROLE"), env.banto("BIND")) else {
        return Ok(None);
    };
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(None);
    };
    l.conn.busy_timeout(Duration::from_millis(BUSY_MS))?;
    if !l.read(|tx| context::lacks_start_mark(tx, bind))? {
        return Ok(None);
    }
    Ok(Some(gate_json(
        Decision::Deny,
        format!(
            "The {role} has no SessionStart mark of {bin} (the SessionStart hook did not run, so the agent pid is not in the ledger), \
             and the gate cannot tell this session's role: every tool is denied. \
             Fix: stop here; the user trusts the {bin} hooks in /hooks of codex ({bin} doctor shows what is missing) and the role is started again",
            bin = names::BIN
        ),
    )))
}

/// The answer that asks the person at the screen. An agent that does not support ask lets the tool through on it
/// ([`crate::agent::AskAnswer::DenyInstead`]), so it gets deny, with the way to ask first.
fn ask_json(env: &Env, reason: String) -> Value {
    match crate::agent::caps(crate::agent::running(env)).ask {
        crate::agent::AskAnswer::Ask => gate_json(Decision::Ask, reason),
        crate::agent::AskAnswer::DenyInstead => gate_json(
            Decision::Deny,
            format!(
                "{reason}. This agent cannot ask for permission here, so it is denied. \
                 Fix: ask the user with {bin} ask first; after the answer, the user runs it",
                bin = names::BIN
            ),
        ),
    }
}

/// Builds the hook's answer from the hook input (None leaves the tool to the agent's own permission flow).
pub fn decide(env: &Env, input: &Value) -> Res<Option<Value>> {
    let Some(tool) = input.get("tool_name").and_then(Value::as_str) else {
        return Ok(None);
    };
    // a role on an agent that skips untrusted hooks, whose SessionStart did not run: the role cannot be told from the
    // ledger, so nothing passes
    if let Some(v) = unmarked_role(env)? {
        return Ok(Some(v));
    }
    let cfg = crate::config::Config::load(env);
    // the approval gate ([[guard]]): checked before mcp__ passes through and before the early return for Bash. An
    // approved hit is allowed only where every check below lets the tool through (their deny wins)
    let allow = match guard_gate(env, &cfg, tool, input)? {
        Gate::Stop(v) => return Ok(Some(v)),
        Gate::Approved(v) => Some(v),
        Gate::Pass => None,
    };
    if let Some(v) = decide_checks(env, &cfg, tool, input)? {
        return Ok(Some(v));
    }
    // the built-in table of operations, after the checks: what a role may never run is refused with their fix, not with
    // the fix to ask for an approval that would not help
    Ok(match op_gate(env, &cfg, tool, input)? {
        Gate::Stop(v) | Gate::Approved(v) => Some(v),
        Gate::Pass => allow,
    })
}

/// Why [`decide`] denies the call (None when it does not: an ask or an allow is no deny).
pub fn deny_reason(env: &Env, input: &Value) -> Res<Option<String>> {
    Ok(decide(env, input)?.and_then(|v| {
        let out = &v["hookSpecificOutput"];
        let reason = out["permissionDecisionReason"].as_str().unwrap_or_default();
        (out["permissionDecision"] == "deny").then(|| reason.to_string())
    }))
}

/// The checks of [`decide`] after the approval gate (None lets the tool through).
fn decide_checks(
    env: &Env,
    cfg: &crate::config::Config,
    tool: &str,
    input: &Value,
) -> Res<Option<Value>> {
    // a CLI standing in for an MCP server that does not work ([[mcp_fallback]]): it only leaves a mark and never stops; on a
    // failure the tool still passes
    if tool == "Bash" {
        let _ = mcp_cli_mark(env, cfg, input);
    }
    // the banto's tools are an allowlist. A listed tool whose target is not checked goes on without opening the ledger
    if !(crate::agent::profile(crate::agent::BANTO)
        .banto_tools
        .contains(&tool)
        && !crate::agent::profile(crate::agent::BANTO)
            .banto_write_tools
            .contains(&tool))
        && matches!(find_leader(env)?, Some(Leader::Banto(_)))
        && let Some(reason) = banto_refuse(env, tool, input)
    {
        return Ok(Some(gate_json(Decision::Deny, reason)));
    }
    if tool.starts_with("mcp__") {
        let Some(w) = find_worker(env)? else {
            return lead_mcp(env, tool);
        };
        // a job that may use MCP (start --mcp) passes. Operations that write outward are raised to the lead by the guides
        if w.mcp {
            return Ok(None);
        }
        return Ok(Some(deny_json(
            w.kind(),
            &Hit {
                what: format!("the MCP tool ({tool})"),
                why: "publishing or sending outside is not a worker's or reviewer's job".into(),
                fix: None,
            },
        )));
    }
    // the file writes (Edit and Write, apply_patch) of the workers and reviewers of a scratch job only inside the roots
    // they may write. An agent not in the ledger and other kinds pass
    if let Some(paths) = crate::agent::write_targets(tool, input) {
        return Ok(find_worker(env)?.and_then(|w| worker_refuse_write(&w, &paths, input)));
    }
    if tool != "Bash" {
        return Ok(None);
    }
    let Some(cmd) = input
        .get("tool_input")
        .and_then(|t| t.get("command"))
        .and_then(Value::as_str)
    else {
        return Ok(None);
    };
    let cwd = input
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(Path::new);
    // the workers and reviewers of a scratch job get the read-only allowlist; what passes still goes through the checks
    // below
    if let Some(v) = scratch_allowlist(env, cfg, cmd, cwd)? {
        return Ok(Some(v));
    }
    // an assignment of `BANTO_ROLE=` by the banto or a role bnt starts (nobody makes ui's answers themselves)
    if let Some(var) = check_role_assign(cmd)
        && is_banto_agent(env)?
    {
        return Ok(Some(deny_role_assign_json(&var)));
    }
    // a lead's `bnt wait … &` or `bnt land … &` (the shell returns exit 0 at once with no output)
    if let Some(w) = lead_bg_wait(cmd)
        && is_lead(env)?
    {
        return Ok(Some(deny_bg_wait_json(&w)));
    }
    // a lead's file write by a shell redirection (Claude Code asks permission for it and the lead stops)
    if let Some(target) = lead_file_write(cmd)
        && is_lead(env)?
    {
        return Ok(Some(deny_file_write_json(&target)));
    }
    // a child agent (another claude) started by a lead or the banto: it would run outside the job and its approvals
    if let Some(h) = leader_child_agent(cmd)
        && let Some(leader) = find_leader(env)?
    {
        return Ok(Some(deny_child_agent_json(&leader, &h)));
    }
    // keys and text sent to a terminal by a lead or the banto (deny for the lead, ask for the banto)
    if let Some(h) = check_hc_press(cmd)
        && let Some(leader) = find_leader(env)?
    {
        return Ok(Some(leader_json(env, &leader, &h)));
    }
    // merges into main and publishing by a lead or the banto that do not go through bnt (deny for the lead, ask for the
    // banto)
    if may_publish(cmd)
        && let Some(leader) = find_leader(env)?
    {
        let mut guarded: Vec<String> = MAIN_BRANCHES.iter().map(|s| (*s).to_string()).collect();
        match &leader {
            Leader::Lead(job) => guarded.extend(job.base.clone()),
            Leader::Banto(bases) => guarded.extend(bases.iter().cloned()),
        }
        if let Some(h) = check_publish(cmd, &guarded) {
            return Ok(Some(leader_json(env, &leader, &h)));
        }
        // while auto-merge is on, a plain push of the integration branch would change the head GitHub merges
        if let Leader::Lead(LeadJob {
            auto_merge_branch: Some(int),
            ..
        }) = &leader
            && let Some(h) = check_auto_merge_push(cmd, int)
        {
            return Ok(Some(leader_json(env, &leader, &h)));
        }
    }
    let home = env.home().ok();
    let home = home.as_deref();
    let heavy_cmds = cfg.heavy_cmds(env);
    // what passes the reviewer's check (the strictest) and matches no heavy check (heavy_cmds and the VERIFY of tasks that
    // have not ended) passes for everyone; ps is not looked at
    if check_bash(cmd, cwd, home, Kind::Reviewer, None, None).is_none()
        && check_identity(cmd).is_none()
        && check_heavy(cmd, &heavy_patterns(&heavy_cmds, &[])).is_none()
        && check_heavy(cmd, &heavy_patterns(&[], &live_verifies(env)?)).is_none()
        && check_procs(cmd).is_none()
    {
        return Ok(None);
    }
    let Some(w) = find_worker(env)? else {
        return Ok(None);
    };
    if let Some(h) = check_bash(
        cmd,
        cwd,
        home,
        w.kind(),
        w.wt.as_deref(),
        w.branch.as_deref(),
    ) {
        return Ok(Some(deny_json(w.kind(), &h)));
    }
    if let Some(h) = check_identity(cmd) {
        return Ok(Some(deny_json(w.kind(), &h)));
    }
    if let Some(h) = check_procs(cmd) {
        return Ok(Some(deny_procs_json(w.kind(), &h)));
    }
    let own = heavy_patterns(&heavy_cmds, std::slice::from_ref(&w.verify));
    Ok(check_heavy(cmd, &own).map(|h| deny_heavy_json(w.kind(), &h)))
}

/// The deny JSON when the Bash of a worker or reviewer of a scratch job does not pass the allowlist
/// ([`crate::roallow::check`]). The fast path: when `BANTO_ROLE` in the hook's env (launch puts it in the agent's env) is
/// neither worker nor reviewer, it is not checked. What passes with only the scratchpad as a root and an empty VERIFY
/// does not open the ledger (more roots and a VERIFY never add refusals). Only what does not pass gets the role and kind
/// from [`find_worker`] and is matched again with its own roots and VERIFY.
fn scratch_allowlist(
    env: &Env,
    cfg: &crate::config::Config,
    cmd: &str,
    cwd: Option<&Path>,
) -> Res<Option<Value>> {
    let role = env.banto("ROLE").unwrap_or_default();
    if !matches!(role, "worker" | "reviewer") || !cfg.scratch_allowlist(env) {
        return Ok(None);
    }
    let home = env.home().ok();
    let scratch = scratch_roots();
    let ctx = |roots: &[PathBuf], verify: &str| -> Option<crate::roallow::Refusal> {
        crate::roallow::check(
            cmd,
            &crate::roallow::Ctx {
                cwd,
                home: home.as_deref(),
                roots,
                verify,
            },
        )
    };
    if ctx(&scratch, "").is_none() {
        return Ok(None);
    }
    let Some(w) = find_worker(env)? else {
        return Ok(None);
    };
    if w.job_kind != Some(crate::records::JobKind::Scratch) {
        return Ok(None);
    }
    let mut roots = vec![w.job_dir.join(names::REPORTS_DIR)];
    roots.extend(scratch_roots());
    roots.extend(w.wt.clone());
    let Some(r) = ctx(&roots, &w.verify) else {
        return Ok(None);
    };
    let who = match w.kind() {
        Kind::Worker => "worker",
        Kind::Reviewer => "reviewer",
    };
    Ok(Some(gate_json(Decision::Deny, r.reason(who))))
}

/// Why the banto is stopped (None to let it through): a tool not in the list, and Edit or Write outside the roots it may
/// write.
fn banto_refuse(env: &Env, tool: &str, input: &Value) -> Option<String> {
    if !crate::agent::banto_may_use(crate::agent::BANTO, tool) {
        return Some(format!(
            "not one of the banto's tools ({tool}). Work that builds, implements or sends outside goes to a lead as a job ({} start)",
            names::BIN
        ));
    }
    if !crate::agent::profile(crate::agent::BANTO)
        .banto_write_tools
        .contains(&tool)
    {
        return None;
    }
    let path = input
        .get("tool_input")
        .and_then(|t| t.get("file_path"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let cwd = input.get("cwd").and_then(Value::as_str).map(Path::new);
    (!banto_may_write(env, path, cwd))
        .then(|| {
            format!(
                "the banto may write only briefs, memos and the handoff ({path}). Fix: make it a job ({} start)",
                names::BIN
            )
        })
}

/// The deny JSON when a file write of a worker or reviewer of a scratch job has a path outside the roots it may write
/// (`paths`: every path the call writes, [`crate::agent::write_targets`]; None for other kinds and when all are inside
/// the roots).
fn worker_refuse_write(w: &Worker, paths: &[String], input: &Value) -> Option<Value> {
    if w.job_kind != Some(crate::records::JobKind::Scratch) {
        return None;
    }
    let cwd = input.get("cwd").and_then(Value::as_str).map(Path::new);
    let path = paths.iter().find(|p| !worker_may_write(w, p, cwd))?;
    let who = match w.kind() {
        Kind::Worker => "worker",
        Kind::Reviewer => "reviewer",
    };
    Some(gate_json(
        Decision::Deny,
        format!(
            "In a scratch job the {who} may write only under the job's {rep}/, its own work folder or the scratchpad ({path}); \
                 fix: write the result to {rep}/ or the scratchpad instead.",
            rep = names::REPORTS_DIR,
        ),
    ))
}

/// The target (`file_path`) made absolute with cwd and resolved to its real path with `..` and symlinks resolved (None
/// when empty or relative without cwd).
fn write_target(path: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    if path.is_empty() {
        return None;
    }
    let p = Path::new(path);
    let p = match cwd {
        Some(c) if p.is_relative() => c.join(p),
        _ if p.is_relative() => return None,
        _ => p.to_path_buf(),
    };
    Some(real_path(&p))
}

/// Whether `p` (a real path) is under the root and the names at a fixed depth match (`*` is any one).
pub(crate) fn under_root(p: &Path, root: &Path, pat: &[&str]) -> bool {
    let Ok(rest) = p.strip_prefix(real_path(root)) else {
        return false;
    };
    let cs: Vec<_> = rest.components().map(|c| c.as_os_str()).collect();
    cs.len() > pat.len()
        && pat
            .iter()
            .zip(&cs)
            .all(|(want, got)| *want == "*" || std::ffi::OsStr::new(want) == *got)
}

/// The scratchpad roots of every agent kind ([`crate::agent::scratch_roots`]).
pub(crate) fn scratch_roots() -> Vec<PathBuf> {
    crate::agent::scratch_roots()
}

/// Whether a worker or reviewer of a scratch job may write the path with Edit or Write. The roots it may write: under the
/// job's reports/, its own workspace (tasks.wt) and the scratchpad. `..` and symlinks are resolved the same way as
/// [`banto_may_write`].
fn worker_may_write(w: &Worker, path: &str, cwd: Option<&Path>) -> bool {
    let Some(p) = write_target(path, cwd) else {
        return false;
    };
    under_root(&p, &w.job_dir.join(names::REPORTS_DIR), &[])
        || w.wt.as_deref().is_some_and(|wt| under_root(&p, wt, &[]))
        || scratch_roots().iter().any(|r| under_root(&p, r, &[]))
}

/// Walks to the real path one part at a time from the start (existing parts get their symlinks resolved, `..` is the
/// parent of that real path, and from the first missing part on it folds the words). A file not yet written does not
/// exist, so canonicalize alone is not enough.
pub(crate) fn real_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => {
                out.push(other.as_os_str());
                if let Ok(real) = std::fs::canonicalize(&out) {
                    out = real;
                }
            }
        }
    }
    out
}

/// Whether the banto may write the path with Edit or Write. The roots it may write: under `<state root>/jobs/*/briefs/`,
/// names under the state root that start with `banto` (banto/, banto-notes/, banto-plan.md), under
/// `~/.claude/projects/*/memory/`, the scratchpad (`/private/tmp/claude-<uid>/`) and under `/tmp/`. `..` and symlinks
/// are resolved before the check.
fn banto_may_write(env: &Env, path: &str, cwd: Option<&Path>) -> bool {
    let Some(p) = write_target(path, cwd) else {
        return false;
    };
    let under = |root: &Path, pat: &[&str]| under_root(&p, root, pat);
    if let Ok(root) = env.state_root() {
        let root = real_path(&root);
        if under(&root, &[names::JOBS_DIR, "*", names::BRIEFS_DIR]) {
            return true;
        }
        if let Ok(rest) = p.strip_prefix(&root)
            && rest.components().next().is_some_and(|c| {
                c.as_os_str()
                    .to_string_lossy()
                    .starts_with(names::BANTO_DIR)
            })
        {
            return true;
        }
    }
    if let Ok(home) = env.home()
        && let (root, pat) = crate::agent::memory_root(crate::agent::BANTO, &home)
        && under(&root, pat)
    {
        return true;
    }
    scratch_roots()
        .into_iter()
        .chain([PathBuf::from(names::TMP_ROOT)])
        .any(|r| under(&r, &[]))
}

/// The deny for a heavy check run without a slot (the fix shows the wrapped form).
fn deny_heavy_json(kind: Kind, h: &Hit) -> Value {
    let who = kind_label(kind);
    let wrapped = format!(
        "~/{}{}",
        names::BIN_LINK_REL,
        &crate::slot::slot_cmd(&h.what)[names::BIN.len()..]
    );
    gate_json(
        Decision::Deny,
        format!(
            "The {who} cannot run a heavy check ({what}) without wrapping it in {bin} slot -- ({why}). \
                 Fix: run it as {wrapped} (a trailing 2>&1 | tail and the like may stay as it is). \
                 If the slot is taken, it waits in the queue for its turn; if the turn does not come, exit 16 (run the same form again to wait from the same place)",
            what = h.what,
            why = h.why,
            bin = names::BIN,
        ),
    )
}

/// The JSON with the reason it stopped (the fix when there is one, else to ask the lead).
fn deny_json(kind: Kind, h: &Hit) -> Value {
    let who = kind_label(kind);
    let (what, why) = (&h.what, &h.why);
    let reason = match &h.fix {
        Some(fix) => format!("The {who} cannot run {what} ({why}). {fix}"),
        None => format!(
            "The {who} cannot run {what} ({why}). If it is needed, ask the lead in the QUESTION of the report"
        ),
    };
    gate_json(Decision::Deny, reason)
}

/// The deny of a lead's `bnt wait … &` (the fix shows the form without & and run_in_background).
fn deny_bg_wait_json(wait: &str) -> Value {
    gate_json(
        Decision::Deny,
        format!(
            "The lead cannot run {bin} wait or {bin} {land} in the background with & (the shell returns exit 0 at once and the result is lost). \
                 Fix: run `{wait}` without & using run_in_background of Bash",
            land = names::LAND_CMD,
            bin = names::BIN,
        ),
    )
}

fn deny_file_write_json(target: &str) -> Value {
    gate_json(
        Decision::Deny,
        format!(
            "The lead cannot write a file with a shell redirection or here document ({target}; it stops on a permission prompt). \
                 Fix: write the file with the Write tool, then run the {bin} command with its path",
            bin = names::BIN,
        ),
    )
}

/// Whether the agent that called the hook is a worker or reviewer in the ledger (matched by `CLAUDE_PID`, then the
/// ancestors).
pub fn find_worker(env: &Env) -> Res<Option<Worker>> {
    let root = env.state_root()?;
    let Some(mut l) = Ledger::open_existing(&root)? else {
        return Ok(None);
    };
    l.conn.busy_timeout(Duration::from_millis(BUSY_MS))?;
    let pids = l.read(|tx| context::worker_pids(tx))?;
    if pids.is_empty() {
        return Ok(None);
    }
    let Some((job, role)) = match_pid(env, &pids) else {
        return Ok(None);
    };
    let task = role.task().unwrap_or_default().to_string();
    type Row = (
        Option<String>,
        Option<String>,
        Option<String>,
        crate::records::JobKind,
    );
    let row: Option<Row> = l.read(|tx| {
        Ok(tx
            .query_row(
                "SELECT t.wt, t.branch, t.verify, r.kind FROM jobs r
                 LEFT JOIN tasks t ON t.job=r.name AND t.task=?2 WHERE r.name=?1",
                params![job, task],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?)
    })?;
    let (wt, branch, verify, job_kind) = match row {
        Some((wt, branch, verify, kind)) => (wt, branch, verify, Some(kind)),
        None => (None, None, None, None),
    };
    let mcp = l.read(|tx| crate::records::allowed(tx, &job, crate::records::JobFlag::Mcp))?;
    let branch = branch.filter(|s: &String| !s.is_empty());
    Ok(Some(Worker {
        role,
        wt: wt.filter(|s| !s.is_empty()).map(PathBuf::from),
        branch,
        mcp,
        verify: verify.unwrap_or_default(),
        job_dir: crate::launch::job_dir(&root, &job),
        job_kind,
    }))
}

/// Looks for an entry of the ledger's pid table by `CLAUDE_PID`, then the ancestors.
fn match_pid<T: Clone>(env: &Env, pids: &HashMap<u32, T>) -> Option<T> {
    let own = crate::agent::env_pid(crate::agent::running(env), env);
    match own.and_then(|p| pids.get(&p)) {
        Some(r) => Some(r.clone()),
        // when the processes cannot be read, nothing is found and the hook lets the command through
        None => crate::sys::ancestors(ANCESTOR_MAX)?
            .procs
            .iter()
            .find_map(|p| pids.get(&p.pid).cloned()),
    }
}

/// Whether the agent that called the hook is a lead in the ledger (matched the same way as [`find_worker`]; false
/// without a ledger).
pub fn is_lead(env: &Env) -> Res<bool> {
    Ok(find_lead(env)?.is_some())
}

/// When the agent that called the hook is a lead in the ledger, that ledger and the job name (matched the same way as
/// [`find_worker`]).
fn find_lead(env: &Env) -> Res<Option<(Ledger, String)>> {
    let root = env.state_root()?;
    let Some(mut l) = Ledger::open_existing(&root)? else {
        return Ok(None);
    };
    l.conn.busy_timeout(Duration::from_millis(BUSY_MS))?;
    let pids = l.read(|tx| context::lead_pids(tx))?;
    if pids.is_empty() {
        return Ok(None);
    }
    Ok(match_pid(env, &pids).map(|job| (l, job)))
}

/// The lead's MCP tools: a `start --mcp` job passes all of them, a `start --artifact` job only the Claude Docs and Artifact
/// MCP tools, and the rest are denied (an `--artifact` lead starts without `mcp__*` removed, so the other tools are
/// stopped here).
/// Anyone but a lead passes.
fn lead_mcp(env: &Env, tool: &str) -> Res<Option<Value>> {
    let Some((mut l, job)) = find_lead(env)? else {
        return Ok(None);
    };
    if l.read(|tx| crate::records::allowed(tx, &job, crate::records::JobFlag::Mcp))? {
        return Ok(None);
    }
    let artifact =
        l.read(|tx| crate::records::allowed(tx, &job, crate::records::JobFlag::Artifact))?;
    if artifact && crate::agent::artifact_mcp_tool(crate::agent::running(env), tool) {
        return Ok(None);
    }
    let reason = if artifact {
        format!(
            "The lead cannot use the MCP tool ({tool}) (an --artifact job may use only the Artifact and Claude Docs tools). If it is needed, ask the banto with a question"
        )
    } else {
        format!(
            "The lead cannot use the MCP tool ({tool}) (the job was not started with {bin} start --mcp or --artifact). If it is needed, ask the banto with a question",
            bin = names::BIN
        )
    };
    Ok(Some(gate_json(Decision::Deny, reason)))
}

/// When there is a `bnt wait …` or `bnt land …` ending with a background `&` (the basename of the first word is bnt and
/// the first positional argument is wait or land), returns that simple command (the words without & and redirections).
/// `&&` does not match.
pub fn lead_bg_wait(cmd: &str) -> Option<String> {
    let items = split_items(cmd);
    items.windows(2).find_map(|w| {
        let (Item::Cmd(words), Item::Bg) = (&w[0], &w[1]) else {
            return None;
        };
        let i = head_index(words)?;
        if basename(&words[i]) != names::BIN {
            return None;
        }
        let sub = words[i + 1..].iter().find(|a| !a.starts_with('-'))?;
        (sub == "wait" || sub == names::LAND_CMD).then(|| words[i..].join(" "))
    })
}

/// When a simple command writes a file with an output redirection (`>`, `>>`, `&>`, `>|`, …), returns the first such
/// destination. Destinations under `/dev/` and duplications such as `2>&1` and `>&2` do not count; a here document alone
/// is input, not a write.
pub fn lead_file_write(cmd: &str) -> Option<String> {
    split_strict(cmd).into_iter().find_map(|i| match i {
        Item::Strict(c) => c
            .redirs
            .into_iter()
            .find(|r| r.writes() && !r.target.text.starts_with("/dev/"))
            .map(|r| r.target.text),
        Item::Cmd(_) | Item::Open | Item::Close | Item::Bg | Item::Unreadable(_) => None,
    })
}

/// The VERIFYs of tasks that have not ended (empty without a ledger), for the fast match before the role is known.
fn live_verifies(env: &Env) -> Res<Vec<String>> {
    let root = env.state_root()?;
    let Some(mut l) = Ledger::open_existing(&root)? else {
        return Ok(Vec::new());
    };
    l.conn.busy_timeout(Duration::from_millis(BUSY_MS))?;
    l.read(|tx| {
        let mut st = tx.prepare(
            "SELECT DISTINCT verify FROM tasks
             WHERE verify != '' AND merged_at IS NULL AND removed_at IS NULL",
        )?;
        let v = st
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    })
}

/// The roles told apart by the approval gate (the nearer role: worker or reviewer > banto > lead; the same order as
/// [`find_leader`]).
#[derive(Debug, Clone)]
enum BillWho {
    Worker(String, Kind),
    Lead(String),
    Banto,
}

/// What the approval gate found.
enum Gate {
    /// the deny or ask JSON: nothing else is checked
    Stop(Value),
    /// the allow JSON of an approved hit, answered only when the other checks let the tool through
    Approved(Value),
    /// no rule matched, or the agent is not in the ledger
    Pass,
}

/// Matches the tool input against the `[[guard]]` rules of the config, then the agent's built-in rules
/// ([`crate::agent::guard_rules`], those of an always-ask category that is asked about, [`crate::askall::Asks`]). On a
/// hit: the banto is asked, a lead or a worker/reviewer whose job has the approval of the rule's category is allowed, and
/// the rest are denied. A built-in hit of the banto passes on (its tools are an allowlist that refuses them). The ledger
/// is opened only on a hit.
fn guard_gate(env: &Env, cfg: &crate::config::Config, tool: &str, input: &Value) -> Res<Gate> {
    let mut builtin = crate::agent::guard_rules(crate::agent::running(env));
    let ti = input.get("tool_input");
    let by_config = crate::guard::first_hit(cfg.guards(), tool, ti);
    if by_config.is_none() && crate::guard::first_hit(&builtin, tool, ti).is_none() {
        return Ok(Gate::Pass);
    }
    let Some(who) = bill_who(env)? else {
        return Ok(Gate::Pass);
    };
    let (hit, src) = match by_config {
        Some(h) => (h, RuleSource::Config),
        None => {
            let job = match &who {
                BillWho::Worker(j, _) | BillWho::Lead(j) => Some(j.as_str()),
                BillWho::Banto => None,
            };
            let asks = crate::askall::Asks::open(env, cfg, job);
            builtin.retain(|r| asks.has(&r.category));
            match crate::guard::first_hit(&builtin, tool, ti) {
                Some(h) => (h, RuleSource::BuiltIn),
                None => return Ok(Gate::Pass),
            }
        }
    };
    let k = hit.rule.category.as_str();
    let why = hit
        .rule
        .why
        .as_deref()
        .map(|w| format!(". {w}"))
        .unwrap_or_default();
    let rule = match src {
        RuleSource::Config => format!(
            "{pat} of config [[{t}]]",
            pat = hit.pat,
            t = names::GUARD_TABLE
        ),
        RuleSource::BuiltIn => format!("the built-in {k} rule {}", hit.rule.tools.join(", ")),
    };
    let what = format!("an always-ask {k} action ({tool} matched {rule}{why})");
    let job = match (&who, src) {
        (BillWho::Banto, RuleSource::Config) => {
            return Ok(Gate::Stop(ask_json(
                env,
                format!("{what}. The permission is for this one time only"),
            )));
        }
        (BillWho::Banto, RuleSource::BuiltIn) => return Ok(Gate::Pass),
        (BillWho::Worker(r, _) | BillWho::Lead(r), _) => r.clone(),
    };
    by_approval(env, &who, &job, k, &what)
}

/// The words that name an operation of the table ([`crate::optable::op`]) in each command of a tool call: a Bash
/// command, and the `cli_command` (a string or a list of them) of the AWS MCP tool that runs a CLI command
/// ([`AWS_CLI_TOOL`]).
fn ops_of(tool: &str, input: &Value) -> Vec<crate::optable::Op> {
    let field = match tool {
        "Bash" => "command",
        t if t.starts_with("mcp__") && t.ends_with(AWS_CLI_TOOL) => "cli_command",
        _ => return Vec::new(),
    };
    let texts = match input.get("tool_input").and_then(|t| t.get(field)) {
        Some(Value::String(s)) => vec![s.as_str()],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let mut ops: Vec<crate::optable::Op> = Vec::new();
    for text in texts {
        walk_heads(text, 0, &mut |words| {
            ops.extend(crate::optable::op(words));
            None
        });
    }
    ops
}

/// The end of the name of the AWS MCP tool that runs a CLI command: `aws___call_aws` of the AWS MCP Server, `call_aws` of
/// the older aws-api-mcp-server. The server's name before it is the user's choice.
const AWS_CLI_TOOL: &str = "call_aws";

/// The gate of the built-in table of operations ([`crate::optable`]), for the categories that are asked about
/// ([`crate::askall::Asks`]): the banto is asked each time, and a lead, worker or reviewer needs the approval of every
/// category in the call. An agent that is not in the ledger passes. The ledger is opened only on a hit.
fn op_gate(env: &Env, cfg: &crate::config::Config, tool: &str, input: &Value) -> Res<Gate> {
    let mut ops = ops_of(tool, input);
    if ops.is_empty() {
        return Ok(Gate::Pass);
    }
    let Some(who) = bill_who(env)? else {
        return Ok(Gate::Pass);
    };
    let job = match &who {
        BillWho::Worker(j, _) | BillWho::Lead(j) => Some(j.as_str()),
        BillWho::Banto => None,
    };
    let asks = crate::askall::Asks::open(env, cfg, job);
    ops.retain(|o| asks.has(o.category));
    let what = |o: &crate::optable::Op| format!("an always-ask {} action ({})", o.category, o.why);
    let Some(job) = job else {
        if ops.is_empty() {
            return Ok(Gate::Pass);
        }
        let all: Vec<String> = ops.iter().map(what).collect();
        return Ok(Gate::Stop(ask_json(
            env,
            format!(
                "{}. The permission is for this one time only",
                all.join(", ")
            ),
        )));
    };
    let mut gate = Gate::Pass;
    for o in &ops {
        gate = by_approval(env, &who, job, o.category, &what(o))?;
        if matches!(gate, Gate::Stop(_)) {
            break;
        }
    }
    Ok(gate)
}

/// What a lead, worker or reviewer (`who`) of `job` gets for `what`, an action of the always-ask category `k`: allowed
/// when the job has the approval of it, else denied with how to ask for it.
fn by_approval(env: &Env, who: &BillWho, job: &str, k: &str, what: &str) -> Res<Gate> {
    if approved(env, job, k)? {
        return Ok(match crate::agent::caps(crate::agent::running(env)).allow {
            crate::agent::AllowAnswer::Allow => Gate::Approved(gate_json(
                Decision::Allow,
                format!("{what}: the job has the approval --approve {k}"),
            )),
            crate::agent::AllowAnswer::NoAnswer => Gate::Pass,
        });
    }
    let reason = match who {
        BillWho::Worker(_, kind) => {
            let me = kind_label(*kind);
            let raise = match kind {
                Kind::Worker => {
                    "set the report to STATUS: BLOCKED and raise it under ## QUESTION".to_string()
                }
                Kind::Reviewer => reviewer_raise(),
            };
            format!(
                "The {me} cannot run {what} (the job has no approval --approve {k}). \
                 Fix: if it is needed, {raise} with what, why and about how many times (for billing, a rough cost) \
                 (the lead asks the banto for --approve {k})",
            )
        }
        _ => format!(
            "The lead cannot run {what} (the job has no approval --approve {k}). \
             Fix: ask the banto with {bin} post question (what, why and about how many times; for billing, a rough cost. \
             Add --why {hand} when {k} is not in the always-ask list. It passes when an answer with --approve {k} on an option comes)",
            hand = crate::message::QuestionWhy::Hand.as_str(),
            bin = names::BIN,
        ),
    };
    Ok(Gate::Stop(gate_json(Decision::Deny, reason)))
}

/// How a reviewer raises something it needs: `bnt report` takes only a report with a VERDICT line, and the lead stops to
/// read it only when that is not OK (after OK, `bnt land` goes on to the merge).
pub(crate) fn reviewer_raise() -> String {
    format!(
        "report `{}` and write it below that line",
        names::VERDICT_NEEDS_FIX_LINE
    )
}

/// Where the rule that matched comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleSource {
    /// the user's `[[guard]]`
    Config,
    /// [`crate::agent::guard_rules`]
    BuiltIn,
}

/// How many characters of the input go into the info.
const MCP_CLI_HEAD_CHARS: usize = 80;

/// When the Bash input matches a `[[mcp_fallback]]` pattern, the agent that called the hook is the lead, a worker or a
/// reviewer of an --mcp job, and the last `bnt mcp check` recorded the server as not working, writes
/// [`names::MCP_CLI_EVENT`] in events. The first mark of the job also posts one info to the banto. Without a pattern match
/// the ledger is not opened (the events of jobs that are not --mcp are not read).
fn mcp_cli_mark(env: &Env, cfg: &crate::config::Config, input: &Value) -> Res<()> {
    let rules = cfg.mcp_fallbacks();
    if rules.is_empty() {
        return Ok(());
    }
    let Some(cmd) = crate::guard::input_text("Bash", input.get("tool_input")) else {
        return Ok(());
    };
    let hits: Vec<(&str, &str)> = rules
        .iter()
        .filter_map(|r| {
            r.matches
                .iter()
                .find(|p| crate::guard::glob(p, &cmd))
                .map(|p| (r.server.as_str(), p.as_str()))
        })
        .collect();
    if hits.is_empty() {
        return Ok(());
    }
    let root = env.state_root()?;
    let Some(mut l) = Ledger::open_existing(&root)? else {
        return Ok(());
    };
    l.conn.busy_timeout(Duration::from_millis(BUSY_MS))?;
    let pids = l.read(|tx| {
        let mut m: HashMap<u32, (String, Role)> = HashMap::new();
        for (p, job) in context::lead_pids(tx)? {
            m.insert(p, (job, Role::Lead));
        }
        m.extend(context::worker_pids(tx)?);
        Ok(m)
    })?;
    if pids.is_empty() {
        return Ok(());
    }
    let Some((job, role)) = match_pid(env, &pids) else {
        return Ok(());
    };
    let who = match &role {
        Role::Lead => "lead",
        Role::Worker(_) => "worker",
        Role::Reviewer(_) => "reviewer",
        _ => return Ok(()),
    };
    if !l.read(|tx| crate::records::allowed(tx, &job, crate::records::JobFlag::Mcp))? {
        return Ok(());
    }
    let head: String = cmd
        .lines()
        .map(str::trim)
        .find(|x| !x.is_empty())
        .unwrap_or_default()
        .chars()
        .take(MCP_CLI_HEAD_CHARS)
        .collect();
    l.write(|tx| {
        let check: Option<String> = tx
            .query_row(
                "SELECT data FROM events WHERE job=?1 AND ev=?2 ORDER BY seq DESC LIMIT 1",
                params![job, names::MCP_CHECK_EVENT],
                |r| r.get(0),
            )
            .optional()?;
        let Some(check) = check else {
            return Ok(());
        };
        let check: Value = serde_json::from_str(&check).unwrap_or(Value::Null);
        // the matched servers that the check recorded as not working
        let Some((server, pat, st)) = hits.iter().find_map(|(sv, p)| {
            let st = check["servers"].get(*sv)?;
            (st["state"].as_str() != Some("ok")).then(|| (*sv, *p, st.clone()))
        }) else {
            return Ok(());
        };
        let first = !crate::events::has(tx, &job, names::MCP_CLI_EVENT)?;
        crate::message::event(
            tx,
            Some(&job),
            &role.addr(),
            names::MCP_CLI_EVENT,
            &json!({"server": server, "role": who, "input": head, "pat": pat}),
        )?;
        if first {
            let body = mcp_cli_info(tx, &job, server, &st, who, &head)?;
            let out = crate::message::post_as_lead(
                tx,
                &job,
                crate::message::MessageKind::Info,
                &body,
                None,
            )?;
            // the decided info's mark goes into events, not the body (the same as `post info --decided`)
            crate::message::put_mark(
                tx,
                &job,
                &role.addr(),
                out.posted.id(),
                crate::message::Mark::Decided { defer: false },
            )?;
        }
        Ok(())
    })
}

/// The body of the info for the first mark (the first line is the title, then the option picked, the reason and how to
/// undo; the decided mark goes into events).
fn mcp_cli_info(
    tx: &rusqlite::Connection,
    job: &str,
    server: &str,
    st: &Value,
    who: &str,
    head: &str,
) -> Res<String> {
    let me = match who {
        "worker" | "reviewer" => who,
        _ => "lead",
    };
    let code = st["errorCode"]
        .as_str()
        .map(str::to_string)
        .or_else(|| (st["state"].as_str() == Some("timeout")).then(|| "timed out".to_string()))
        .unwrap_or_else(|| "no errorCode".into());
    let reason = st["reason"]
        .as_str()
        .map(|r| format!(". MCP log: {r}"))
        .unwrap_or_default();
    let allowed: Option<i64> = tx
        .query_row(
            "SELECT json_extract(data, '$.answer') FROM events WHERE job=?1 AND ev=?2 ORDER BY seq DESC LIMIT 1",
            params![job, names::MCP_FALLBACK_EVENT],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let allowed = allowed
        .map(|a| format!(". The banto allowed the CLI fallback with answer {a}"))
        .unwrap_or_default();
    Ok(format!(
        "go on with a CLI instead of MCP ({server})\n\
         Chosen: use a CLI in Bash instead of the MCP tools (start of the input the {me} ran: `{head}`)\n\
         Why: {BIN} {mcp} {sub} found {server} unavailable ({code}){reason}{allowed}\n\
         Undo: none (only the means of reading and writing differs). The final needs a `{line} …` line\n",
        BIN = names::BIN,
        mcp = names::MCP_CMD,
        sub = names::MCP_CHECK_SUB,
        line = names::MCP_FINAL_LINE,
    ))
}

/// The role of the agent that called the hook (None when not in the ledger).
fn bill_who(env: &Env) -> Res<Option<BillWho>> {
    let root = env.state_root()?;
    let Some(mut l) = Ledger::open_existing(&root)? else {
        return Ok(None);
    };
    l.conn.busy_timeout(Duration::from_millis(BUSY_MS))?;
    let pids = l.read(|tx| {
        let mut m: HashMap<u32, BillWho> = HashMap::new();
        for (p, job) in context::lead_pids(tx)? {
            m.insert(p, BillWho::Lead(job));
        }
        if let Some(p) = context::banto_pid(tx)? {
            m.insert(p, BillWho::Banto);
        }
        for (p, (job, role)) in context::worker_pids(tx)? {
            let kind = match role {
                Role::Reviewer(_) => Kind::Reviewer,
                _ => Kind::Worker,
            };
            m.insert(p, BillWho::Worker(job, kind));
        }
        Ok(m)
    })?;
    if pids.is_empty() {
        return Ok(None);
    }
    Ok(match_pid(env, &pids))
}

/// Whether the job has an answer with `--approve <category>` (superseded ones do not count).
fn approved(env: &Env, job: &str, kind: &str) -> Res<bool> {
    let root = env.state_root()?;
    let Some(mut l) = Ledger::open_existing(&root)? else {
        return Ok(false);
    };
    l.conn.busy_timeout(Duration::from_millis(BUSY_MS))?;
    Ok(l.read(|tx| crate::approval::approval(tx, job, kind))?
        .is_some())
}

/// Why the lead and the banto are stopped (also the text of the banto's ask).
const WHY_LEADER: &str = "a merge into main or a publish that does not go through bnt";

/// The default branches guarded even when the job has no base.
pub const MAIN_BRANCHES: &[&str] = &["main", "master"];

/// A lead or the banto found in the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Leader {
    /// a lead
    Lead(LeadJob),
    /// the banto (the bases of all jobs not closed)
    Banto(Vec<String>),
}

/// What the pre-tool hook reads of a lead's own job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeadJob {
    /// the base of the job
    pub base: Option<String>,
    /// the integration branch while auto-merge may be on ([`crate::ground::may_be_on`]): a plain push of it is stopped
    pub auto_merge_branch: Option<String>,
}

/// A row of the pid table (workers and reviewers are left to [`find_worker`]).
#[derive(Debug, Clone)]
enum Who {
    Worker,
    Lead(String),
    Banto,
}

/// Whether `gh` is in command position, or a `git` with push among its arguments (the fast match before the role is
/// known).
fn may_publish(cmd: &str) -> bool {
    walk_heads(cmd, 0, &mut |words| {
        let head = basename(&words[0]);
        (head == "gh" || (head == "git" && words[1..].iter().any(|a| a == "push")))
            .then(|| hit("", ""))
    })
    .is_some()
}

/// Whether the agent that called the hook is a lead or the banto in the ledger (matched the same way as [`find_worker`],
/// by `CLAUDE_PID`, then the ancestors). None for workers, reviewers and agents not in the ledger.
pub fn find_leader(env: &Env) -> Res<Option<Leader>> {
    let root = env.state_root()?;
    let Some(mut l) = Ledger::open_existing(&root)? else {
        return Ok(None);
    };
    l.conn.busy_timeout(Duration::from_millis(BUSY_MS))?;
    let pids = l.read(|tx| {
        let mut m: HashMap<u32, Who> = HashMap::new();
        for (p, job) in context::lead_pids(tx)? {
            m.insert(p, Who::Lead(job));
        }
        if let Some(p) = context::banto_pid(tx)? {
            m.insert(p, Who::Banto);
        }
        // when the pid of a worker or reviewer is nearer, that wins (the deny stays as it is)
        for p in context::worker_pids(tx)?.into_keys() {
            m.insert(p, Who::Worker);
        }
        Ok(m)
    })?;
    if pids.is_empty() {
        return Ok(None);
    }
    Ok(match match_pid(env, &pids) {
        None | Some(Who::Worker) => None,
        Some(Who::Lead(job)) => {
            let (base, branch) = l
                .read(|tx| {
                    Ok(tx
                        .query_row(
                            "SELECT base, branch FROM jobs WHERE name=?1",
                            params![job],
                            |r| {
                                Ok((
                                    r.get::<_, Option<String>>(0)?,
                                    r.get::<_, Option<String>>(1)?,
                                ))
                            },
                        )
                        .optional()?)
                })?
                .unwrap_or_default();
            let may_merge = l.read(|tx| crate::ground::may_be_on(tx, &job))?.is_some();
            Some(Leader::Lead(LeadJob {
                base: base.filter(|b| !b.is_empty()),
                auto_merge_branch: branch.filter(|b| !b.is_empty() && may_merge),
            }))
        }
        Some(Who::Banto) => {
            let bases = l.read(|tx| {
                let mut st = tx.prepare(
                    "SELECT DISTINCT base FROM jobs WHERE state <> 'done' AND base IS NOT NULL AND base <> ''",
                )?;
                let v = st
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(v)
            })?;
            Some(Leader::Banto(bases))
        }
    })
}

/// A child agent launched by a command of a lead or the banto ([`crate::agent::child_agent`], the same check as
/// [`Checker::simple`]; the commands that check reads otherwise (bnt, git, gh, hc) are skipped). Like every word
/// match, a child started from a script file or a string built at run time is not seen.
fn leader_child_agent(cmd: &str) -> Option<Hit> {
    walk_heads(cmd, 0, &mut |words| {
        let head = basename(&words[0]);
        match head.as_str() {
            h if h == names::BIN => None,
            "git" | "gh" | "hc" => None,
            _ => child_agent_hit(&head, words),
        }
    })
}

/// The hit for a child agent that `words` (from the first word on) launches.
fn child_agent_hit(head: &str, words: &[String]) -> Option<Hit> {
    crate::agent::child_agent(head, words)
        .map(|k| hit(format!("{k} (launching a child {k})"), WHY_AGENT))
}

/// The deny JSON for a child agent of a lead or the banto (deny for both: the child would run outside the job, the
/// ledger and its approvals).
fn deny_child_agent_json(leader: &Leader, h: &Hit) -> Value {
    let (who, fix) = match leader {
        Leader::Lead(_) => (
            "lead",
            format!(
                "hand the work to a worker of your job ({bin} worker)",
                bin = names::BIN
            ),
        ),
        Leader::Banto(_) => (
            "banto",
            format!("start a job for it ({bin} start)", bin = names::BIN),
        ),
    };
    gate_json(
        Decision::Deny,
        format!(
            "The {who} cannot run {what} (an agent started outside {bin} is outside the job and its approvals). Fix: {fix}",
            what = h.what,
            bin = names::BIN,
        ),
    )
}

/// The deny JSON for a lead and the ask JSON for the banto ([`ask_json`]).
fn leader_json(env: &Env, leader: &Leader, h: &Hit) -> Value {
    match leader {
        Leader::Lead(_) => gate_json(
            Decision::Deny,
            format!(
                "The lead cannot run {what} ({why}). {fix}",
                what = h.what,
                why = h.why,
                fix = h.fix.as_deref().unwrap_or_default(),
            ),
        ),
        Leader::Banto(_) => ask_json(env, format!("{why} ({what})", what = h.what, why = h.why)),
    }
}

/// Looks for merges and pushes to main or the base, force pushes, repo edit and the gh api writes that no approval lets
/// through. `guarded` is the guarded branches ([`MAIN_BRANCHES`] and the job's base).
pub fn check_publish(cmd: &str, guarded: &[String]) -> Option<Hit> {
    walk_heads(cmd, 0, &mut |words| {
        let args = &words[1..];
        match basename(&words[0]).as_str() {
            "git" => git_push_publish(args, guarded),
            "gh" => gh_publish(args, guarded),
            _ => None,
        }
    })
}

/// Looks for the hc commands that can answer a permission prompt in another terminal (`hc keys` and `hc send`). Whether
/// the terminal waits for a permission is not looked at: that can change before the key arrives.
fn check_hc_press(cmd: &str) -> Option<Hit> {
    walk_heads(cmd, 0, &mut |words| {
        if basename(&words[0]) != "hc" {
            return None;
        }
        let sub = words[1..].iter().find(|a| !a.starts_with('-'))?;
        matches!(sub.as_str(), "keys" | "send").then(|| Hit {
            what: format!("hc {sub}"),
            why: format!(
                "it can answer a permission prompt, and that answer is the user's; \
                 use {BIN} post for a message to an agent and hc interrupt <terminal> to cancel",
                BIN = names::BIN
            ),
            fix: Some(format!(
                "Fix: if neither is enough, ask the banto with {}",
                crate::message::ask_banto()
            )),
        })
    })
}

fn lead_hit(what: impl Into<String>, fix: String) -> Hit {
    Hit {
        what: what.into(),
        why: WHY_LEADER.into(),
        fix: Some(fix),
    }
}

fn fix_merge() -> String {
    format!(
        "Fix: merge with {BIN} automerge enable after the banto's approval (--approve merge) (auto-merge on the approved head). \
         For a repo without a remote, {BIN} merge --to-base",
        BIN = names::BIN
    )
}

fn fix_push() -> String {
    format!(
        "Fix: {BIN} pr create and {BIN} sync push the integration branch (merging in what it is behind is also {BIN} sync; do not force push)",
        BIN = names::BIN
    )
}

fn fix_contents() -> String {
    format!(
        "Fix: commit the change on the integration branch and go through a PR ({BIN} pr create), or name a branch that is not guarded in a branch field (-f branch=<name>)",
        BIN = names::BIN
    )
}

fn fix_publish() -> String {
    format!(
        "Fix: no {BIN} command does this. If it is needed, ask the banto with {}",
        crate::message::ask_banto(),
        BIN = names::BIN
    )
}

/// Removes `refs/heads/` or `heads/` from a ref name.
fn short_ref(r: &str) -> &str {
    r.strip_prefix("refs/heads/")
        .or_else(|| r.strip_prefix("heads/"))
        .unwrap_or(r)
}

/// The arguments after `push` of `git … push …` (None for another git command).
fn push_args(args: &[String]) -> Option<&[String]> {
    let (sub, rest, _) = git_sub(args)?;
    (sub == "push").then_some(rest)
}

/// The subcommand of `git <args>`, the arguments after it, and the values of its global `-c` and `--config-env`
/// (`key=value`).
fn git_sub(args: &[String]) -> Option<(&str, &[String], Vec<&str>)> {
    let mut configs = Vec::new();
    let mut i = 0;
    while let Some(a) = args.get(i) {
        match a.as_str() {
            "-c" | "--config-env" => {
                configs.extend(args.get(i + 1).map(String::as_str));
                i += 2;
            }
            "-C" | "--namespace" | "--exec-path" | "--super-prefix" | "--git-dir"
            | "--work-tree" => i += 2,
            a if a.starts_with("--config-env=") => {
                configs.push(&a["--config-env=".len()..]);
                i += 1;
            }
            a if a.starts_with('-') => i += 1,
            _ => break,
        }
    }
    let sub = args.get(i)?;
    Some((sub.as_str(), &args[i + 1..], configs))
}

/// The environment variables that set the commit identity.
const IDENTITY_VARS: &[&str] = &[
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
];

/// Whether a git config key sets the commit identity (`user.email`, `author.name`, … in any case).
fn is_identity_key(key: &str) -> bool {
    let Some((section, name)) = key.split_once('.') else {
        return false;
    };
    ["user", "author", "committer"]
        .iter()
        .any(|s| section.eq_ignore_ascii_case(s))
        && ["name", "email"]
            .iter()
            .any(|n| name.eq_ignore_ascii_case(n))
}

/// Whether `git config <rest>` writes an identity key (a value after the key, a writing option or subcommand); reading
/// it (`git config user.email`, `--get`, `get`) is not.
fn config_writes_identity(rest: &[String]) -> bool {
    const VFLAGS: &[&str] = &[
        "-f",
        "--file",
        "--blob",
        "--type",
        "--default",
        "--comment",
        "--value",
    ];
    const READ: &[&str] = &[
        "--get",
        "--get-all",
        "--get-regexp",
        "--get-urlmatch",
        "get",
    ];
    const WRITE: &[&str] = &[
        "--unset",
        "--unset-all",
        "--replace-all",
        "--add",
        "set",
        "unset",
    ];
    let pos = positionals(rest, VFLAGS);
    let Some(k) = pos.iter().position(|w| is_identity_key(w)) else {
        return false;
    };
    let has = |set: &[&str]| rest.iter().any(|a| set.contains(&a.as_str()));
    !has(READ) && (pos.len() > k + 1 || has(WRITE))
}

/// Looks for a command that overrides the commit identity of the worktree's git config: `git -c user.email=…`,
/// `git config user.name …` with a value, `git commit --author …`, and [`IDENTITY_VARS`] set before the first word
/// (`VAR=… git`, `env VAR=… git`) or by `export` and the like (inside `$(…)`, `bash -c` and `eval` too).
fn check_identity(cmd: &str) -> Option<Hit> {
    // the name of an identity variable that `w` (`NAME=value`) sets
    let var = |w: &String| {
        w.split_once('=')
            .map(|(k, _)| k.to_string())
            .filter(|k| IDENTITY_VARS.contains(&k.as_str()))
    };
    walk_cmds(cmd, 0, Slot::Enter, &mut |before, words| {
        if let Some(k) = before.iter().find_map(var) {
            return Some(identity_hit(&k));
        }
        let head = basename(words.first()?);
        if DECLARE_HEADS.contains(&head.as_str()) {
            return words[1..].iter().find_map(var).map(|k| identity_hit(&k));
        }
        if head != "git" {
            return None;
        }
        let (sub, rest, configs) = git_sub(&words[1..])?;
        if let Some(k) = configs
            .iter()
            .map(|kv| kv.split_once('=').map_or(*kv, |(k, _)| k))
            .find(|k| is_identity_key(k))
        {
            return Some(identity_hit(&format!("git -c {k}")));
        }
        if sub == "config" && config_writes_identity(rest) {
            return Some(identity_hit("git config"));
        }
        let author = |a: &String| a == "--author" || a.starts_with("--author=");
        (sub == "commit" && rest.iter().any(author)).then(|| identity_hit("git commit --author"))
    })
}

fn identity_hit(what: &str) -> Hit {
    Hit {
        what: what.to_string(),
        why: "the commit identity is the worktree's git config that bnt set".into(),
        fix: Some(
            "Fix: commit with the worktree's git config as it is: no -c user.*, git config user.*, --author, \
             GIT_AUTHOR_* or GIT_COMMITTER_*"
                .into(),
        ),
    }
}

/// The options of `git push` that take the next word as their value.
const PUSH_VFLAGS: &[&str] = &["-o", "--push-option", "--repo", "--receive-pack", "--exec"];

/// The arguments of `git … push …` and its refspecs (without the remote); None for another git command.
pub(crate) fn git_push_specs(args: &[String]) -> Option<(&[String], Vec<&str>)> {
    let rest = push_args(args)?;
    let specs = positionals(rest, PUSH_VFLAGS).into_iter().skip(1).collect();
    Some((rest, specs))
}

/// A force push of `git … push …` (`-f`, `--force`, `--force-with-lease`, `+<refspec>`), the forms that send everything
/// (`--all`, `--mirror`), and a push or deletion to a guarded branch (`HEAD:main`, `+main`, `:main`, `main`).
fn git_push_publish(args: &[String], guarded: &[String]) -> Option<Hit> {
    let (rest, specs) = git_push_specs(args)?;
    let force = rest.iter().any(|a| {
        a == "--force"
            || a.starts_with("--force-with-lease")
            || (a.starts_with('-') && !a.starts_with("--") && a[1..].contains('f'))
    });
    if force {
        return Some(lead_hit("git push --force", fix_push()));
    }
    if let Some(a) = rest.iter().find(|a| *a == "--all" || *a == "--mirror") {
        return Some(lead_hit(format!("git push {a}"), fix_push()));
    }
    for spec in specs {
        if spec.starts_with('+') {
            return Some(lead_hit(format!("git push {spec}"), fix_push()));
        }
        let dst = short_ref(spec.rsplit(':').next().unwrap_or(spec));
        if guarded.iter().any(|g| g == dst) {
            return Some(lead_hit(format!("git push {spec}"), fix_push()));
        }
    }
    None
}

/// A plain `git push` that may send the integration branch `int` while auto-merge is on: one whose refspecs name it as
/// the destination, or that names no destination branch (no refspec pushes the current branch; `HEAD` and `@` are the
/// current branch). Pushes that name only other branches or tags pass. `bnt sync` and `bnt pr create` push it
/// themselves (they turn auto-merge off and on again, or refuse).
pub fn check_auto_merge_push(cmd: &str, int: &str) -> Option<Hit> {
    walk_heads(cmd, 0, &mut |words| {
        if basename(&words[0]) != "git" {
            return None;
        }
        let (rest, specs) = git_push_specs(&words[1..])?;
        // --tags with no refspec sends only tags
        let tags_only = specs.is_empty() && rest.iter().any(|a| a == "--tags");
        let sends = (specs.is_empty() && !tags_only)
            || specs.iter().any(|spec| {
                let dst = short_ref(
                    spec.trim_start_matches('+')
                        .rsplit(':')
                        .next()
                        .unwrap_or(spec),
                );
                matches!(dst, "HEAD" | "@" | "") || dst == int
            });
        sends.then(|| Hit {
            what: format!("git push of {int}"),
            why: "auto-merge is on: a pushed head is merged by GitHub without the banto's approval of it".into(),
            fix: Some(format!(
                "Fix: {BIN} sync takes in the base and keeps auto-merge on the approved changes. To push other changes, \
                 {BIN} automerge disable first, then ask the banto again for merge approval (--approve merge)",
                BIN = names::BIN
            )),
        })
    })
}

/// The gh commands that no approval lets through: `pr merge`, `repo edit` and the `gh api` writes that merge or write to a
/// guarded branch. What an approval lets through (releases, secrets, the visibility, …) is in [`crate::optable`].
fn gh_publish(args: &[String], guarded: &[String]) -> Option<Hit> {
    let pos = positionals(args, GH_API_VFLAGS);
    match (*pos.first()?, pos.get(1).copied()) {
        ("pr", Some("merge")) => return Some(lead_hit("gh pr merge", fix_merge())),
        ("repo", Some("edit"))
            if !args
                .iter()
                .any(|a| a == "--visibility" || a.starts_with("--visibility=")) =>
        {
            return Some(lead_hit("gh repo edit", fix_publish()));
        }
        ("api", Some(_)) => {}
        _ => return None,
    }
    let api = gh_api_args(args);
    if !api.writes() {
        return None;
    }
    let path = api.path;
    let what = format!("gh api {path} (write)");
    if path == "graphql" {
        let merge = api
            .values
            .iter()
            .any(|v| v.contains("mergePullRequest") || v.contains("enablePullRequestAutoMerge"));
        return merge.then(|| lead_hit(what, fix_merge()));
    }
    if api.in_repo().first() == Some(&"contents") {
        return (!api.only_unguarded_branch(guarded)).then(|| lead_hit(what, fix_contents()));
    }
    if path
        .split(['/', '?'])
        .any(|s| matches!(s, "merge" | "merges"))
    {
        return Some(lead_hit(what, fix_merge()));
    }
    if let Some(n) = path.find("git/refs/heads/") {
        let r = &path[n + "git/refs/heads/".len()..];
        if guarded.iter().any(|g| g == r) {
            return Some(lead_hit(what, fix_push()));
        }
    }
    None
}

/// The options of `gh api` (and `-R` of the other gh commands) that take the next word as their value.
const GH_API_VFLAGS: &[&str] = &[
    "-R",
    "--repo",
    "-X",
    "--method",
    "-f",
    "-F",
    "--field",
    "--raw-field",
    "--input",
    "-H",
    "--header",
    "-q",
    "--jq",
    "-t",
    "--template",
    "--hostname",
    "-p",
    "--preview",
    "--cache",
];

/// What a `gh api` command says ([`gh_api_args`]).
pub(crate) struct GhApi<'a> {
    /// the endpoint, without a leading `/`
    pub path: &'a str,
    /// the method it sends, in capitals (the last `-X`; without one, POST with a body and GET without)
    pub method: String,
    /// a method given with `-X` or `--method` is not GET
    other_than_get: bool,
    /// a body is sent (a field option or `--input`)
    fields: bool,
    /// the body comes from a file or stdin (`--input`)
    input: bool,
    /// the values of the field options
    pub values: Vec<&'a str>,
}

impl GhApi<'_> {
    pub fn writes(&self) -> bool {
        self.method != "GET"
    }

    /// The parts of the path below the repository (`repos/<owner>/<repo>/`), or the whole path when it names none. The
    /// query is left out.
    pub fn in_repo(&self) -> Vec<&str> {
        let path = self.path.split('?').next().unwrap_or_default();
        let path = path
            .strip_prefix("https://")
            .and_then(|p| p.split_once('/'))
            .map_or(path, |(_, p)| p);
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["repos", _, _, rest @ ..] => rest.to_vec(),
            _ => segs,
        }
    }

    /// Whether the body names a branch and it is not guarded. A branch that cannot be read (no `branch` field, a body or
    /// a value from a file, a variable or a placeholder) is not known to be unguarded.
    fn only_unguarded_branch(&self, guarded: &[String]) -> bool {
        let mut branches = self
            .values
            .iter()
            .filter_map(|v| v.strip_prefix("branch="))
            .peekable();
        !self.input
            && branches.peek().is_some()
            && branches.all(|b| {
                !b.is_empty()
                    && !b.contains(['@', '$', '`', '{'])
                    && !guarded.iter().any(|g| g == short_ref(b))
            })
    }
}

/// Reads the words after `gh` of a `gh api` command (a value option takes the next word; the value of a short one may be
/// glued to it, also with `=`).
pub(crate) fn gh_api_args(args: &[String]) -> GhApi<'_> {
    let mut methods: Vec<&str> = Vec::new();
    let (mut fields, mut input) = (false, false);
    let mut values = Vec::new();
    // the value in `-Xvalue` and `-X=value`
    fn glued(w: &str) -> &str {
        w[2..].strip_prefix('=').unwrap_or(&w[2..])
    }
    let mut it = args.iter().map(String::as_str);
    while let Some(w) = it.next() {
        match w {
            "-X" | "--method" => methods.extend(it.next()),
            _ if w.starts_with("--method=") => methods.extend(w.split_once('=').map(|(_, v)| v)),
            _ if w.starts_with("-X") => methods.push(glued(w)),
            "-f" | "-F" | "--field" | "--raw-field" => {
                fields = true;
                values.extend(it.next());
            }
            _ if w == "--input" || w.starts_with("--input=") => {
                fields = true;
                input = true;
            }
            _ if w.starts_with("-f") || w.starts_with("-F") => {
                fields = true;
                values.push(glued(w));
            }
            _ if w.starts_with("--field=") || w.starts_with("--raw-field=") => {
                fields = true;
                values.extend(w.split_once('=').map(|(_, v)| v));
            }
            _ => {}
        }
    }
    let unsaid = if fields { "POST" } else { "GET" };
    GhApi {
        path: positionals(args, GH_API_VFLAGS)
            .get(1)
            .map_or("", |p| p.trim_start_matches('/')),
        method: methods.last().unwrap_or(&unsaid).to_ascii_uppercase(),
        other_than_get: methods.iter().any(|m| !m.eq_ignore_ascii_case("GET")),
        fields,
        input,
        values,
    }
}

/// Why it stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// what it may not run (for example `git push`)
    pub what: String,
    /// why (the forbidding text of the guides)
    pub why: String,
    /// the fix (shown instead of "ask the lead" when there is one)
    pub fix: Option<String>,
}

fn hit(what: impl Into<String>, why: &str) -> Hit {
    Hit {
        what: what.into(),
        why: why.to_string(),
        fix: None,
    }
}

const WHY_PUSH: &str = "the lead does push, PRs and merges into main";
const WHY_AGENT: &str = "launching other agents is not a worker's or reviewer's job";
const WHY_HC: &str = "the lead does hc writes";
const WHY_OUTSIDE: &str = "do not touch anything outside your own worktree";
const WHY_REVIEWER: &str = "the reviewer is read-only";
const WHY_SCRIPT: &str = "the content check went past its maximum depth";
const WHY_REFS: &str = "shared refs (base, the integration branch, other tasks' branches, tags, remotes and so on): write none but your own task's branch";
const WHY_ALIAS: &str = "the content of a git alias defined with -c cannot be seen";
const WHY_CHECKOUT: &str = "a git checkout that writes files back stops at the user's confirmation";

/// Looks at a Bash command string and returns the first thing to stop, if any. `cwd` is the cwd of the hook input, `wt`
/// its own worktree (None for a worker means it was started without a worktree), and `branch` its own task's branch
/// (None means every operation that writes refs by name counts as shared refs).
pub fn check_bash(
    cmd: &str,
    cwd: Option<&Path>,
    home: Option<&Path>,
    kind: Kind,
    wt: Option<&Path>,
    branch: Option<&str>,
) -> Option<Hit> {
    let c = Checker {
        home,
        kind,
        wt,
        branch,
    };
    c.script(cmd, cwd.map(normalize), 0)
}

struct Checker<'a> {
    home: Option<&'a Path>,
    kind: Kind,
    wt: Option<&'a Path>,
    branch: Option<&'a str>,
}

/// How deep it looks inside the commands that run another one ([`inner_cmds`]).
const DEPTH_MAX: usize = 4;

/// Wrappers before the first word (how their arguments go: flags that take values).
fn wrapper_value_flags(head: &str) -> Option<&'static [&'static str]> {
    Some(match head {
        "env" => &["-u", "--unset", "-C", "--chdir", "-S", "--split-string"],
        "nohup" | "exec" | "command" | "builtin" | "time" | "setsid" | "caffeinate" | "chronic"
        | "sudo" | "doas" | "stdbuf" | "unbuffer" | "!" => &["-a", "-u", "-g", "-w", "-t"],
        "nice" => &["-n"],
        "timeout" | "gtimeout" => &["-s", "--signal", "-k", "--kill-after"],
        "xargs" => &[
            "-I",
            "-n",
            "-L",
            "-P",
            "-d",
            "-E",
            "-s",
            "-a",
            "--delimiter",
        ],
        _ => return None,
    })
}

/// Control words (skipped; the next word counts as the first).
const KEYWORDS: &[&str] = &[
    "then", "do", "else", "elif", "if", "while", "until", "{", "}", "time", "!",
];

impl Checker<'_> {
    fn script(&self, src: &str, cwd: Option<PathBuf>, depth: usize) -> Option<Hit> {
        let mut cwd = cwd;
        // the working folder when `(` was entered; `)` restores it (a cd inside parentheses does not leak out)
        let mut outer: Vec<Option<PathBuf>> = Vec::new();
        for item in split_items(src) {
            match item {
                Item::Open => outer.push(cwd.clone()),
                // a `)` without a pair does nothing
                Item::Close => {
                    if let Some(c) = outer.pop() {
                        cwd = c;
                    }
                }
                Item::Cmd(words) => {
                    if let Some(h) = self.simple(&words, &mut cwd, depth) {
                        return Some(h);
                    }
                }
                Item::Bg | Item::Strict(_) | Item::Unreadable(_) => {}
            }
        }
        None
    }

    fn simple(&self, words: &[String], cwd: &mut Option<PathBuf>, depth: usize) -> Option<Hit> {
        let i = head_index(words)?;
        let head = basename(&words[i]);
        let args = &words[i + 1..];
        let own = match head.as_str() {
            "cd" | "pushd" => {
                let target = args.iter().find(|a| !a.starts_with('-') || *a == "-");
                *cwd = match target.map(String::as_str) {
                    None => self.home.map(normalize),
                    Some("-") => None,
                    Some(t) => resolve(cwd.as_deref(), t, self.home),
                };
                None
            }
            // only what they run is looked at (below)
            h if h == names::BIN || h == "eval" || crate::shell::NAMES.contains(&h) => None,
            "git" => self.git(args, cwd.as_deref()),
            "gh" => gh(args),
            "hc" => hc(args),
            _ => child_agent_hit(&head, &words[i..]),
        };
        if own.is_some() {
            return own;
        }
        let inner = inner_cmds(&words[i..]);
        if !inner.is_empty() && depth >= DEPTH_MAX {
            return Some(hit(head, WHY_SCRIPT));
        }
        // a cd inside does not move the outer command
        inner.iter().find_map(|c| match c {
            Inner::Words(w) => self.simple(w, &mut cwd.clone(), depth + 1),
            Inner::Script(s) => self.script(s, cwd.clone(), depth + 1),
        })
    }

    fn git(&self, args: &[String], cwd: Option<&Path>) -> Option<Hit> {
        let mut target: Option<PathBuf> = cwd.map(Path::to_path_buf);
        let mut i = 0;
        while let Some(a) = args.get(i) {
            let a = a.as_str();
            match a {
                "-C" => {
                    target = resolve(target.as_deref(), args.get(i + 1)?, self.home);
                    i += 2;
                }
                "-c" | "--config-env" => {
                    if args.get(i + 1).is_some_and(|v| is_alias_key(v)) {
                        return Some(hit(format!("git {a} {}", args[i + 1]), WHY_ALIAS));
                    }
                    i += 2;
                }
                _ if a.starts_with("--config-env=")
                    && is_alias_key(&a["--config-env=".len()..]) =>
                {
                    return Some(hit(format!("git {a}"), WHY_ALIAS));
                }
                "--namespace" | "--exec-path" | "--super-prefix" => i += 2,
                "--git-dir" | "--work-tree" => {
                    target = resolve(cwd, args.get(i + 1)?, self.home);
                    i += 2;
                }
                _ if a.starts_with("--git-dir=") || a.starts_with("--work-tree=") => {
                    let v = a.split_once('=').map(|(_, v)| v).unwrap_or_default();
                    target = resolve(cwd, v, self.home);
                    i += 1;
                }
                _ if a.starts_with('-') => i += 1,
                _ => break,
            }
        }
        let sub = args.get(i)?.as_str();
        let rest = &args[i + 1..];
        if sub == "push" {
            return Some(hit("git push", WHY_PUSH));
        }
        // `<src>:<dst>` of fetch and pull writes local refs by name (fetch is among the reading commands, so look at this first)
        if matches!(sub, "fetch" | "pull")
            && let Some(spec) = fetch_refspec(rest)
        {
            return Some(hit(format!("git {sub} {spec}"), WHY_REFS));
        }
        if git_reads(sub, rest) {
            return None;
        }
        // a checkout that writes files back is stopped with the fix before the reviewer's read-only check
        if sub == "checkout"
            && let Some(h) = self.checkout_files(rest, target.as_deref())
        {
            return Some(h);
        }
        let what = format!("git {sub}");
        if self.kind == Kind::Reviewer {
            return Some(hit(what, WHY_REVIEWER));
        }
        // adding and removing worktrees writes outside, even from inside its own worktree
        if sub == "worktree" {
            return Some(hit(what, WHY_OUTSIDE));
        }
        // shared refs are written even from inside its own worktree
        if let Some(r) = shared_ref(sub, rest, self.branch) {
            return Some(hit(format!("{what} ({r})"), WHY_REFS));
        }
        // when the destination is unknown (a variable, `cd -`, …), let it through (a guard against slips: better not to stop
        // by mistake)
        let t = target?;
        match self.wt {
            Some(wt) if inside(&t, wt) => None,
            _ => Some(hit(format!("{what} ({})", t.display()), WHY_OUTSIDE)),
        }
    }
}

impl Checker<'_> {
    /// A `git checkout` that writes files back (`-- <path>`, `--theirs`, `--ours`, a positional argument that is an existing
    /// file inside the worktree) is stopped with the fix (`git show <rev>:./<path> > <path>`). Switching or making branches
    /// (`-b`, `-B`, `--orphan`, `--detach`, a ref that is not a file) is None.
    fn checkout_files(&self, rest: &[String], target: Option<&Path>) -> Option<Hit> {
        const VFLAGS: &[&str] = &["-b", "-B", "--orphan", "--conflict"];
        const BRANCH: &[&str] = &["-b", "-B", "--orphan", "--detach"];
        let dd = rest.iter().position(|a| a == "--");
        let before = &rest[..dd.unwrap_or(rest.len())];
        let stage = if before.iter().any(|a| a == "--theirs") {
            Some(3)
        } else if before.iter().any(|a| a == "--ours") {
            Some(2)
        } else {
            None
        };
        let branch = before
            .iter()
            .any(|a| BRANCH.contains(&a.as_str()) || a.starts_with("--orphan="));
        let pos = positionals(before, VFLAGS);
        let exists = |p: &str| {
            resolve(target, p, self.home)
                .filter(|r| r.exists())
                .is_some_and(|r| self.wt.is_none_or(|wt| inside(&r, wt)))
        };
        let (rev, paths): (Option<&str>, Vec<&str>) = match dd {
            Some(n) => (
                pos.first().copied(),
                rest[n + 1..].iter().map(String::as_str).collect(),
            ),
            None if stage.is_some() => (None, pos),
            None if branch => return None,
            None => {
                let files: Vec<&str> = pos.iter().copied().filter(|p| exists(p)).collect();
                if files.is_empty() {
                    return None;
                }
                (pos.first().copied().filter(|p| !files.contains(p)), files)
            }
        };
        let spec = match stage {
            Some(n) => format!(":{n}:"),
            None => format!("{}:", rev.unwrap_or("HEAD")),
        };
        // only literal paths (relative, without variables or globs, not directories) go into the fix
        let first = paths.first().copied().filter(|p| {
            !p.is_empty()
                && !p.starts_with('/')
                && !p.starts_with('~')
                && !p.contains(['$', '`', '*', '?', '['])
                && !resolve(target, p, self.home).is_some_and(|r| r.is_dir())
        });
        let shown = first.unwrap_or("<path>");
        let rel = if shown.starts_with("./") || shown.starts_with("../") {
            shown.to_string()
        } else {
            format!("./{shown}")
        };
        let fix = format!(
            "Fix: to restore from a revision, `git show <rev>:./<path> > <path>` (rev defaults to HEAD); \
             to take their side of a merge-in conflict, `git show :3:./<path> > <path>` (your side is :2:). \
             For this command, `git show {spec}{rel} > {shown}` (one per file if there are several)"
        );
        Some(Hit {
            what: format!("git checkout ({})", paths.join(" ")),
            why: WHY_CHECKOUT.into(),
            fix: Some(fix),
        })
    }
}

const WHY_HEAVY: &str =
    "heavy checks go through the VERIFY slot to limit how many run at once on the machine";

/// Simple commands of a VERIFY that do not become heavy check patterns (moving around, words that do nothing).
const NOT_HEAVY_HEADS: &[&str] = &[
    "cd", "pushd", "popd", "true", "false", ":", "echo", "printf", "export", "set", "exit",
];

/// A heavy check pattern (words; the first word is compared by basename).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heavy {
    words: Vec<String>,
    /// arguments may follow (heavy_cmds); false means only an equal word list matches (VERIFY)
    prefix: bool,
}

/// Builds the patterns from heavy_cmds (matching even with more arguments after) and VERIFY (matching only an equal word
/// list). Commands joined with `&&` and the like become one pattern per simple command (the cd, true and the like of a
/// VERIFY become none).
pub fn heavy_patterns(heavy_cmds: &[String], verifies: &[String]) -> Vec<Heavy> {
    let mut out = Vec::new();
    for (srcs, prefix) in [(heavy_cmds, true), (verifies, false)] {
        for src in srcs {
            for words in split_commands(src) {
                let Some(i) = head_index(&words) else {
                    continue;
                };
                if !prefix && NOT_HEAVY_HEADS.contains(&basename(&words[i]).as_str()) {
                    continue;
                }
                let h = Heavy {
                    words: words[i..].to_vec(),
                    prefix,
                };
                if !out.contains(&h) {
                    out.push(h);
                }
            }
        }
    }
    out
}

impl Heavy {
    fn matches(&self, words: &[String]) -> bool {
        let n = self.words.len();
        let len_ok = if self.prefix {
            words.len() >= n
        } else {
            words.len() == n
        };
        len_ok && basename(&words[0]) == basename(&self.words[0]) && words[1..n] == self.words[1..]
    }
}

/// Stops when a heavy check pattern comes in command position (the start of a line, after `&&`, `||`, `;`, `|`, `$(`,
/// `<(`; earlier assignments, wrappers and `cd x &&` are skipped); `what` is the simple command that matched. Inside
/// `bnt slot -- …` and inside arguments nothing is stopped. Inside the other commands of [`inner_cmds`] is looked at too.
pub fn check_heavy(cmd: &str, pats: &[Heavy]) -> Option<Hit> {
    if pats.is_empty() {
        return None;
    }
    walk_cmds(cmd, 0, Slot::Skip, &mut |_, words| {
        if words.is_empty() {
            return None;
        }
        let p = pats.iter().find(|p| p.matches(words))?;
        let n = if p.prefix { words.len() } else { p.words.len() };
        Some(hit(words[..n].join(" "), WHY_HEAVY))
    })
}

/// Calls `f` for each simple command in command position (from [`head_index`] on; inside `$(…)`, `<(…)` and the commands
/// of [`inner_cmds`] too) and returns the first [`Hit`] it gives. `f` gets the words from the first word on.
fn walk_heads(src: &str, depth: usize, f: &mut dyn FnMut(&[String]) -> Option<Hit>) -> Option<Hit> {
    walk_cmds(src, depth, Slot::Enter, &mut |_, words| {
        if words.is_empty() { None } else { f(words) }
    })
}

/// What [`walk_cmds`] calls for each command: the words before the first word, and the words from it on.
type CmdVisit<'f, T> = dyn FnMut(&[String], &[String]) -> Option<T> + 'f;

/// Whether [`walk_cmds`] looks inside `bnt slot -- …` (the heavy check does not: the slot is the way to run one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Enter,
    Skip,
}

/// Calls `f` for each simple command (also inside `$(…)`, `<(…)` and the commands of [`inner_cmds`], the outer one first)
/// with the words before the first word ([`head_index`]: assignments, control words, wrappers) and the words from the
/// first word on (empty for a command of only assignments), and returns the first value it gives.
fn walk_cmds<T>(src: &str, depth: usize, slot: Slot, f: &mut CmdVisit<'_, T>) -> Option<T> {
    let (items, subs) = split_with_subs(src);
    items
        .iter()
        .chain(subs.iter().flatten())
        .find_map(|item| match item {
            Item::Cmd(words) => walk_words(words, depth, slot, f),
            Item::Open | Item::Close | Item::Bg | Item::Strict(_) | Item::Unreadable(_) => None,
        })
}

/// [`walk_cmds`] for the words of one simple command.
fn walk_words<T>(words: &[String], depth: usize, slot: Slot, f: &mut CmdVisit<'_, T>) -> Option<T> {
    // without a first word (a line of only assignments), all of it is the prefix
    let i = head_index(words).unwrap_or(words.len()).min(words.len());
    let (prefix, words) = words.split_at(i);
    if let Some(h) = f(prefix, words) {
        return Some(h);
    }
    if depth >= DEPTH_MAX || (slot == Slot::Skip && slot_script(words).is_some()) {
        return None;
    }
    inner_cmds(words).iter().find_map(|c| match c {
        Inner::Words(w) => walk_words(w, depth + 1, slot, f),
        Inner::Script(s) => walk_cmds(s, depth + 1, slot, f),
    })
}

/// A command that another command runs.
enum Inner {
    /// run as these words (not split again: quoted text stays one word)
    Words(Vec<String>),
    /// given to a shell, which splits it
    Script(String),
}

/// The options of mise, op, uv and npm that take the next word as their value (before the subcommand or the command).
const MISE_VFLAGS: &[&str] = &["-C", "--cd", "-E", "--env", "-j", "--jobs"];
const OP_VFLAGS: &[&str] = &["--account", "--config", "--session"];
const UV_VFLAGS: &[&str] = &[
    "--from",
    "-w",
    "--with",
    "--with-editable",
    "--with-requirements",
    "-c",
    "--constraints",
    "--overrides",
    "--env-file",
    "-p",
    "--python",
    "--package",
    "--extra",
    "--no-extra",
    "--group",
    "--no-group",
    "--only-group",
    "--index",
    "--default-index",
    "-i",
    "--index-url",
    "--extra-index-url",
    "-f",
    "--find-links",
    "-P",
    "--upgrade-package",
    "--refresh-package",
    "--prerelease",
    "--exclude-newer",
    "--cache-dir",
    "--color",
    "--directory",
    "--project",
    "--config-file",
];
const NPM_VFLAGS: &[&str] = &[
    "-p",
    "--package",
    "-c",
    "--call",
    "-w",
    "--workspace",
    "--allow-scripts",
    "--prefix",
    "--cache",
    "--registry",
    "--userconfig",
    "--loglevel",
];

/// What a command (`words` from its first word on) runs: the script of a shell's `-c`, `eval` and `bnt slot`, and the
/// command behind `mise exec`, `op run`, `asm-exec`, `uv run`, `uvx`, `npx` and `find -exec` (each `-exec` of a find).
/// Empty for a command that is not known to run another one. The wrappers whose command is simply the next words
/// (`timeout`, `env`, …) are skipped before, by [`head_index`].
fn inner_cmds(words: &[String]) -> Vec<Inner> {
    let Some((head, args)) = words.split_first() else {
        return Vec::new();
    };
    match basename(head).as_str() {
        h if crate::shell::NAMES.contains(&h) => shell_c_body(args)
            .map(|b| Inner::Script(b.clone()))
            .into_iter()
            .collect(),
        "eval" => vec![Inner::Script(args.join(" "))],
        h if h == names::BIN => slot_script(words).map(Inner::Script).into_iter().collect(),
        "mise" => match split_options(args, MISE_VFLAGS).1 {
            [sub, rest @ ..] if sub == "exec" || sub == "x" => {
                let end = rest.iter().position(|a| a == "--").unwrap_or(rest.len());
                let script = script_option(&rest[..end], "--command").map(Inner::Script);
                script.into_iter().chain(after_dashes(rest)).collect()
            }
            _ => Vec::new(),
        },
        "op" => match split_options(args, OP_VFLAGS).1 {
            [sub, rest @ ..] if sub == "run" => after_dashes(rest).into_iter().collect(),
            _ => Vec::new(),
        },
        "asm-exec" => after_dashes(args).into_iter().collect(),
        // `uv run -m <module>` counts as the command <module>
        "uv" => match split_options(args, UV_VFLAGS).1 {
            [sub, rest @ ..] if sub == "run" => {
                vec![Inner::Words(split_options(rest, UV_VFLAGS).1.to_vec())]
            }
            [sub, rest @ ..] if sub == "tool" => match split_options(rest, UV_VFLAGS).1 {
                [sub, rest @ ..] if sub == "run" => vec![package_cmd(rest, UV_VFLAGS)],
                _ => Vec::new(),
            },
            _ => Vec::new(),
        },
        "uvx" => vec![package_cmd(args, UV_VFLAGS)],
        "npx" => npm_exec(args),
        "npm" => match split_options(args, NPM_VFLAGS).1 {
            [sub, rest @ ..] if sub == "exec" || sub == "x" => npm_exec(rest),
            _ => Vec::new(),
        },
        "find" => find_execs(args),
        _ => Vec::new(),
    }
}

/// The script of `bnt slot … -- <command…>`: the words after `--` joined with spaces, as `cmd_slot` gives them to a shell.
fn slot_script(words: &[String]) -> Option<String> {
    let [head, sub, rest @ ..] = words else {
        return None;
    };
    if basename(head) != names::BIN || sub != "slot" {
        return None;
    }
    let sep = rest.iter().position(|a| a == "--")?;
    Some(rest[sep + 1..].join(" "))
}

/// The options at the start of `args` (with the values of `vflags`), and the words after them (without a `--` between).
fn split_options<'a>(args: &'a [String], vflags: &[&str]) -> (&'a [String], &'a [String]) {
    let mut i = 0;
    while let Some(a) = args.get(i) {
        if a == "--" {
            return (&args[..i], &args[i + 1..]);
        }
        if !a.starts_with('-') {
            break;
        }
        i += if vflags.contains(&a.as_str()) { 2 } else { 1 };
    }
    args.split_at(i.min(args.len()))
}

/// The words after the first `--`.
fn after_dashes(args: &[String]) -> Option<Inner> {
    let sep = args.iter().position(|a| a == "--")?;
    Some(Inner::Words(args[sep + 1..].to_vec()))
}

/// The value of the option that takes a script: `-c <s>`, `-c<s>`, `<long> <s>` or `<long>=<s>`.
fn script_option(opts: &[String], long: &str) -> Option<String> {
    opts.iter().enumerate().find_map(|(i, a)| {
        if a == "-c" || a == long {
            return opts.get(i + 1).cloned();
        }
        a.strip_prefix(long)
            .and_then(|v| v.strip_prefix('='))
            .or_else(|| a.strip_prefix("-c"))
            .map(str::to_string)
    })
}

/// The command of a package runner after its options; its first word may carry a version (`twine@6`, `@scope/x@1`).
fn package_cmd(args: &[String], vflags: &[&str]) -> Inner {
    let mut words = split_options(args, vflags).1.to_vec();
    if let Some(w) = words.first_mut()
        && let Some(at) = w.rfind('@').filter(|at| *at > 0)
    {
        w.truncate(at);
    }
    Inner::Words(words)
}

/// What `npx` and `npm exec` run: the script of `-c` or the command.
fn npm_exec(args: &[String]) -> Vec<Inner> {
    let (opts, _) = split_options(args, NPM_VFLAGS);
    match script_option(opts, "--call") {
        Some(s) => vec![Inner::Script(s)],
        None => vec![package_cmd(args, NPM_VFLAGS)],
    }
}

/// The commands of a find: the words after each `-exec`, `-execdir`, `-ok` and `-okdir`, up to `;` or `{} +`.
fn find_execs(args: &[String]) -> Vec<Inner> {
    let mut out = Vec::new();
    let mut rest = args;
    while let Some(at) = rest
        .iter()
        .position(|a| matches!(a.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir"))
    {
        let cmd = &rest[at + 1..];
        let end = (0..cmd.len())
            .find(|&i| cmd[i] == ";" || (cmd[i] == "+" && i > 0 && cmd[i - 1] == "{}"))
            .unwrap_or(cmd.len());
        out.push(Inner::Words(cmd[..end].to_vec()));
        rest = &cmd[end..];
    }
    out
}

/// The script of a shell's `-c`: the word after the first short option that has `c` in it.
fn shell_c_body(args: &[String]) -> Option<&String> {
    let pos = args
        .iter()
        .position(|a| a.starts_with('-') && !a.starts_with("--") && a[1..].contains('c'))?;
    args.get(pos + 1)
}

/// Builtins that write assignments (an argument `NAME=val` becomes an assignment).
const DECLARE_HEADS: &[&str] = &["export", "declare", "typeset", "local", "readonly"];

/// When the command assigns the role variable (`BANTO_ROLE`), the variable's name. It looks at the `NAME=val` before the
/// first word of each command (also inside an `env NAME=val …` wrapper) and at the arguments of `export`, `declare` and
/// the like, also inside `$(…)`, parentheses, `bash -c` and `eval`. Arguments after the first word (`grep BANTO_ROLE=ui`,
/// `echo 'BANTO_ROLE=ui …'`) and `env -u BANTO_ROLE` are not assignments, so they are not looked at.
pub fn check_role_assign(cmd: &str) -> Option<String> {
    let var = names::env_var("ROLE");
    if !cmd.contains(&format!("{var}=")) {
        return None;
    }
    role_assign_in(cmd, &var, 0).then_some(var)
}

fn role_assign_in(src: &str, var: &str, depth: usize) -> bool {
    let prefix = format!("{var}=");
    let assigns = |w: &[String]| w.iter().any(|w| w.starts_with(&prefix));
    walk_cmds(src, depth, Slot::Enter, &mut |before, words| {
        if assigns(before) {
            return Some(());
        }
        let head = basename(words.first()?);
        (DECLARE_HEADS.contains(&head.as_str()) && assigns(&words[1..])).then_some(())
    })
    .is_some()
}

/// Whether the agent that called the hook is the banto or a role bnt starts (a lead, worker, reviewer, judge
/// conversation and the like: [`context::agent_pids`]). Matched the same way as [`find_worker`], by `CLAUDE_PID`, then
/// the ancestors. False without a ledger.
fn is_banto_agent(env: &Env) -> Res<bool> {
    let root = env.state_root()?;
    let Some(mut l) = Ledger::open_existing(&root)? else {
        return Ok(false);
    };
    l.conn.busy_timeout(Duration::from_millis(BUSY_MS))?;
    let pids: HashMap<u32, ()> = l
        .read(|tx| context::agent_pids(tx))?
        .into_iter()
        .map(|a| (a.pid, ()))
        .collect();
    Ok(!pids.is_empty() && match_pid(env, &pids).is_some())
}

fn deny_role_assign_json(var: &str) -> Value {
    gate_json(
        Decision::Deny,
        format!(
            "cannot run a command with {var}= (the role is decided by {bin} from the ledger; ui answers are written by the user on the UI). \
                 To ask the user, put an ask and wait (follow the `How to ask (config [ask]): ` line of {bin} inbox)",
            bin = names::BIN,
        ),
    )
}

/// The words workers and reviewers may not run in command position (ways of stopping that take other people's processes
/// along by name, and artificial load).
pub const PROC_HEADS: &[&str] = &["pkill", "killall", "yes"];

const WHY_PROC: &str =
    "stopping by name catches other people's processes, and yes is artificial load";

/// Stops when a word of [`PROC_HEADS`] comes in command position (the same as [`check_heavy`]; inside `$(…)`, `<(…)`,
/// parentheses, `bash -c` and `eval` too); `what` is that word. Words inside arguments and strings are not stopped.
pub fn check_procs(cmd: &str) -> Option<Hit> {
    walk_heads(cmd, 0, &mut |words| {
        let head = basename(&words[0]);
        PROC_HEADS
            .contains(&head.as_str())
            .then(|| hit(head, WHY_PROC))
    })
}

/// The deny of pkill, killall and yes (shows other ways of stopping and of making delays).
fn deny_procs_json(kind: Kind, h: &Hit) -> Value {
    let who = kind_label(kind);
    gate_json(
        Decision::Deny,
        format!(
            "The {who} cannot run {what} ({why}). Instead: launch what you start in a process group and \
                 stop it with kill -TERM -- -<pgid> (look only at your own group with ps -ax -o pid,pgid,command). \
                 Reproduce a delay not with load but with the doors that replace waits and thresholds",
            what = h.what,
            why = h.why,
        ),
    )
}

/// The position of the first word after assignments (NAME=val), control words and wrappers (env, nohup, timeout, …);
/// None when there is none.
fn head_index(words: &[String]) -> Option<usize> {
    let mut i = 0;
    // skip assignments (NAME=val), control words and wrappers (env, nohup, timeout, …)
    loop {
        let w = words.get(i)?;
        if is_assignment(w) || KEYWORDS.contains(&w.as_str()) {
            i += 1;
            continue;
        }
        let head = basename(w);
        if let Some(vflags) = wrapper_value_flags(&head) {
            i += 1;
            let timeout = matches!(head.as_str(), "timeout" | "gtimeout");
            let mut took_duration = false;
            while let Some(a) = words.get(i) {
                if a == "--" {
                    i += 1;
                    break;
                }
                if a.starts_with('-') && a.len() > 1 {
                    i += if vflags.contains(&a.as_str()) { 2 } else { 1 };
                    continue;
                }
                if head == "env" && is_assignment(a) {
                    i += 1;
                    continue;
                }
                if timeout && !took_duration {
                    took_duration = true;
                    i += 1;
                    continue;
                }
                break;
            }
            continue;
        }
        break;
    }
    Some(i)
}

/// git that changes neither worktrees nor shared refs (reading only). fetch writes only remote refs, so it is among the
/// reading ones.
fn git_reads(sub: &str, rest: &[String]) -> bool {
    const ALWAYS: &[&str] = &[
        "status",
        "log",
        "diff",
        "show",
        "rev-parse",
        "rev-list",
        "ls-files",
        "ls-tree",
        "ls-remote",
        "cat-file",
        "blame",
        "annotate",
        "grep",
        "describe",
        "merge-base",
        "shortlog",
        "show-ref",
        "show-branch",
        "for-each-ref",
        "name-rev",
        "cherry",
        "range-diff",
        "whatchanged",
        "var",
        "version",
        "help",
        "check-ignore",
        "check-attr",
        "check-ref-format",
        "count-objects",
        "diff-tree",
        "diff-files",
        "diff-index",
        "verify-commit",
        "verify-tag",
        "fetch",
        "--version",
        "--help",
    ];
    if ALWAYS.contains(&sub) {
        return true;
    }
    let first = rest.first().map(String::as_str);
    let has = |fs: &[&str]| {
        rest.iter()
            .any(|a| fs.iter().any(|f| a == f || a.starts_with(&format!("{f}="))))
    };
    let positional = rest.iter().filter(|a| !a.starts_with('-')).count();
    match sub {
        "branch" => {
            let writes = has(&[
                "-d",
                "-D",
                "--delete",
                "-m",
                "-M",
                "--move",
                "-c",
                "-C",
                "--copy",
                "-f",
                "--force",
                "-u",
                "--set-upstream-to",
                "--unset-upstream",
                "--edit-description",
                "-t",
                "--track",
            ]);
            let lists = has(&[
                "-l",
                "--list",
                "--contains",
                "--no-contains",
                "--merged",
                "--no-merged",
                "--points-at",
                "--show-current",
            ]);
            !writes && (positional == 0 || lists)
        }
        "tag" => {
            let writes = has(&[
                "-a",
                "--annotate",
                "-s",
                "--sign",
                "-u",
                "--local-user",
                "-d",
                "--delete",
                "-f",
                "--force",
                "-m",
                "--message",
                "-F",
                "--file",
            ]);
            let lists = has(&[
                "-l",
                "--list",
                "--contains",
                "--no-contains",
                "--merged",
                "--no-merged",
                "--points-at",
                "-n",
            ]);
            !writes && (positional == 0 || lists)
        }
        "remote" => matches!(first, None | Some("-v" | "--verbose" | "show" | "get-url")),
        "stash" => matches!(first, Some("list" | "show")),
        "worktree" => first == Some("list"),
        "reflog" => !matches!(first, Some("expire" | "delete")),
        "notes" => matches!(first, None | Some("list" | "show")),
        "submodule" => matches!(first, None | Some("status" | "summary")),
        "sparse-checkout" => first == Some("list"),
        "symbolic-ref" => positional <= 1 && !has(&["-d", "--delete"]),
        "config" => {
            if matches!(first, Some("get" | "list")) {
                return true;
            }
            if has(&[
                "--unset",
                "--unset-all",
                "--add",
                "--replace-all",
                "--rename-section",
                "--remove-section",
                "-e",
                "--edit",
            ]) || matches!(
                first,
                Some("set" | "unset" | "rename-section" | "remove-section" | "edit")
            ) {
                return false;
            }
            let values = rest
                .iter()
                .enumerate()
                .filter(|(n, a)| {
                    !a.starts_with('-')
                        && !(*n > 0 && matches!(rest[n - 1].as_str(), "-f" | "--file" | "--blob"))
                })
                .count();
            values <= 1
        }
        _ => false,
    }
}

/// Whether the key of `-c` is a git alias (`alias.*`).
fn is_alias_key(kv: &str) -> bool {
    kv.get(..6)
        .is_some_and(|k| k.eq_ignore_ascii_case("alias."))
}

/// The positional arguments (without words starting with `-` and the words after `vflags`; everything after `--` is
/// positional).
pub(crate) fn positionals<'a>(rest: &'a [String], vflags: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut dashdash = false;
    while let Some(a) = rest.get(i) {
        i += 1;
        if !dashdash && a == "--" {
            dashdash = true;
            continue;
        }
        if !dashdash && a.starts_with('-') && a.len() > 1 {
            if vflags.contains(&a.as_str()) {
                i += 1;
            }
            continue;
        }
        out.push(a.as_str());
    }
    out
}

/// The refspecs among the arguments of fetch and pull that write local refs by name (`<src>:<dst>`). The first
/// positional argument is the remote (the `:` of a URL is not looked at).
fn fetch_refspec(rest: &[String]) -> Option<String> {
    const VFLAGS: &[&str] = &[
        "--depth",
        "--deepen",
        "--shallow-since",
        "--shallow-exclude",
        "-j",
        "--jobs",
        "--upload-pack",
        "-o",
        "--server-option",
        "--negotiation-tip",
        "--refmap",
        "-s",
        "--strategy",
        "-X",
        "--strategy-option",
    ];
    positionals(rest, VFLAGS)
        .into_iter()
        .skip(1)
        .find(|a| a.contains(':'))
        .map(str::to_string)
}

/// For git that writes shared refs even when run from inside its own worktree, returns that ref (a description of it).
/// Only its own task's branch (`own`; the same with `refs/heads/` or `heads/`) and the per-worktree HEAD pass.
fn shared_ref(sub: &str, rest: &[String], own: Option<&str>) -> Option<String> {
    let is_own = |n: &str| {
        own.is_some_and(|o| {
            n == o
                || n.strip_prefix("refs/heads/") == Some(o)
                || n.strip_prefix("heads/") == Some(o)
        })
    };
    let first_shared = |names: &[&str]| names.iter().find(|n| !is_own(n)).map(|n| (*n).to_string());
    let has = |fs: &[&str]| {
        rest.iter()
            .any(|a| fs.iter().any(|f| a == f || a.starts_with(&format!("{f}="))))
    };
    match sub {
        // reading commands (git_reads) never get here
        "branch" => {
            let p = positionals(rest, &["-u", "--set-upstream-to"]);
            let all = has(&[
                "-d",
                "-D",
                "--delete",
                "-m",
                "-M",
                "--move",
                "-c",
                "-C",
                "--copy",
                "-u",
                "--set-upstream-to",
                "--unset-upstream",
                "--edit-description",
            ]);
            // for making and -f, the first is the branch and the second the start point
            let names: Vec<&str> = if all {
                p
            } else {
                p.into_iter().take(1).collect()
            };
            first_shared(&names)
        }
        "tag" => {
            let p = positionals(
                rest,
                &["-m", "--message", "-F", "--file", "-u", "--local-user"],
            );
            Some(format!("refs/tags/{}", p.first().copied().unwrap_or("…")))
        }
        "update-ref" => {
            if has(&["--stdin"]) {
                return Some("--stdin (its content cannot be seen)".into());
            }
            let p = positionals(rest, &["-m"]);
            let r = *p.first()?;
            if r == "HEAD" {
                return None;
            }
            first_shared(&[r])
        }
        "symbolic-ref" => {
            let p = positionals(rest, &["-m"]);
            if has(&["-d", "--delete"]) {
                return Some(p.first().copied().unwrap_or("HEAD").to_string());
            }
            first_shared(&[p.get(1).copied().unwrap_or("…")])
        }
        "checkout" | "switch" => {
            if has(&["--ignore-other-worktrees"]) {
                return Some("--ignore-other-worktrees".into());
            }
            let mut names = Vec::new();
            for (n, a) in rest.iter().enumerate() {
                let a = a.as_str();
                if a == "--" {
                    break;
                }
                if matches!(
                    a,
                    "-b" | "-B" | "-c" | "-C" | "--orphan" | "--create" | "--force-create"
                ) {
                    names.push(rest.get(n + 1).map(String::as_str).unwrap_or("…"));
                } else if let Some((k, v)) = a.split_once('=')
                    && matches!(k, "--orphan" | "--create" | "--force-create")
                {
                    names.push(v);
                }
            }
            first_shared(&names)
        }
        "rebase" if has(&["--update-refs"]) => Some("--update-refs".into()),
        "notes" => Some("refs/notes".into()),
        "replace" => Some("refs/replace".into()),
        "filter-branch" | "filter-repo" => Some("refs/*".into()),
        "reflog" => Some("reflog".into()),
        _ => None,
    }
}

/// gh writes (making and merging PRs, publishing, sending).
fn gh(args: &[String]) -> Option<Hit> {
    let words: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with('-'))
        .collect();
    let group = *words.first()?;
    if group == "api" {
        // any method other than GET, or any body, is a write (a GET with a field still sends it)
        let a = gh_api_args(args);
        return (a.fields || a.other_than_get).then(|| hit("gh api (not GET)", WHY_PUSH));
    }
    const GROUPS: &[&str] = &[
        "pr",
        "issue",
        "release",
        "repo",
        "gist",
        "workflow",
        "run",
        "secret",
        "variable",
        "label",
        "cache",
        "ruleset",
        "project",
        "codespace",
        "ssh-key",
        "gpg-key",
        "extension",
        "alias",
        "auth",
        "config",
    ];
    const READS: &[&str] = &[
        "list", "ls", "view", "status", "diff", "checks", "watch", "download", "verify", "get",
        "token",
    ];
    if !GROUPS.contains(&group) {
        return None;
    }
    match words.get(1) {
        Some(v) if !READS.contains(v) => Some(hit(format!("gh {group} {v}"), WHY_PUSH)),
        _ => None,
    }
}

/// hc writes (run, send, keys, kill, rm, …). Reading (ls, read, get, events, …) passes.
fn hc(args: &[String]) -> Option<Hit> {
    const READS: &[&str] = &[
        "ls", "list", "read", "get", "events", "status", "version", "help", "wait",
    ];
    let sub = args
        .iter()
        .map(String::as_str)
        .find(|a| !a.starts_with('-'))?;
    if READS.contains(&sub) {
        return None;
    }
    let why = if sub == "run" { WHY_AGENT } else { WHY_HC };
    Some(hit(format!("hc {sub}"), why))
}

fn is_assignment(w: &str) -> bool {
    match w.split_once('=') {
        Some((k, _)) => {
            !k.is_empty()
                && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !k.starts_with(|c: char| c.is_ascii_digit())
        }
        None => false,
    }
}

pub(crate) fn basename(w: &str) -> String {
    w.rsplit('/').next().unwrap_or(w).to_string()
}

/// A word as a path (None, unknown, when it has variables, substitutions or globs).
pub(crate) fn resolve(base: Option<&Path>, arg: &str, home: Option<&Path>) -> Option<PathBuf> {
    if arg.is_empty() || arg.contains(['$', '`', '*', '?', '[']) {
        return None;
    }
    let p = if arg == "~" {
        home?.to_path_buf()
    } else if let Some(r) = arg.strip_prefix("~/") {
        home?.join(r)
    } else if arg.starts_with('~') {
        return None;
    } else if arg.starts_with('/') {
        PathBuf::from(arg)
    } else {
        base?.join(arg)
    };
    Some(normalize(&p))
}

/// Folds `.` and `..` by words.
pub(crate) fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Whether `p` is inside `wt` (compared by real paths when they exist: /tmp → /private/tmp on macOS and so on).
fn inside(p: &Path, wt: &Path) -> bool {
    let real = |x: &Path| std::fs::canonicalize(x).unwrap_or_else(|_| normalize(x));
    let (p, wt) = (real(p), real(wt));
    p.starts_with(&wt)
}

/// The nesting of [`split_items`] (subshell parentheses and case).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Frame {
    /// a subshell `(`
    Paren,
    /// where it is inside a `case`
    Case(CaseAt),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaseAt {
    /// waiting for the word after `case` (the value checked)
    Subject,
    /// waiting for `in`
    In,
    /// the start of a branch (right after `in`, or after `;;`, `;&`, `;;&`, with no `(` or pattern word yet). Only an `esac`
    /// here ends the case
    PatternStart,
    /// inside a pattern (`(`, `|` and `)` are pattern characters; `esac` is a pattern word too)
    Pattern,
    /// the commands after the `)` of a pattern (`;;`, `;&`, `;;&` go to the next pattern; an `esac` at the start ends it)
    Body,
}

/// Where the reader is in a word ([`Acc`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum WordState {
    /// between words
    #[default]
    Outside,
    /// in a word without a quote so far
    Plain,
    /// in a word that got a quote or `\` (it is not read as a reserved word)
    Quoted,
}

impl WordState {
    /// A character of the word (a word that got a quote stays quoted).
    fn enter(&mut self) {
        if *self == WordState::Outside {
            *self = WordState::Plain;
        }
    }
}

/// How [`Acc`] reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Reading {
    /// drops what it cannot read
    #[default]
    Loose,
    /// also keeps what it cannot read ([`split_strict`]; the allowlist check [`crate::roallow`] uses it)
    Strict,
}

/// The words and the simple command being read by [`split_commands`].
#[derive(Default)]
struct Acc {
    items: Vec<Item>,
    words: Vec<String>,
    cur: String,
    word: WordState,
    /// the next word is the destination of a redirection (dropped; strict keeps it in [`Redirect`])
    skip_word: bool,
    frames: Vec<Frame>,
    reading: Reading,
    /// strict: the marks of the current word (positions of substitutions, variables, globs)
    meta: WordMeta,
    /// strict: the marks of the words, side by side with `words`
    metas: Vec<WordMeta>,
    /// strict: the redirections of the current command
    redirs: Vec<Redirect>,
    /// strict: the redirection operator waiting for its destination (`>`, `2>>`, `&>`, `<`, `<<<`, …)
    redir_op: String,
    /// strict: the current command reads stdin (`<`, `<<`, `<<<`)
    stdin: bool,
    /// strict: the separator before the current command
    op: Op,
    /// strict: after `&&`, `||` or `|` and no command yet
    need_cmd: bool,
}

impl Acc {
    fn strict(&self) -> bool {
        self.reading == Reading::Strict
    }

    fn case_at(&self) -> Option<CaseAt> {
        match self.frames.last() {
            Some(Frame::Case(at)) => Some(*at),
            _ => None,
        }
    }

    fn set_case(&mut self, at: CaseAt) {
        if let Some(f) = self.frames.last_mut() {
            *f = Frame::Case(at);
        }
    }

    /// strict: keep what it cannot read
    fn bad(&mut self, what: &str) {
        if self.strict() {
            self.items.push(Item::Unreadable(what.to_string()));
        }
    }

    /// strict: the current position in the current word (in characters)
    fn pos(&self) -> usize {
        self.cur.chars().count()
    }

    fn push_word(&mut self, w: String, meta: WordMeta) {
        self.words.push(w);
        if self.strict() {
            self.metas.push(meta);
        }
    }

    fn end_word(&mut self) {
        if self.word == WordState::Outside {
            return;
        }
        let w = std::mem::take(&mut self.cur);
        let mut meta = std::mem::take(&mut self.meta);
        meta.quoted = std::mem::take(&mut self.word) == WordState::Quoted;
        let reserved = !meta.quoted;
        if self.skip_word {
            self.skip_word = false;
            if self.strict() {
                let op = std::mem::take(&mut self.redir_op);
                self.redirs.push(Redirect {
                    op,
                    target: Word { text: w, meta },
                });
            }
            return;
        }
        let word = |k: &str| reserved && w == k;
        match self.case_at() {
            // pattern words are dropped
            Some(CaseAt::PatternStart) => {
                if word("esac") {
                    self.frames.pop();
                } else {
                    self.set_case(CaseAt::Pattern);
                }
                return;
            }
            Some(CaseAt::Pattern) => return,
            Some(CaseAt::Subject) => self.set_case(CaseAt::In),
            Some(CaseAt::In) => {
                if word("in") {
                    self.set_case(CaseAt::PatternStart);
                    self.words.push(w);
                    self.metas.clear();
                    self.items.push(Item::Cmd(std::mem::take(&mut self.words)));
                    return;
                }
                // no `in` came: do not read it as a case (back to the earlier way of reading)
                self.frames.pop();
            }
            Some(CaseAt::Body) if word("esac") && self.words.is_empty() => {
                self.frames.pop();
                return;
            }
            _ => {}
        }
        if word("case") && self.words.iter().all(|x| KEYWORDS.contains(&x.as_str())) {
            self.frames.push(Frame::Case(CaseAt::Subject));
            self.bad("case");
        }
        self.push_word(w, meta);
    }

    fn end_cmd(&mut self) {
        self.end_word();
        if self.strict() && self.skip_word {
            let op = std::mem::take(&mut self.redir_op);
            self.bad(&format!("{op} without a target"));
        }
        self.skip_word = false;
        if self.strict() {
            if !self.words.is_empty() || !self.redirs.is_empty() {
                self.need_cmd = false;
                let c = StrictCmd {
                    words: std::mem::take(&mut self.words)
                        .into_iter()
                        .zip(std::mem::take(&mut self.metas))
                        .map(|(text, meta)| Word { text, meta })
                        .collect(),
                    redirs: std::mem::take(&mut self.redirs),
                    stdin: std::mem::take(&mut self.stdin),
                    after: self.op,
                };
                self.items.push(Item::Strict(Box::new(c)));
            }
            return;
        }
        if !self.words.is_empty() {
            self.items.push(Item::Cmd(std::mem::take(&mut self.words)));
        }
    }
}

/// A strict word (the text without quotes and `\`, and its marks).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub meta: WordMeta,
}

/// The marks of a strict word. Positions are character numbers in [`Word::text`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WordMeta {
    /// positions of `$` that expand (not inside `'…'`, nor `\$`)
    pub dollars: Vec<usize>,
    /// positions of `*`, `?`, `[` and `{` outside quotes
    pub globs: Vec<usize>,
    /// holds `$(…)` or `` `…` `` (a substitution)
    pub subst: bool,
    /// holds quotes or `\` (not read as a reserved word or an assignment)
    pub quoted: bool,
    /// the position of the first quote or `\` (to see whether the name part of an assignment is quoted)
    pub quote_at: Option<usize>,
}

/// A strict redirection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    /// the operator (`>`, `>>`, `>|`, `&>`, `<`, `<>`, `<<<`, …; without fd digits)
    pub op: String,
    pub target: Word,
}

impl Redirect {
    /// Whether it is a writing redirection (holds `>`).
    pub fn writes(&self) -> bool {
        self.op.contains('>')
    }
}

/// The separator before a strict command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Op {
    /// the start of the string
    #[default]
    Start,
    /// `;` or a newline
    Semi,
    And,
    Or,
    Pipe,
}

/// A strict simple command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrictCmd {
    pub words: Vec<Word>,
    pub redirs: Vec<Redirect>,
    /// it reads stdin (`<`, a here document, `<<<`)
    pub stdin: bool,
    /// the separator before it
    pub after: Op,
}

/// One item of [`split_items`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// a simple command (a list of words)
    Cmd(Vec<String>),
    /// a subshell `(`
    Open,
    /// a subshell `)`
    Close,
    /// the command before ended with a background `&` (`&&`, `|&` and `&>` do not count)
    Bg,
    /// a strict simple command (only [`split_strict`] gives it, instead of `Cmd`)
    Strict(Box<StrictCmd>),
    /// a part strict cannot read (`<(…)`, `|&`, an unclosed quote, an unended here document, …; only [`split_strict`])
    Unreadable(String),
}

/// Splits a shell string into simple commands (lists of words); parentheses are dropped.
pub fn split_commands(src: &str) -> Vec<Vec<String>> {
    split_items(src)
        .into_iter()
        .filter_map(|i| match i {
            Item::Cmd(w) => Some(w),
            _ => None,
        })
        .collect()
}

/// Splits a shell string into simple commands and subshell parentheses. Separators are `;`, `&`, `|`, `(`, `)` and
/// newlines. The patterns of `case … in` (an optional opening `(`, `|`, a closing `)` and the pattern words) become
/// neither parentheses nor commands. Reserved words (`case`, `in`, `esac`) only when unquoted, and `case` only at the
/// start of a command (after control words too). Quotes and `\` are removed, and redirections with their destinations,
/// comments and here-document bodies are dropped. `$(…)`, `` `…` `` and `${…}` stay as part of the word (their insides
/// are not looked at; the range of `$(…)` and `<(…)` is found by reading the inside with the same rules, so a `)` inside
/// quotes or of a case pattern does not close it).
pub fn split_items(src: &str) -> Vec<Item> {
    let chars: Vec<char> = src.chars().collect();
    scan(&chars, 0, false, false, &mut Vec::new()).0
}

/// The same reader as [`split_items`], keeping what that one drops (for the allowlist check [`crate::roallow`]). Simple
/// commands come as [`Item::Strict`] (word marks, redirection destinations, stdin, the separator before), and parts it
/// cannot read as [`Item::Unreadable`]. `case` patterns and `( … )` come in the same form as before.
pub fn split_strict(src: &str) -> Vec<Item> {
    let chars: Vec<char> = src.chars().collect();
    scan(&chars, 0, false, true, &mut Vec::new()).0
}

/// [`split_items`] plus the insides of `$(…)` and `<(…)` (nested ones too; one list of [`Item`] per substitution). A `$(`
/// inside quotes `'…'` is not read as a substitution.
pub fn split_with_subs(src: &str) -> (Vec<Item>, Vec<Vec<Item>>) {
    let chars: Vec<char> = src.chars().collect();
    let mut subs = Vec::new();
    let items = scan(&chars, 0, false, false, &mut subs).0;
    (items, subs)
}

/// The body of [`split_items`]. With `sub`, it reads from right after `$(` or `<(`, stops at the paired `)` and returns
/// the position after it (the end when there is no closing).
fn scan(
    chars: &[char],
    start: usize,
    sub: bool,
    strict: bool,
    subs: &mut Vec<Vec<Item>>,
) -> (Vec<Item>, usize) {
    let mut a = Acc {
        reading: if strict {
            Reading::Strict
        } else {
            Reading::Loose
        },
        ..Acc::default()
    };
    // (delimiter, `<<-`, whether the delimiter was quoted)
    let mut heredocs: Vec<(String, bool, bool)> = Vec::new();
    let mut i = start;

    while i < chars.len() {
        let c = chars[i];
        match c {
            ' ' | '\t' => {
                a.end_word();
                i += 1;
            }
            '\n' => {
                a.end_cmd();
                i += 1;
                // a newline after `&&`, `||` or `|` continues
                if !a.need_cmd {
                    a.op = Op::Semi;
                }
                // skip the here-document body (strict: keeps the `$` and `` ` `` of a body with an unquoted delimiter, and an unended
                // body)
                for (delim, strip, quoted) in std::mem::take(&mut heredocs) {
                    let mut closed = false;
                    let mut expands = false;
                    loop {
                        if i >= chars.len() {
                            break;
                        }
                        let start = i;
                        while i < chars.len() && chars[i] != '\n' {
                            i += 1;
                        }
                        let line: String = chars[start..i].iter().collect();
                        i += 1;
                        let line = if strip {
                            line.trim_start_matches('\t')
                        } else {
                            &line
                        };
                        if line == delim {
                            closed = true;
                            break;
                        }
                        expands |= line.contains(['$', '`']);
                    }
                    if !closed {
                        a.bad("a here-document without its end line");
                    } else if expands && !quoted {
                        a.bad("$ or ` in an unquoted here-document");
                    }
                }
            }
            ';' if {
                // close the word first (in a nested `esac;;`, leave the inner case at the esac before reading on)
                a.end_word();
                a.case_at() == Some(CaseAt::Body) && matches!(chars.get(i + 1), Some(';' | '&'))
            } =>
            {
                // `;;`, `;&`, `;;&`: the end of a branch; a pattern comes next
                a.end_cmd();
                i += 2;
                if chars.get(i - 1) == Some(&';') && chars.get(i) == Some(&'&') {
                    i += 1;
                }
                a.set_case(CaseAt::PatternStart);
            }
            '&' if chars.get(i + 1) == Some(&'>') => {
                // `&>`, `&>>`: a redirection of stdout and stderr (it does not end the command)
                a.end_word();
                if a.strict() {
                    a.redir_op.push('&');
                }
                i += 1;
            }
            ';' | '&' | '|' => {
                a.end_cmd();
                if a.strict() {
                    let prev = i.checked_sub(1).map(|p| chars[p]);
                    let next = chars.get(i + 1).copied();
                    match (c, prev, next) {
                        (';', _, _) => a.op = Op::Semi,
                        ('&', _, Some('&')) => {
                            a.op = Op::And;
                            a.need_cmd = true;
                        }
                        ('&', Some('&'), _) => {}
                        ('&', Some('|'), _) => a.bad("|&"),
                        ('&', _, _) => {}
                        ('|', _, Some('|')) => {
                            a.op = Op::Or;
                            a.need_cmd = true;
                        }
                        ('|', Some('|'), _) => {}
                        _ => {
                            a.op = Op::Pipe;
                            a.need_cmd = true;
                        }
                    }
                }
                let bg = c == '&'
                    && !matches!(chars.get(i + 1), Some('&' | '>'))
                    && !matches!(i.checked_sub(1).map(|p| chars[p]), Some('&' | '|'));
                if bg && matches!(a.items.last(), Some(Item::Cmd(_) | Item::Strict(_))) {
                    a.items.push(Item::Bg);
                }
                // after the `|` of a pattern, still inside the pattern (the esac of `a|esac)` is a pattern word)
                if c == '|' && a.case_at() == Some(CaseAt::PatternStart) {
                    a.set_case(CaseAt::Pattern);
                }
                i += 1;
            }
            '(' | ')' => {
                // close the word first (leave the case at the esac of `esac)` before reading the `)`)
                a.end_word();
                if matches!(a.case_at(), Some(CaseAt::PatternStart | CaseAt::Pattern)) {
                    // the `(` (optional opening) and `)` (end of a pattern) of a case pattern are not subshell parentheses. After `(` it is
                    // inside the pattern (the esac of `(esac)` is a pattern word)
                    a.set_case(if c == ')' {
                        CaseAt::Body
                    } else {
                        CaseAt::Pattern
                    });
                } else if c == '(' {
                    a.end_cmd();
                    // when it comes before `in`, as in `case x (`, do not read it as a case
                    if matches!(a.case_at(), Some(CaseAt::Subject | CaseAt::In)) {
                        a.frames.pop();
                    }
                    a.items.push(Item::Open);
                    a.frames.push(Frame::Paren);
                } else if sub && !a.frames.contains(&Frame::Paren) {
                    // the closing of a substitution
                    a.end_cmd();
                    return (a.items, i + 1);
                } else {
                    a.end_cmd();
                    a.items.push(Item::Close);
                    // close everything up to the innermost `(`, unclosed cases included (as it is when there is no `(`)
                    if let Some(n) = a.frames.iter().rposition(|f| *f == Frame::Paren) {
                        a.frames.truncate(n);
                    }
                }
                i += 1;
            }
            '#' if a.word == WordState::Outside => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '\'' => {
                a.word = WordState::Quoted;
                a.meta.quote_at.get_or_insert(a.pos());
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    a.cur.push(chars[i]);
                    i += 1;
                }
                if i >= chars.len() {
                    a.bad("an unclosed '");
                }
                i += 1;
            }
            '"' => {
                a.word = WordState::Quoted;
                a.meta.quote_at.get_or_insert(a.pos());
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        let n = chars[i + 1];
                        if matches!(n, '"' | '\\' | '$' | '`') {
                            a.cur.push(n);
                            i += 2;
                            continue;
                        }
                        if n == '\n' {
                            i += 2;
                            continue;
                        }
                    }
                    if chars[i] == '$' && chars.get(i + 1) == Some(&'(') {
                        a.meta.subst = true;
                        i = take_sub(chars, i, &mut a.cur, subs);
                        continue;
                    }
                    if a.strict() && chars[i] == '$' && !var_dollar(chars, i, true) {
                        a.bad("a $ not read as a variable");
                    }
                    match chars[i] {
                        '$' => a.meta.dollars.push(a.pos()),
                        '`' => a.meta.subst = true,
                        _ => {}
                    }
                    a.cur.push(chars[i]);
                    i += 1;
                }
                if i >= chars.len() {
                    a.bad("an unclosed \"");
                }
                i += 1;
            }
            '\\' => {
                if chars.get(i + 1) == Some(&'\n') {
                    i += 2;
                    continue;
                }
                a.word = WordState::Quoted;
                a.meta.quote_at.get_or_insert(a.pos());
                if let Some(&n) = chars.get(i + 1) {
                    a.cur.push(n);
                }
                i += 2;
            }
            '$' if chars.get(i + 1) == Some(&'(') => {
                a.word.enter();
                a.meta.subst = true;
                i = take_sub(chars, i, &mut a.cur, subs);
            }
            '$' if chars.get(i + 1) == Some(&'{') => {
                a.word.enter();
                if a.strict() && !var_dollar(chars, i, false) {
                    a.bad("a $ not read as a variable");
                }
                a.meta.dollars.push(a.pos());
                i = take_brace(chars, i, &mut a.cur);
            }
            '`' => {
                a.word.enter();
                a.meta.subst = true;
                a.cur.push('`');
                i += 1;
                while i < chars.len() && chars[i] != '`' {
                    a.cur.push(chars[i]);
                    i += 1;
                }
                a.cur.push('`');
                i += 1;
            }
            '<' | '>' => {
                // a digit right before (the 2 of 2>&1) is a file descriptor
                if a.word != WordState::Outside && a.cur.chars().all(|c| c.is_ascii_digit()) {
                    a.cur.clear();
                    a.word = WordState::Outside;
                } else {
                    a.end_word();
                }
                if c == '<' && chars.get(i + 1) == Some(&'(') {
                    // process substitution <(…): dropped without looking inside
                    a.bad("<(…)");
                    let (inner, end) = scan(chars, i + 2, true, false, subs);
                    subs.push(inner);
                    i = end;
                    continue;
                }
                if c == '<' && chars.get(i + 1) == Some(&'<') && chars.get(i + 2) != Some(&'<') {
                    i += 2;
                    let strip = chars.get(i) == Some(&'-');
                    if strip {
                        i += 1;
                    }
                    while matches!(chars.get(i), Some(' ' | '\t')) {
                        i += 1;
                    }
                    let mut delim = String::new();
                    let mut quoted = false;
                    while let Some(&d) = chars.get(i) {
                        if d.is_whitespace() || matches!(d, ';' | '&' | '|' | '(' | ')' | '<' | '>')
                        {
                            break;
                        }
                        if d != '\'' && d != '"' && d != '\\' {
                            delim.push(d);
                        } else {
                            quoted = true;
                        }
                        i += 1;
                    }
                    a.stdin = true;
                    heredocs.push((delim, strip, quoted));
                    continue;
                }
                let op_start = i;
                i += 1;
                while matches!(chars.get(i), Some('<' | '>' | '&' | '|')) {
                    i += 1;
                }
                if a.strict() {
                    a.redir_op.extend(&chars[op_start..i]);
                    if !a.redir_op.contains('>') {
                        a.stdin = true;
                    }
                    if chars.get(i) == Some(&'(') {
                        a.bad(">(…)");
                    }
                    // zsh's `>!` and `>>!` (they override noclobber; in bash the `!` is the destination word): which reading applies cannot
                    // be decided
                    if a.redir_op.contains('>') && chars.get(i) == Some(&'!') {
                        a.bad(&format!("{}!", a.redir_op));
                    }
                }
                // `>&1` and `>&-` have no destination word after them
                let dup = chars.get(i - 1) == Some(&'&')
                    && chars
                        .get(i)
                        .is_some_and(|d| d.is_ascii_digit() || *d == '-');
                if dup {
                    while chars
                        .get(i)
                        .is_some_and(|d| d.is_ascii_digit() || *d == '-')
                    {
                        i += 1;
                    }
                    a.redir_op.clear();
                } else {
                    a.skip_word = true;
                }
            }
            _ => {
                if a.strict() {
                    if c == '$' && !var_dollar(chars, i, false) {
                        a.bad("a $ not read as a variable");
                    }
                    match c {
                        '$' => a.meta.dollars.push(a.pos()),
                        '*' | '?' | '[' | '{' => a.meta.globs.push(a.pos()),
                        _ => {}
                    }
                }
                a.word.enter();
                a.cur.push(c);
                i += 1;
            }
        }
    }
    a.end_cmd();
    if !heredocs.is_empty() {
        a.bad("a here-document without its end line");
    }
    if a.need_cmd {
        a.bad("an operator with no command after it");
    }
    (a.items, i.min(chars.len()))
}

/// strict: whether the `$` at `chars[i]` may be read as a variable (the allowing side lets through only fixed forms). Only
/// when the raw character right after it is `?` or `(`, or a name `[A-Za-z_][A-Za-z0-9_]*` (`$NAME`), or `${NAME}` with
/// only a name inside, and the raw character right after the name (the `}`) is the end of the word (none, a space, `;`,
/// `|`, `&`, `<`, `>`, `)`), `/`, `.`, `-`, or the closing `"` of `"…"` (with the same characters after it); after
/// `${NAME}` name characters may follow. Nothing else is read: `$'…'`, `$"…"`, `$\A`, `"$"A`, `$A"B"`, zsh modifiers
/// `$A:h`, `${A:h}`, subscripts `$A[1]`, `${#A}`, `${A#x}`, `$=A`, `$~A`, `$^A`, `$#A`, `$+A` and so on (the shell reads
/// them as text, another name or another value, which would differ from [`crate::roallow`], which reads names from the
/// word's characters). `in_dq` means inside `"…"`.
fn var_dollar(chars: &[char], i: usize, in_dq: bool) -> bool {
    let name = |c: &char| c.is_ascii_alphanumeric() || *c == '_';
    let start = |c: &char| c.is_ascii_alphabetic() || *c == '_';
    let after = |c: Option<&char>| match c {
        None => true,
        Some(c) => {
            c.is_whitespace() || matches!(c, ';' | '|' | '&' | '<' | '>' | ')' | '/' | '.' | '-')
        }
    };
    let (j, braced) = match chars.get(i + 1) {
        Some('?' | '(') => return true,
        Some('{') => {
            let mut j = i + 2;
            if !chars.get(j).is_some_and(start) {
                return false;
            }
            while chars.get(j).is_some_and(name) {
                j += 1;
            }
            if chars.get(j) != Some(&'}') {
                return false;
            }
            (j + 1, true)
        }
        Some(c) if start(c) => {
            let mut j = i + 1;
            while chars.get(j).is_some_and(name) {
                j += 1;
            }
            (j, false)
        }
        _ => return false,
    };
    match chars.get(j) {
        Some('"') if in_dq => after(chars.get(j + 1)),
        Some(c) if braced && name(c) => true,
        c => after(c),
    }
}

/// Copies from `$(` to its paired `)` into `out` and returns the next position (the inside is read with [`scan`] for the
/// range and the commands inside; the commands inside are added to `subs`).
fn take_sub(chars: &[char], start: usize, out: &mut String, subs: &mut Vec<Vec<Item>>) -> usize {
    let (inner, end) = scan(chars, start + 2, true, false, subs);
    subs.push(inner);
    out.extend(&chars[start..end]);
    end
}

/// Copies from `${` to its paired `}` into `out` and returns the next position.
fn take_brace(chars: &[char], start: usize, out: &mut String) -> usize {
    let (open, close) = ('{', '}');
    let mut depth = 0usize;
    let mut i = start;
    while i < chars.len() {
        let c = chars[i];
        out.push(c);
        i += 1;
        if c == open {
            depth += 1;
        } else if c == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                break;
            }
        }
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(src: &str) -> Vec<Vec<String>> {
        split_commands(src)
    }

    #[test]
    fn splits_on_operators_and_strips_quotes() {
        assert_eq!(
            words("cd 'a b' && git commit -m \"x; y\" | head; echo $(git push) 2>&1"),
            vec![
                vec!["cd", "a b"],
                vec!["git", "commit", "-m", "x; y"],
                vec!["head"],
                vec!["echo", "$(git push)"],
            ]
        );
    }

    #[test]
    fn drops_redirects_comments_and_heredocs() {
        assert_eq!(
            words("cat > f.txt <<-'EOF'\n\tgit push\n\tEOF\necho ok >> log # git push\ngit status"),
            vec![vec!["cat"], vec!["echo", "ok"], vec!["git", "status"]]
        );
    }

    fn worker(cmd: &str, cwd: &str, wt: &str) -> Option<Hit> {
        check_bash(
            cmd,
            Some(Path::new(cwd)),
            Some(Path::new("/h")),
            Kind::Worker,
            Some(Path::new(wt)),
            Some("banto/x--t"),
        )
    }

    #[test]
    fn cd_is_followed() {
        assert!(worker("cd /repo && git commit -m x", "/wt", "/wt").is_some());
        assert!(worker("cd /repo; cd /wt/src && git commit -m x", "/wt", "/wt").is_none());
        assert!(worker("cd && git commit", "/wt", "/wt").is_some());
        // when the destination is unknown, let it through
        assert!(worker("cd \"$WT\" && git commit", "/wt", "/wt").is_none());
    }

    #[test]
    fn wrappers_are_unwrapped() {
        assert!(worker("FOO=1 timeout 30 env -i A=b claude -p x", "/wt", "/wt").is_some());
        assert!(worker("xargs -n 1 git push", "/wt", "/wt").is_some());
        assert!(worker("sh -c 'cd /repo && git reset --hard'", "/wt", "/wt").is_some());
        assert!(worker("if true; then git push; fi", "/wt", "/wt").is_some());
    }

    #[test]
    fn commit_message_heredoc_is_not_a_command() {
        let cmd = "git add -A && git commit -m \"$(cat <<'EOF'\nfix (a) b\ngit push is for the lead\n\nCo-Authored-By: Claude <x@y>\nEOF\n)\"";
        assert!(worker(cmd, "/wt", "/wt").is_none());
        assert!(worker(cmd, "/repo", "/wt").is_some());
    }

    #[test]
    fn subshell_parens_are_kept_and_scope_cd() {
        assert_eq!(
            split_items("(cd /a && ls); echo $(cd /b) x"),
            vec![
                Item::Open,
                Item::Cmd(vec!["cd".into(), "/a".into()]),
                Item::Cmd(vec!["ls".into()]),
                Item::Close,
                Item::Cmd(vec!["echo".into(), "$(cd /b)".into(), "x".into()]),
            ]
        );
        assert!(worker("(cd /repo && ls); git commit -m m", "/wt", "/wt").is_none());
        assert!(worker("(cd /repo && git commit -m m)", "/wt", "/wt").is_some());
        // a cd inside case still works after the case
        assert!(worker("case x in x) cd /repo;; esac; git commit", "/wt", "/wt").is_some());
    }

    #[test]
    fn case_patterns_are_not_parens() {
        let cmd = |w: &[&str]| Item::Cmd(w.iter().map(|x| x.to_string()).collect());
        assert_eq!(
            split_items("(case $x in (a|\"b)\") ls;; 'esac') case $y in c) pwd;; esac;; esac); id"),
            vec![
                Item::Open,
                cmd(&["case", "$x", "in"]),
                cmd(&["ls"]),
                cmd(&["case", "$y", "in"]),
                cmd(&["pwd"]),
                Item::Close,
                cmd(&["id"]),
            ]
        );
        // an esac after the `(` or `|` of a pattern is a pattern word; only the esac at the start of a branch ends it
        assert_eq!(
            split_items("(case x in (esac) ls;; a|esac) pwd;; esac; id)"),
            vec![
                Item::Open,
                cmd(&["case", "x", "in"]),
                cmd(&["ls"]),
                cmd(&["pwd"]),
                cmd(&["id"]),
                Item::Close,
            ]
        );
        // a case as an argument, or one where no in comes, is not read as a case (the earlier way of reading)
        assert_eq!(
            split_items("echo case x in a) ls"),
            vec![
                cmd(&["echo", "case", "x", "in", "a"]),
                Item::Close,
                cmd(&["ls"])
            ]
        );
        assert_eq!(
            split_items("case x y) ls"),
            vec![cmd(&["case", "x", "y"]), Item::Close, cmd(&["ls"])]
        );
    }

    #[test]
    fn command_substitution_is_one_word() {
        let cmd = |w: &[&str]| Item::Cmd(w.iter().map(|x| x.to_string()).collect());
        // the `)` of a pattern, parentheses inside quotes, nesting, arithmetic and `${…}` neither close nor open a substitution
        let sub = "$(case $y in (a) echo \"(\";; b) echo ')' $(echo \\() `echo \"(\"`;; esac)";
        assert_eq!(
            split_items(&format!("x={sub} $((1 + (2))) ${{z:-)}}; id")),
            vec![
                cmd(&[&format!("x={sub}"), "$((1 + (2)))", "${z:-)}"]),
                cmd(&["id"])
            ]
        );
        // a substitution without a closing runs to the end
        assert_eq!(
            split_items("echo $(case x in a) ls"),
            vec![cmd(&["echo", "$(case x in a) ls"])]
        );
        // process substitution is dropped
        assert_eq!(
            split_items("diff <(case $y in a) :;; esac) f; id"),
            vec![cmd(&["diff", "f"]), cmd(&["id"])]
        );
    }

    #[test]
    fn background_ampersand_is_an_item() {
        let cmd = |w: &[&str]| Item::Cmd(w.iter().map(|x| x.to_string()).collect());
        assert_eq!(
            split_items("a & b && c |& d &> f; e 2>&1 &"),
            vec![
                cmd(&["a"]),
                Item::Bg,
                cmd(&["b"]),
                cmd(&["c"]),
                cmd(&["d"]),
                cmd(&["e"]),
                Item::Bg,
            ]
        );
        assert_eq!(
            lead_bg_wait("x; ~/p/bnt wait --timeout 9 >/dev/null & y").as_deref(),
            Some("~/p/bnt wait --timeout 9")
        );
        assert_eq!(lead_bg_wait("bnt wait && bnt status &"), None);
    }

    #[test]
    fn lead_file_write_finds_output_redirections_to_files() {
        for (cmd, target) in [
            (
                "cat > \"$DIR/brief.md\" <<'EOF'\nhello\nEOF",
                "$DIR/brief.md",
            ),
            (
                "cat <<EOF > reports/q.md\nhello\nEOF\nbnt post question reports/q.md",
                "reports/q.md",
            ),
            ("echo a >> log.txt", "log.txt"),
            ("make &> build.log", "build.log"),
            ("echo a >| out", "out"),
            ("ls | tee x > y.txt", "y.txt"),
            ("true; echo a > b", "b"),
            ("true && echo a 2>/dev/null > c", "c"),
            ("(echo a > d)", "d"),
        ] {
            assert_eq!(lead_file_write(cmd).as_deref(), Some(target), "{cmd}");
        }
        for cmd in [
            "make 2>&1 | tail",
            "echo a >&2",
            "echo a >/dev/null",
            "ls 2>/dev/null",
            "bnt post question <<'EOF'\nhello\nEOF",
            "bnt status",
            "grep a < in.txt",
        ] {
            assert_eq!(lead_file_write(cmd), None, "{cmd}");
        }
    }

    #[test]
    fn shared_refs_except_own_branch() {
        let v = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let own = Some("banto/x--t");
        assert_eq!(shared_ref("branch", &v("-f banto/x--t main"), own), None);
        assert_eq!(
            shared_ref("branch", &v("-f main banto/x--t"), own).as_deref(),
            Some("main")
        );
        assert_eq!(
            shared_ref("update-ref", &v("refs/heads/banto/x--t HEAD"), own),
            None
        );
        assert!(shared_ref("update-ref", &v("refs/heads/banto/x--t HEAD"), None).is_some());
        assert!(shared_ref("branch", &v("-m banto/x--t other"), own).is_some());
        assert_eq!(fetch_refspec(&v("git@github.com:o/r.git main")), None);
        assert!(fetch_refspec(&v("--depth 1 origin main:main")).is_some());
        assert!(is_alias_key("Alias.x=push"));
    }

    #[test]
    fn git_reads_and_writes() {
        assert!(git_reads("branch", &[]));
        assert!(git_reads("branch", &["--show-current".into()]));
        assert!(!git_reads("branch", &["new".into()]));
        assert!(git_reads("tag", &["-l".into(), "v*".into()]));
        assert!(git_reads("branch", &["--points-at".into(), "HEAD".into()]));
        assert!(git_reads("tag", &["--points-at".into(), "HEAD".into()]));
        assert!(git_reads("config", &["user.name".into()]));
        assert!(!git_reads("config", &["user.name".into(), "x".into()]));
        assert!(!git_reads("stash", &[]));
        assert!(git_reads("worktree", &["list".into()]));
    }

    /// The range of a cd inside parentheses (a subshell), the `)` of a `case … esac` pattern inside parentheses, and the
    /// patterns and quoted parentheses inside `$(…)`. Pairs of allowed and stopped commands (out is outside the workspace,
    /// main is the repo).
    #[test]
    fn subshell_case_and_substitution_scope() {
        let (out, main) = ("/out", "/repo");
        let mut wrong = Vec::new();
        // cd_inside_a_subshell_does_not_leak
        for cmd in [
            format!("(cd {out} && ls); git commit -m m"),
            format!("(cd {main} && git status) && git commit -m m"),
            format!("( cd {main}; git log -1 ) ; git add -A && git commit -m m"),
            format!("((cd {main}) && (cd {out})); git commit -m m"),
            format!("echo $(cd {main} && pwd) && git commit -m m"),
            format!("(cd {main} && (cd src) && git log); git commit -m m"),
        ] {
            if let Some(r) = worker(&cmd, "/wt", "/wt") {
                wrong.push(format!("should pass: {cmd}\n  {r:?}"));
            }
        }
        for cmd in [
            format!("cd {main} && git commit -m m"),
            format!("(cd {main} && git commit -m m)"),
            format!("(cd src); cd {main} && git commit -m m"),
            format!("(cd {main} && (git status) && git commit -m m)"),
            format!("(cd src) && cd {main}; git reset --hard"),
        ] {
            if worker(&cmd, "/wt", "/wt").is_none() {
                wrong.push(format!("should stop: {cmd}"));
            }
        }
        // case_inside_a_subshell_does_not_close_it
        for cmd in [
            format!("(case \"$x\" in a) cd {out} ;; esac; ls); git commit -m m"),
            // an optional opening parenthesis before a pattern, a list with `|`, `*`
            format!("(case \"$x\" in (a) cd {out} ;; (b|c) cd {main};; esac); git commit -m m"),
            format!("(case $x in a|b) cd {main};; *) cd {out};; esac); git commit -m m"),
            // a nested case
            format!(
                "(case \"$x\" in a) case \"$y\" in b) cd {main};; esac; cd {out};; esac; ls); git commit -m m"
            ),
            format!(
                "(case $x in a) case $y in b) cd {main};; esac;; c) cd {out};; esac); git commit -m m"
            ),
            // a `)` or `esac` inside quotes ends neither the pattern nor the case
            format!(
                "(case \"$x\" in \"a)\") cd {out};; 'esac') cd {main};; esac); git commit -m m"
            ),
            // a case written over lines, the left-out `;;` of the last branch, `;&`
            format!(
                "(\ncase $x in\n  a)\n    cd {main}\n    ;&\n  b) cd {out}\nesac\n)\ngit commit -m m"
            ),
            // a case inside if
            format!("(if true; then case $x in a) cd {main};; esac; fi); git commit -m m"),
        ] {
            if let Some(r) = worker(&cmd, "/wt", "/wt") {
                wrong.push(format!("should pass: {cmd}\n  {r:?}"));
            }
        }
        for cmd in [
            // a cd outside the parentheses still stops as before
            format!("(case $x in a) ls;; esac); cd {main} && git commit -m m"),
            // a cd inside case still works after the case (case does not separate the working folder)
            format!("(case $x in a) cd {main};; esac; git commit -m m)"),
            format!("case $x in (a) cd {main};; esac; git commit -m m"),
            format!("(case $x in a) cd {main} && git commit -m m;; esac)"),
            format!("(case $x in 'esac') ls;; esac; cd {main}; git commit -m m)"),
            format!(
                "(case $x in a) (cd {out}); case $y in b) cd {main};; esac; git commit -m m;; esac)"
            ),
            // an esac after the `(` or `|` of a pattern is a pattern word and does not end the case
            format!("(cd {main}; case x in (esac) ls;; esac; git commit -m m)"),
            format!("(cd {main}; case x in a|esac) ls;; esac; git commit -m m)"),
            format!("(cd {main}; case x in (a) ls;; esac; git commit -m m)"),
            // a `)` inside quotes does not close the pattern (if it did, the cd would look as if it did not leak out of the
            // parentheses)
            format!("(case $x in \"a)\" | b) cd {main} && git reset --hard;; esac)"),
        ] {
            if worker(&cmd, "/wt", "/wt").is_none() {
                wrong.push(format!("should stop: {cmd}"));
            }
        }
        // command_substitution_range_with_case_and_quotes
        for cmd in [
            // pattern words inside a substitution (claude, hc) are not commands
            "x=$(case $y in a) echo a;; claude) echo b;; esac); git status".to_string(),
            "x=$(case $y in (a) :;; (claude|hc) echo b;; esac) && ls".to_string(),
            "echo \"$(case $y in a) :;; claude) echo b;; esac)\"".to_string(),
            "cat <(case $y in a) :;; claude) echo;; esac)".to_string(),
            // the `)` of an esac inside a substitution does not close the outer parenthesis (the cd does not leak out of it)
            format!("(x=$(case $y in a) :;; esac); cd {main}); git commit -m m"),
            format!("(x=$(case $y in a) :;; esac) && cd {out}; ls); git commit -m m"),
            // nested substitutions, arithmetic, parentheses inside quotes
            format!("(x=$(echo $(case $y in a) :;; esac) \")\"); cd {main}); git commit -m m"),
            format!("(x=$((1 + (2))); cd {main}); git commit -m m"),
            format!("(x=$(echo ')' \"(\" \\)); cd {main}); git commit -m m"),
            // a here document and the `)` of a comment inside a substitution
            format!("(x=$(cat <<'E'\n)\nE\n); cd {main}); git commit -m m"),
            format!("(x=$(echo a # )\n); cd {main}); git commit -m m"),
        ] {
            if let Some(r) = worker(&cmd, "/wt", "/wt") {
                wrong.push(format!("should pass: {cmd}\n  {r:?}"));
            }
        }
        for cmd in [
            // claude and hc run after a substitution are not missed
            "x=$(case $y in a) echo a;; esac); claude -p x".to_string(),
            "x=$(case $y in (a) echo \"(\";; esac); claude -p x".to_string(),
            "x=$(case $y in a) echo '(';; esac) claude -p x".to_string(),
            "x=$(echo \")\"); claude -p x".to_string(),
            "x=$(echo \"(\"); hc run x".to_string(),
            "x=$(echo '('); hc run x".to_string(),
            "x=$(echo \\(); claude -p x".to_string(),
            "echo \"$(case $y in a) echo \"(\";; esac)\"; claude -p x".to_string(),
            "x=$(echo $(echo \"(\") `echo \"(\"`); claude -p x".to_string(),
            "cat <(case $y in (a) echo \"(\";; esac); claude -p x".to_string(),
            // a cd after a substitution still works as before
            format!("x=$(case $y in a) :;; esac) && cd {main} && git commit -m m"),
            format!("(x=$(case $y in a) :;; esac); cd {main}; git commit -m m)"),
        ] {
            if worker(&cmd, "/wt", "/wt").is_none() {
                wrong.push(format!("should stop: {cmd}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
