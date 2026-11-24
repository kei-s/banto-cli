//! Starts claude in an hc terminal (start, reopen; worker and reviewer use it too).
//!
//! The start command gets `env BANTO_ROLE=… BANTO_JOB=… BANTO_TASK=… BANTO_BIND=<32 random hex digits>
//! CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=false` (workers and reviewers also `CLAUDE_CODE_PROMPT_CACHE_TTL=5m`),
//! `--plugin-dir <the root of bnt's plugin>` and the `--tools=…` of the role, and the terminal gets the labels
//! `banto.role`, `banto.job` and `banto.task`. claude is called by its absolute path.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config;
use crate::context::Role;
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::hc;
use crate::names::{self, BIN};

#[derive(Debug, Clone)]
pub struct Launch {
    /// the terminal name (the lead's name, `<short>-<task>`)
    pub term: String,
    pub role: Role,
    pub job: String,
    pub bind: String,
    pub cwd: PathBuf,
    pub model: String,
    /// the start text (claude's first input)
    pub prompt: String,
    pub add_dirs: Vec<PathBuf>,
    /// where it shows on the Herdr screen (without it, no labels: it does not show)
    pub herdr: Option<HerdrTab>,
    /// when the job may use MCP (`start --mcp`), `--strict-mcp-config` is not added
    pub mcp: bool,
    /// when the job may use the web (`start --web`), the web tools are added ([`LEAD_WEB_TOOLS`], [`WORKER_WEB_TOOLS`])
    pub web: bool,
    /// a job that makes things (`start --artifact`): only the lead gets [`LEAD_ARTIFACT_TOOLS`] and starts so that the
    /// Claude Docs connector is visible ([`claude_opts`]). No effect on workers, reviewers or judge conversations
    pub artifact: bool,
}

impl Launch {
    /// What [`crate::workers::wait_started`] needs to look for the SessionStart binding of this launch
    pub fn boot(&self) -> crate::workers::Boot<'_> {
        crate::workers::Boot {
            job: &self.job,
            role: self.role.kind(),
            term: &self.term,
            bind: &self.bind,
        }
    }
}

/// Where it goes on the Herdr screen (the terminal gets the labels `herdr.space` and `herdr.tab`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HerdrTab {
    pub space: String,
    pub tab: String,
    /// the tab name after the start (the lead's name for a lead; the workers tab `<lead name>-workers` for workers and
    /// reviewers)
    pub rename: Option<String>,
}

/// Tools removed from the claude of leads, workers and reviewers. No role uses them, and they take most of the fixed cost
/// of the context (System tools). Agent, Read, Bash, Edit and Write are not removed.
///
/// Skill: the skills list and the Skill tool's definition add about 7.5k to the first reply's input (measured 34,147 →
/// 26,656). Roles do not use skills. /context and /clear stay without it (`--disable-slash-commands` would remove them
/// too, so it is not used). The banto's start does not go through here.
pub const DISALLOWED_TOOLS: &[&str] = &[
    "Artifact",
    "Workflow",
    "AskUserQuestion",
    "ScheduleWakeup",
    "SendFeedback",
    "ListAgents",
    "Skill",
];
/// The claude argument that removes tools (variadic; the values are joined with commas after `=` in the same argument).
pub const DISALLOWED_TOOLS_OPT: &str = "--disallowedTools";
/// The claude argument that limits MCP config to `--mcp-config` (none is passed, so no MCP tools are visible).
pub const STRICT_MCP_OPT: &str = "--strict-mcp-config";

/// The `--disallowedTools` value that removes all MCP tools. The MCP tools of plugins stay even with
/// `--strict-mcp-config`, so this is added too when the job does not allow MCP.
pub const MCP_TOOLS_GLOB: &str = "mcp__*";

/// `--disallowedTools=Artifact,Workflow,…` (one argument). With `=`, claude (commander) does not start reading variadic
/// values, so it does not take a following `--add-dir` or argument as a tool name. With `mcp` false (the job does not
/// allow MCP), [`MCP_TOOLS_GLOB`] is added. With `artifact` (the lead of an `--artifact` job), [`LEAD_ARTIFACT_TOOLS`]
/// are not removed and [`MCP_TOOLS_GLOB`] is not added either (deny wins over allow, so no hole for Claude Docs alone can
/// be made in `mcp__*`; the pre-tool hook stops MCP other than Docs).
pub fn disallowed_tools_arg(mcp: bool, artifact: bool) -> String {
    let mut t: Vec<&str> = DISALLOWED_TOOLS
        .iter()
        .copied()
        .filter(|x| !(artifact && LEAD_ARTIFACT_TOOLS.contains(x)))
        .collect();
    if !mcp && !artifact {
        t.push(MCP_TOOLS_GLOB);
    }
    format!("{DISALLOWED_TOOLS_OPT}={}", t.join(","))
}

/// The prefix of the tool names of Claude Docs (the claude.ai MCP).
pub const CLAUDE_DOCS_TOOL_PREFIX: &str = "mcp__claude_ai_Claude_Docs__";
/// The Claude Docs tools the banto may use (reading only: it reads Docs URLs the user pasted; export also reads). Docs
/// tools not here (unknown ones too) are denied to the banto by the pre-tool hook.
pub const CLAUDE_DOCS_READ_TOOLS: &[&str] = &["read", "query", "guide", "search", "export"];
/// The tools removed from the SDK host's claude so that the banto makes no artifacts (Artifact and the Claude Docs
/// writes).
pub const BANTO_DISALLOWED_TOOLS: &[&str] = &[
    "Artifact",
    "mcp__claude_ai_Claude_Docs__create",
    "mcp__claude_ai_Claude_Docs__update",
    "mcp__claude_ai_Claude_Docs__delete",
    "mcp__claude_ai_Claude_Docs__batch",
];

/// The banto's `--disallowedTools=Artifact,mcp__claude_ai_Claude_Docs__create,…` (one argument; `=` for the same reason
/// as [`disallowed_tools_arg`]).
pub fn banto_disallowed_tools_arg() -> String {
    format!(
        "{DISALLOWED_TOOLS_OPT}={}",
        BANTO_DISALLOWED_TOOLS.join(",")
    )
}

/// The banto's built-in tools (an allowlist; an SDK banto also gets it as `--tools`). The pre-tool hook denies the banto
/// built-in tools not here. Skill, Artifact, Workflow, NotebookEdit and the like are not in it. EndConversation cannot be
/// removed with `--tools`, so it is in the list too.
pub const BANTO_TOOLS: &[&str] = &[
    "Bash",
    "Read",
    "Edit",
    "Write",
    // reading only (so that a subagent's research does not stop)
    "Glob",
    "Grep",
    "AskUserQuestion",
    "Agent",
    "ToolSearch",
    "WebSearch",
    "WebFetch",
    "Monitor",
    "TaskStop",
    "EndConversation",
];
/// The banto's tools whose target (`file_path`) is limited to the roots it may write.
pub const BANTO_WRITE_TOOLS: &[&str] = &["Edit", "Write"];
/// The prefix of the AWS MCP tool names.
pub const AWS_MCP_TOOL_PREFIX: &str = "mcp__aws-mcp__aws___";
/// The AWS MCP tools the banto may use (reading only; not run_script).
pub const AWS_MCP_READ_TOOLS: &[&str] = &[
    "search_documentation",
    "read_documentation",
    "retrieve_skill",
    "list_regions",
    "get_regional_availability",
];

/// The banto's `--tools=Bash,Read,…` (one argument; `=` for the same reason as [`disallowed_tools_arg`]).
pub fn banto_tools_arg() -> String {
    format!("{TOOLS_OPT}={}", BANTO_TOOLS.join(","))
}

/// Whether the banto may use the tool ([`BANTO_TOOLS`], and for MCP only the reading tools of Claude Docs and AWS MCP, by
/// the exact name).
pub fn banto_may_use(tool: &str) -> bool {
    BANTO_TOOLS.contains(&tool)
        || tool
            .strip_prefix(CLAUDE_DOCS_TOOL_PREFIX)
            .is_some_and(|op| CLAUDE_DOCS_READ_TOOLS.contains(&op))
        || tool
            .strip_prefix(AWS_MCP_TOOL_PREFIX)
            .is_some_and(|op| AWS_MCP_READ_TOOLS.contains(&op))
}

/// The claude argument that limits the tools (the values are joined with commas after `=` in the same argument). Tools
/// not in the list (Agent, ToolSearch, deferred tools) lose their definitions too, which lowers the fixed cost of the
/// first turn.
pub const TOOLS_OPT: &str = "--tools";
/// The lead's tools. The lead does not use Agent (it waits with run_in_background of Bash).
pub const CORE_TOOLS: &[&str] = &["Bash", "Read", "Edit", "Write"];
/// The tools of workers and reviewers ([`CORE_TOOLS`] plus WebSearch for research).
pub const WORKER_TOOLS: &[&str] = &["Bash", "Read", "Edit", "Write", "WebSearch"];
/// The claude argument that moves the dynamic sections (cwd, git status, …) from the system prompt to the first user
/// text. Workers and reviewers each have another cwd per worktree, so this lets the roles share the cached prefix.
pub const EXCLUDE_DYNAMIC_OPT: &str = "--exclude-dynamic-system-prompt-sections";

/// The tools added to the lead of a job that allows the web (`start --web`). Agent does not come back: the lead can use
/// WebFetch directly, Agent has a large fixed cost, and the lead's waits need only Bash.
pub const LEAD_WEB_TOOLS: &[&str] = &["WebSearch", "WebFetch"];
/// The tools added to workers and reviewers of a job that allows the web (WebSearch is in [`WORKER_TOOLS`]).
pub const WORKER_WEB_TOOLS: &[&str] = &["WebFetch"];

/// The tools added to the lead of a job that makes things (`start --artifact`): Artifact and its family (reading the
/// 2.1.330 release showed ArtifactComments, ArtifactData and ArtifactCheck split off from Artifact's operations).
pub const LEAD_ARTIFACT_TOOLS: &[&str] = &[
    "Artifact",
    "ArtifactComments",
    "ArtifactData",
    "ArtifactCheck",
];

/// Whether it is the lead of a job that makes things (`--artifact` works only for the lead).
pub fn lead_artifact(l: &Launch) -> bool {
    l.artifact && matches!(l.role, Role::Lead)
}

/// The tools per role and web permission (only for the roles that `hc_run_args` starts; the banto and the UI do not go
/// through here).
pub fn role_tools(role: &Role, web: bool) -> Option<Vec<&'static str>> {
    let (base, extra) = match role {
        Role::Lead => (CORE_TOOLS, LEAD_WEB_TOOLS),
        Role::Worker(_) | Role::Reviewer(_) => (WORKER_TOOLS, WORKER_WEB_TOOLS),
        Role::Banto | Role::Ui => return None,
    };
    let mut t = base.to_vec();
    if web {
        t.extend(extra.iter().filter(|x| !base.contains(x)));
    }
    Some(t)
}

/// Whether the role has short conversations (workers, reviewers): the cache is written for 5 minutes and the dynamic
/// sections are left out (a lead has long conversations, so it stays at 1 hour).
fn short_lived(role: &Role) -> bool {
    matches!(role, Role::Worker(_) | Role::Reviewer(_))
}

/// The default wait for the tab to show in `herdr-app ls` (`BANTO_HERDR_TAB_WAIT_MS`).
pub const HERDR_TAB_WAIT_MS: u64 = 10_000;
/// The longest interval of the wait.
const HERDR_TAB_POLL_MS: u64 = 1_000;
/// The limit of one herdr-app call.
const HERDR_APP_TIMEOUT: Duration = Duration::from_secs(3);

/// Reads herdr.space and herdr.tab from the terminal's labels (`hc get <t> --json`); (None, None) when it cannot.
fn herdr_labels_of(hc_path: &Path, term: &str) -> (Option<String>, Option<String>) {
    let Ok(c) = hc::get_json(hc_path, term) else {
        return (None, None);
    };
    if c.code != Some(0) {
        return (None, None);
    }
    let Some(v) = c.json() else {
        return (None, None);
    };
    let get = |k: &str| {
        v.get("labels")
            .and_then(|l| l.get(k))
            .and_then(|x| x.as_str())
            .filter(|x| !x.is_empty())
            .map(str::to_string)
    };
    (get(names::HERDR_SPACE_LABEL), get(names::HERDR_TAB_LABEL))
}

/// Where a lead goes: a new tab named after the lead (`tbbanto-<lead name>-<epoch seconds>`) in the herdr.space of the
/// banto's terminal that called it (`HC_TERMINAL_ID`, else the banto in the ledger). None when the space is not known
/// (it only does not show).
pub fn lead_herdr(
    env: &Env,
    hc_path: &Path,
    banto_term: Option<&str>,
    short: &str,
) -> Option<HerdrTab> {
    let me = env.get(crate::env::HC_TERMINAL_VAR).or(banto_term)?;
    let space = herdr_labels_of(hc_path, me).0?;
    let secs = crate::timefmt::now_ms() / 1000;
    Some(HerdrTab {
        space,
        tab: format!("{}{short}-{secs}", names::HERDR_TAB_PREFIX),
        rename: Some(short.to_string()),
    })
}

/// Where an SDK banto goes: a new tab named after the terminal (`tbbanto-<terminal name>`, named
/// [`names::BANTO_TAB_NAME`]) in the herdr.space of the current banto's terminal in the ledger (only when that cannot be
/// read, no terminal or no labels, the space of `HC_TERMINAL_ID`, the terminal that ran it). None when neither is known
/// (it only does not show).
pub fn banto_herdr(
    env: &Env,
    hc_path: &Path,
    banto_term: Option<&str>,
    term: &str,
) -> Option<HerdrTab> {
    let space = [banto_term, env.get(crate::env::HC_TERMINAL_VAR)]
        .into_iter()
        .flatten()
        .find_map(|t| herdr_labels_of(hc_path, t).0)?;
    Some(HerdrTab {
        space,
        tab: format!("{}{term}", names::HERDR_TAB_PREFIX),
        rename: Some(names::BANTO_TAB_NAME.to_string()),
    })
}

/// Names the tab after the start (only with rename; the same as after [`launch`]).
pub fn rename_herdr_tab(env: &Env, h: &HerdrTab) {
    if let Some(name) = &h.rename {
        rename_tab(env, &h.tab, name);
    }
}

/// Where workers and reviewers go: the workers tab in the lead's space (`<lead's tab>-workers`, named `<lead
/// name>-workers`; one per job; only when the lead has both space and tab). It is apart from the lead's tab because
/// Herdr's tab.close ends every terminal in the tab whatever their parents, so closing the lead's tab would take the
/// workers with it.
pub fn worker_herdr(hc_path: &Path, lead_term: &str) -> Option<HerdrTab> {
    match herdr_labels_of(hc_path, lead_term) {
        (Some(space), Some(tab)) => Some(HerdrTab {
            space,
            tab: format!("{tab}{}", names::HERDR_WORKERS_TAB_SUFFIX),
            rename: Some(format!("{lead_term}{}", names::HERDR_WORKERS_TAB_SUFFIX)),
        }),
        _ => None,
    }
}

/// The absolute path of herdr-app (`BANTO_HERDR_APP_BIN`, else herdr-app on PATH); None when there is none.
fn herdr_app_bin(env: &Env) -> Option<PathBuf> {
    if let Some(p) = env.banto("HERDR_APP_BIN") {
        let p = PathBuf::from(p);
        return (p.is_absolute() && p.is_file()).then_some(p);
    }
    std::env::split_paths(env.get("PATH")?)
        .map(|d| d.join(names::HERDR_APP))
        .find(|p| p.is_absolute() && p.is_file())
}

/// Whether the JSON of `herdr-app ls` has the tab ID.
fn ls_has_tab(stdout: &str, tab: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(stdout.trim()) else {
        return false;
    };
    v.get("spaces")
        .and_then(|s| s.as_array())
        .into_iter()
        .flatten()
        .filter_map(|sp| sp.get("tabs").and_then(|t| t.as_array()))
        .flatten()
        .any(|t| t.get("id").and_then(|i| i.as_str()) == Some(tab))
}

/// Waits until the tab shows in `herdr-app ls`, then names it. No herdr-app, a failure or a timeout: it goes on quietly.
fn rename_tab(env: &Env, tab: &str, name: &str) {
    let Some(app) = herdr_app_bin(env) else {
        return;
    };
    let wait = Duration::from_millis(
        env.banto("HERDR_TAB_WAIT_MS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(HERDR_TAB_WAIT_MS),
    );
    let poll = Duration::from_millis(HERDR_TAB_POLL_MS).min(wait.max(Duration::from_millis(1)));
    let start = Instant::now();
    loop {
        if let Ok(c) = hc::call(&app, &["ls"], HERDR_APP_TIMEOUT)
            && c.code == Some(0)
            && ls_has_tab(&c.stdout, tab)
        {
            let _ = hc::call(
                &app,
                &["do", "tab.rename", "--id", tab, "--name", name],
                HERDR_APP_TIMEOUT,
            );
            return;
        }
        if start.elapsed() + poll > wait {
            return;
        }
        std::thread::sleep(poll);
    }
}

/// A bind (32 random hex digits), read from /dev/urandom (no new dependency).
pub fn new_bind() -> Res<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// The job's workspace (`<root>/jobs/<job>`).
pub fn job_dir(root: &Path, name: &str) -> PathBuf {
    root.join(names::JOBS_DIR).join(name)
}

/// Makes the briefs and reports of the workspace.
pub fn make_job_dir(root: &Path, name: &str) -> Res<PathBuf> {
    let d = job_dir(root, name);
    std::fs::create_dir_all(d.join(names::BRIEFS_DIR))?;
    std::fs::create_dir_all(d.join("reports"))?;
    Ok(d)
}

/// The absolute path of claude (`BANTO_CLAUDE_BIN`, else claude on PATH, else `$HOME/.local/bin/claude`); exit 13 when
/// there is none.
pub fn claude_bin(env: &Env) -> Res<PathBuf> {
    if let Some(p) = env.banto("CLAUDE_BIN") {
        let p = PathBuf::from(p);
        if !p.is_absolute() {
            return Err(Fail::usage(
                format!("{} is not an absolute path", names::env_var("CLAUDE_BIN")),
                format!("put an absolute path in {}", names::env_var("CLAUDE_BIN")),
            ));
        }
        if p.is_file() {
            return Ok(p);
        }
    } else {
        if let Some(path) = env.get("PATH")
            && let Some(p) = std::env::split_paths(path)
                .map(|d| d.join("claude"))
                .find(|p| p.is_absolute() && p.is_file())
        {
            return Ok(p);
        }
        let p = env.home()?.join(names::CLAUDE_BIN_REL);
        if p.is_file() {
            return Ok(p);
        }
    }
    Err(Fail::new(
        Code::External,
        "claude not found",
        format!(
            "install claude (on PATH or at $HOME/{}). For tests, put a fake in {}",
            names::CLAUDE_BIN_REL,
            names::env_var("CLAUDE_BIN")
        ),
    ))
}

pub fn hc_run_args(env: &Env, l: &Launch, claude: &Path) -> Res<Vec<String>> {
    let mut a = hc_run_head(env, l);
    a.extend([claude.display().to_string(), l.prompt.clone()]);
    a.extend(claude_opts(env, l)?);
    Ok(a)
}

/// The `hc run` arguments before claude (the terminal name, cwd, labels, `--`, the start shell, `env` and the role's
/// variables). A lead started in an SDK host ([`crate::sdk::launch_lead_host`]) uses the same.
pub fn hc_run_head(env: &Env, l: &Launch) -> Vec<String> {
    let mut labels: Vec<(String, String)> = vec![
        (names::label("role"), l.role.kind().to_string()),
        (names::label("job"), l.job.clone()),
    ];
    if let Some(t) = l.role.task() {
        labels.push((names::label("task"), t.to_string()));
    }
    if let Some(h) = &l.herdr {
        labels.push((names::HERDR_SPACE_LABEL.to_string(), h.space.clone()));
        labels.push((names::HERDR_TAB_LABEL.to_string(), h.tab.clone()));
    }
    let mut a = hc::run_args(&l.term, &l.cwd, &labels, crate::shell::launch_head(env));
    a.extend([
        "env".into(),
        format!("{}={}", names::env_var("ROLE"), l.role.kind()),
        format!("{}={}", names::env_var("JOB"), l.job),
        // a lead has no task: set it empty, clearing the value inherited from the parent
        format!(
            "{}={}",
            names::env_var("TASK"),
            l.role.task().unwrap_or_default()
        ),
        format!("{}={}", names::env_var("BIND"), l.bind),
    ]);
    // the overrides of the root and hc (tests, development) go to the child too, so that it sees the same ledger
    for k in [names::ROOT, "HC_BIN"] {
        if let Some(v) = env.banto(k) {
            a.push(format!("{}={v}", names::env_var(k)));
        }
    }
    // always pass the parent's result for the personal config (a path or none): another hc terminal does not inherit the
    // parent's XDG_CONFIG_HOME or BANTO_CONFIG
    a.push(format!(
        "{}={}",
        names::env_var(names::CONFIG),
        config::value_for_child(env)
    ));
    // turn off cargo's incremental builds (nothing piles up in the worktree's target)
    if let Some(v) = config::cargo_incremental_for_child_in(env, &l.cwd) {
        a.push(format!("{}={v}", names::CARGO_INCREMENTAL_VAR));
    }
    // stop the faint suggestions in the input box: hc read cannot tell them from a person's text, and they would mix with
    // the delivery signal. Passed by an environment variable, so that neither the user's settings.json nor the plugin's
    // hooks.json changes
    a.push(names::CLAUDE_NO_PROMPT_SUGGESTION.into());
    // stop the built-in nudge (silent_turn_reminder): it conflicts with the [output] rule of not writing narration
    a.push(silent_turn_reminder_env(env));
    // roles with short conversations write the cache for 5 minutes (a 1-hour write costs twice as much)
    if short_lived(&l.role) {
        a.push(names::CLAUDE_PROMPT_CACHE_TTL_5M.into());
    }
    a
}

/// The `K=V` for the `env` of every claude that bnt starts (role terminals, SDK hosts) that stops the built-in nudge
/// (silent_turn_reminder). An hc terminal does not inherit the parent's environment, so a value the caller gives is
/// passed (the user's explicit value wins); otherwise the value that stops it.
pub fn silent_turn_reminder_env(env: &Env) -> String {
    let v = env
        .get(names::CLAUDE_SILENT_TURN_REMINDER_VAR)
        .unwrap_or(names::CLAUDE_SILENT_TURN_REMINDER_OFF);
    format!("{}={v}", names::CLAUDE_SILENT_TURN_REMINDER_VAR)
}

/// The claude arguments after the start text: model, permissions, hooks, the tool limits, MCP, extra folders. A lead
/// started in an SDK host passes the same to the claude after the host's `--`.
pub fn claude_opts(env: &Env, l: &Launch) -> Res<Vec<String>> {
    let home = env.home()?;
    let mut a: Vec<String> = Vec::new();
    a.extend([
        "--model".into(),
        l.model.clone(),
        names::CLAUDE_PERMISSION_MODE_ARG.into(),
        names::CLAUDE_PERMISSION_MODE_AUTO.into(),
        // bnt's hooks come with the plugin (a plugin with the same name installed in user scope is hidden, so the hooks do not
        // run twice)
        names::CLAUDE_PLUGIN_DIR_ARG.into(),
        home.join(names::PLUGIN_DIR_REL).display().to_string(),
    ]);
    // Limit the tools per role and remove the unused tools and MCP. The list is one argument with `=`, so that variadic
    // reading does not take the following --add-dir; the first prompt goes before it. The user's settings and the default
    // system prompt are read (no --setting-sources or --system-prompt). The lead of an `--artifact` job gets Artifact, and
    // `--strict-mcp-config` and `mcp__*` are left out so that Claude Docs (the claude.ai connector) is visible (strict would
    // not read the claude.ai connector either; the pre-tool hook stops MCP other than Docs).
    let artifact = lead_artifact(l);
    if let Some(mut t) = role_tools(&l.role, l.web) {
        if artifact {
            t.extend(LEAD_ARTIFACT_TOOLS);
        }
        a.push(format!("{TOOLS_OPT}={}", t.join(",")));
    }
    a.push(disallowed_tools_arg(l.mcp, artifact));
    if short_lived(&l.role) {
        a.push(EXCLUDE_DYNAMIC_OPT.into());
    }
    // remove MCP unless the job allows it (only a `start --mcp` job keeps the user's MCP config)
    if !l.mcp && !artifact {
        a.push(STRICT_MCP_OPT.into());
    }
    for d in &l.add_dirs {
        a.push("--add-dir".into());
        a.push(d.display().to_string());
    }
    Ok(a)
}

/// Starts it (`hc run --bg`); a failure is exit 13.
pub fn launch(env: &Env, hc_path: &Path, l: &Launch) -> Res<()> {
    let claude = claude_bin(env)?;
    let args = hc_run_args(env, l, &claude)?;
    hc::run_bg(hc_path, &args)
        .map(|_| {
            if let Some(HerdrTab {
                tab,
                rename: Some(name),
                ..
            }) = &l.herdr
            {
                rename_tab(env, tab, name);
            }
        })
        .map_err(|f| {
            Fail::new(
                f.code,
                format!(
                    "cannot launch the {} terminal {}: {}",
                    l.role.label(),
                    l.term,
                    f.msg
                ),
                format!(
                    "it is written in the ledger. Check Herdr, then relaunch with {BIN} reopen {}",
                    l.job
                ),
            )
        })
}

/// The output rule in the start text of leads, workers and reviewers ([`Config::output_rule`]; empty when `[output]
/// narration` is true). By default they write nothing for the screen: the user rarely looks at the screens of leads and
/// workers, and prose costs output. To check something, the banto answers with a message or `show`. Then the line of the
/// user-facing language ([`config::Config::user_lang_rule`]; always there, whatever narration is).
pub fn quiet_rule(env: &Env) -> String {
    let cfg = config::Config::load(env);
    let lang = cfg.user_lang_rule(env);
    match cfg.output_rule(env) {
        Some(r) => format!("{r} {lang}"),
        None => lang,
    }
}

/// The lead's start text (it gives no path of the state folder; the guides and bnt are absolute paths).
pub fn lead_prompt(env: &Env, extra: &str) -> Res<String> {
    let home = env.home()?;
    let doc = home.join(names::DOCS_DIR_REL).join(names::LEAD_DOC);
    let bin = home.join(names::BIN_LINK_REL);
    let mut s = format!(
        "You are the {BIN} lead. Read {}, read the request with {} inbox, and go on. {}",
        doc.display(),
        bin.display(),
        quiet_rule(env)
    );
    if !extra.is_empty() {
        s.push(' ');
        s.push_str(extra);
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The start shell: with the production conditions (no BANTO_SHELL or config, SHELL=/bin/zsh) the same argv as now.
    /// fish cannot read `"$@"; exec "$0" -li`, so /bin/sh; BANTO_SHELL wins over SHELL.
    #[test]
    fn launch_shell_follows_banto_shell_then_login_shell() {
        let l = Launch {
            term: "r-t".into(),
            role: Role::Worker("t".into()),
            job: "r".into(),
            bind: "b".into(),
            cwd: PathBuf::from("/w"),
            model: "opus".into(),
            prompt: "p".into(),
            add_dirs: vec![],
            herdr: None,
            mcp: false,
            web: false,
            artifact: false,
        };
        let head = |pairs: &[(&str, &str)]| {
            let mut v = vec![
                ("HOME".to_string(), "/h".to_string()),
                (
                    names::env_var(names::CONFIG),
                    names::CONFIG_NONE.to_string(),
                ),
            ];
            v.extend(pairs.iter().map(|(k, x)| (k.to_string(), x.to_string())));
            let a = hc_run_args(&Env::from_pairs(v), &l, Path::new("/bin/claude")).unwrap();
            let i = a.iter().position(|x| x == "--").unwrap();
            a[i + 1..i + 6].to_vec()
        };
        let want = |sh: &str| {
            vec![
                sh.to_string(),
                "-lic".to_string(),
                r#""$@"; exec "$0" -li"#.to_string(),
                sh.to_string(),
                "env".to_string(),
            ]
        };
        assert_eq!(head(&[("SHELL", "/bin/zsh")]), want("/bin/zsh"));
        assert_eq!(head(&[("SHELL", "/usr/bin/fish")]), want("/bin/sh"));
        assert_eq!(
            head(&[
                ("SHELL", "/bin/zsh"),
                (names::env_var("SHELL").as_str(), "/bin/bash")
            ]),
            want("/bin/bash")
        );
    }

    /// A worker gets its tools narrowed to five and MCP tools removed, and keeps the user's settings and the default system
    /// prompt.
    #[test]
    fn worker_args_narrow_tools_but_keep_user_settings() {
        let env = Env::from_pairs([
            ("HOME".to_string(), "/h"),
            (names::env_var(names::CONFIG), names::CONFIG_NONE),
        ]);
        let l = Launch {
            term: "r-t".into(),
            role: Role::Worker("t".into()),
            job: "r".into(),
            bind: "b".into(),
            cwd: PathBuf::from("/w"),
            model: "opus".into(),
            prompt: "p".into(),
            add_dirs: vec![PathBuf::from("/d")],
            herdr: None,
            mcp: false,
            web: false,
            artifact: false,
        };
        let a = hc_run_args(&env, &l, Path::new("/bin/claude")).unwrap();
        let i = a.iter().position(|x| x == "/bin/claude").unwrap();
        let c = &a[i..];
        assert!(
            c.iter()
                .any(|x| x == "--tools=Bash,Read,Edit,Write,WebSearch"),
            "{c:?}"
        );
        let deny: Vec<&str> = c
            .iter()
            .find_map(|x| x.strip_prefix("--disallowedTools="))
            .expect("no --disallowedTools=")
            .split(',')
            .collect();
        assert!(deny.contains(&"mcp__*"), "{deny:?}");
        assert!(
            !c.iter()
                .any(|x| x.starts_with("--setting-sources") || x.starts_with("--system-prompt")),
            "{c:?}"
        );
    }
}
