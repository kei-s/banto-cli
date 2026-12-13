//! The agent boundary: everything that depends on which coding agent runs the roles goes through here. Each function
//! takes the [`AgentKind`] and matches on it (no catch-all arm), so adding a kind makes the compiler ask for a decision
//! at every place that depends on the agent. Claude Code ([`claude`]) and the Codex CLI ([`codex`]) are supported; what
//! one has and the other has not is [`caps`].
//!
//! Two sources of the kind: what `bnt` starts (bin, arguments, environment, plugin and settings) uses the kind of the
//! config (`[agent] kind`); what reads the agent's own traces (the environment of its hooks and Bash, a hook input) uses
//! [`running`], from `BANTO_AGENT` that bnt sets in each role terminal; what reads only the banto's uses [`BANTO`].

pub mod claude;
pub mod codex;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::Value;

use crate::context::Role;
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::launch::Launch;
use crate::names;

crate::word::word_enum! {
    /// The coding agent that runs the roles (`[agent] kind`).
    pub enum AgentKind {
        /// Claude Code (`claude`)
        Claude => "claude",
        /// the Codex CLI (`codex`)
        Codex => "codex",
    }
}

/// The kind when the config and the environment name none.
pub const DEFAULT: AgentKind = AgentKind::Claude;

/// Every kind. The match below has no catch-all arm, so a new kind does not compile until it is listed here too.
const KINDS: &[AgentKind] = &[AgentKind::Claude, AgentKind::Codex];
const _: () = match DEFAULT {
    AgentKind::Claude | AgentKind::Codex => (),
};

/// The words of every kind joined with `sep` (for the messages about a wrong `[agent] kind`).
pub fn kind_words(sep: &str) -> String {
    KINDS
        .iter()
        .map(|k| k.as_str())
        .collect::<Vec<_>>()
        .join(sep)
}

/// The kind of the agent session whose traces bnt reads (its hooks, the Bash of a role): `BANTO_AGENT`, which bnt sets in
/// each role terminal it starts. Without it (the banto, which the user starts, or an agent bnt did not start), or with a
/// word that is not a kind, Claude Code: a hook must not fail on its input.
pub fn running(env: &Env) -> AgentKind {
    env.banto(names::AGENT)
        .and_then(AgentKind::parse)
        .unwrap_or(BANTO)
}

/// The kind of the banto: Claude Code. The user starts the banto, and its asks, approval records and tools are Claude
/// Code's, so what reads only the banto's traces uses this.
pub const BANTO: AgentKind = AgentKind::Claude;

/// What a hook that answers `ask` does in the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskAnswer {
    /// the agent asks the person at the screen
    Ask,
    /// the agent does not support it and lets the tool through, so the hook answers deny instead
    DenyInstead,
}

/// What the hook does for a tool call that is approved ([`crate::pretool`]'s approval gate).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllowAnswer {
    /// the hook answers allow, so the agent asks nobody
    Allow,
    /// the agent does not support allow (it takes an unknown answer as a failed hook), so the hook gives no answer
    NoAnswer,
}

/// Where the agent can be started (`[launch] surface`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surfaces {
    /// an hc terminal and the agent's SDK host
    TermAndSdk,
    /// an hc terminal only (`surface = "sdk"` is exit 2; the banto does not run on it)
    TermOnly,
}

/// Whether the agent runs the hooks of bnt without the user's review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookTrust {
    /// they run once the plugin is in
    Always,
    /// it skips a hook the user has not trusted (and one whose definition changed since), without a word: bnt checks the
    /// trust before it starts a role and waits for the SessionStart mark
    Reviewed,
}

/// Whether bnt can tell from the agent's records that the MCP servers of a `start --mcp` job work (`bnt mcp check`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpJobs {
    /// it can: `--mcp` and `--artifact` jobs run on the agent
    Checked,
    /// it cannot: such jobs do not start on the agent (exit 13)
    Refused,
}

/// What the agent has that bnt depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub ask: AskAnswer,
    pub allow: AllowAnswer,
    pub surfaces: Surfaces,
    pub trust: HookTrust,
    pub mcp: McpJobs,
}

/// The capabilities of a kind.
pub fn caps(kind: AgentKind) -> Caps {
    match kind {
        AgentKind::Claude => Caps {
            ask: AskAnswer::Ask,
            allow: AllowAnswer::Allow,
            surfaces: Surfaces::TermAndSdk,
            trust: HookTrust::Always,
            mcp: McpJobs::Checked,
        },
        AgentKind::Codex => Caps {
            ask: AskAnswer::DenyInstead,
            allow: AllowAnswer::NoAnswer,
            surfaces: Surfaces::TermOnly,
            trust: HookTrust::Reviewed,
            mcp: McpJobs::Refused,
        },
    }
}

/// The fixed values of a kind: names, texts and lists that bnt only passes on ([`profile`]).
#[derive(Clone, Copy)]
pub struct Profile {
    /// the folder trust prompt
    pub trust_prompt: TrustPrompt,
    /// the banto home's files (None for a kind the banto does not run on, [`BANTO`])
    pub home_files: Option<HomeFiles>,
    /// the env suffix (after `BANTO_`) that names the agent's executable (an absolute path; tests put a fake there)
    pub bin_var: &'static str,
    /// the agent's own environment variables that a command bnt runs for the agent keeps (its settings folder)
    pub config_vars: &'static [&'static str],
    /// the plugin files, built into the binary (see [`crate::bundle`])
    pub plugin_files: &'static [crate::bundle::File],
    /// the hooks config inside the plugin root ([`PLUGIN_DIR_REL`]; its commands are `<bnt> hook <name>`)
    pub plugin_hooks_json: &'static str,
    /// the permission mode every agent bnt starts gets (shown in the start line of the SDK banto)
    pub auto_mode: &'static str,
    /// the argument before a session ID that makes the agent continue that saved session (None when bnt does not resume
    /// the kind's sessions: a dead role starts fresh)
    pub resume_arg: Option<&'static str>,
    /// the environment variable that holds the conversation's session ID in the agent's Bash (None when the agent puts
    /// none there: a role command then tells its session by the agent's pid, [`crate::context::resolve`])
    pub session_id_var: Option<&'static str>,
    /// the `app=` value of the status OSC that bnt writes for an agent that does not report itself
    pub osc_app: &'static str,
    /// the name of the agent's tool that asks the user with buttons
    pub ask_tool: &'static str,
    /// the tools whose permission prompt is a question to the user, not "may I run this?": bnt leaves it in the terminal
    pub question_tools: &'static [&'static str],
    /// the tags at the head of the system notices the agent puts into a user prompt
    pub system_notice_tags: &'static [&'static str],
    /// the `hc keys` key that clears the agent's input box
    pub clear_input_key: &'static str,
    /// the banto's built-in tools (an allowlist)
    pub banto_tools: &'static [&'static str],
    /// the banto's tools whose target (`file_path`) is limited to the roots it may write
    pub banto_write_tools: &'static [&'static str],
    /// the line an install prints when the agent's hooks changed: how to make the running sessions read them
    pub restart_line: &'static str,
    /// the last line of an install that moved bnt's place: the running sessions still have the old guides and hooks
    pub place_moved_line: &'static str,
    /// how a user runs a block of shell lines from the agent's prompt (one sentence, for the questions that carry one)
    pub run_by_hand_hint: &'static str,
}

/// The fixed values of a kind.
pub fn profile(kind: AgentKind) -> &'static Profile {
    match kind {
        AgentKind::Claude => &Profile {
            trust_prompt: claude::TRUST_PROMPT,
            home_files: Some(claude::HOME_FILES),
            bin_var: claude::BIN_VAR,
            config_vars: &[claude::CONFIG_DIR_VAR],
            plugin_files: claude::PLUGIN_FILES,
            plugin_hooks_json: claude::PLUGIN_HOOKS_JSON,
            auto_mode: claude::PERMISSION_MODE_AUTO,
            resume_arg: Some(claude::RESUME_ARG),
            session_id_var: Some(claude::SESSION_ID_VAR),
            osc_app: claude::OSC_STATUS_APP,
            ask_tool: claude::ASK_TOOL,
            question_tools: &[claude::ASK_TOOL, claude::PLAN_TOOL],
            system_notice_tags: claude::SYSTEM_NOTICE_TAGS,
            clear_input_key: claude::CLEAR_INPUT_KEY,
            banto_tools: claude::tools::BANTO_TOOLS,
            banto_write_tools: claude::tools::BANTO_WRITE_TOOLS,
            restart_line: claude::RESTART_LINE,
            place_moved_line: claude::PLACE_MOVED_LINE,
            run_by_hand_hint: claude::RUN_BY_HAND_HINT,
        },
        AgentKind::Codex => &Profile {
            trust_prompt: codex::TRUST_PROMPT,
            // the banto does not run on codex
            home_files: None,
            bin_var: codex::BIN_VAR,
            config_vars: &[codex::HOME_VAR],
            plugin_files: codex::PLUGIN_FILES,
            plugin_hooks_json: codex::PLUGIN_HOOKS_JSON,
            auto_mode: codex::APPROVAL,
            resume_arg: None,
            session_id_var: None,
            osc_app: codex::OSC_STATUS_APP,
            ask_tool: codex::ASK_TOOL,
            question_tools: &[codex::ASK_TOOL],
            system_notice_tags: &[],
            clear_input_key: codex::CLEAR_INPUT_KEY,
            banto_tools: &[],
            banto_write_tools: &[],
            restart_line: codex::RESTART_LINE,
            place_moved_line: codex::PLACE_MOVED_LINE,
            run_by_hand_hint: codex::RUN_BY_HAND_HINT,
        },
    }
}

/// The root of the plugin that carries the hooks of bnt, relative to `$HOME` (one plugin root carries the files of every
/// kind).
pub const PLUGIN_DIR_REL: &str = claude::PLUGIN_DIR_REL;

/// The folder trust prompt of a kind: a text on its screen and how to answer "trust".
#[derive(Debug, Clone, Copy)]
pub struct TrustPrompt {
    pub mark: &'static str,
    pub answer: TrustAnswer,
    /// A text the agent leaves on the screen when it quits at the prompt (the "no" choice), when known.
    pub quit_mark: Option<&'static str>,
    /// How a person trusts the folder by hand (said in the failure when the prompt could not be passed).
    pub by_hand: &'static str,
}

/// How the trust choice of a prompt is answered.
#[derive(Debug, Clone, Copy)]
pub enum TrustAnswer {
    /// The trust choice is under the cursor from the start: enter.
    Enter,
    /// The cursor starts on another choice: `down` while the screen does not show `selected` (the trust choice with the
    /// cursor mark), and enter only when it does. Never both in one send: an enter lost right after the prompt shows
    /// must not leave a second `down` to move the cursor off the trust choice.
    Select { selected: &'static str },
}

impl TrustAnswer {
    /// The keys to send for the screen `scr`.
    pub fn keys(self, scr: &str) -> &'static [&'static str] {
        match self {
            TrustAnswer::Enter => &["enter"],
            TrustAnswer::Select { selected } if scr.contains(selected) => &["enter"],
            TrustAnswer::Select { .. } => &["down"],
        }
    }
}

/// The files the agent reads by itself from the folder it starts in (the banto home writes `main`; bnt never writes
/// `local`, the user's own additions), and the line in `main` that brings in another file of the same folder.
#[derive(Debug, Clone, Copy)]
pub struct HomeFiles {
    pub main: &'static str,
    pub local: &'static str,
    /// The text before a file name that makes the agent load that file (`@banto.md`).
    pub import: &'static str,
}

/// What a start asks of the agent: the SDK host (an SDK lead or the SDK banto), and the user's MCP servers or the
/// artifact tools of a `start --mcp` or `--artifact` job.
#[derive(Debug, Clone, Copy, Default)]
pub struct JobUse {
    pub sdk: bool,
    pub mcp: bool,
    pub artifact: bool,
}

/// Stops a start the kind cannot run, before anything is written: the SDK host on a kind with only terminals is exit 2
/// (the same as a wrong surface), an `--mcp` or `--artifact` job on a kind whose MCP state bnt cannot read is exit 13.
pub fn may_run(kind: AgentKind, u: JobUse) -> Res<()> {
    let c = caps(kind);
    if u.sdk && c.surfaces == Surfaces::TermOnly {
        return Err(Fail::usage(
            format!("{kind} runs only in an hc terminal, not on the SDK host"),
            format!(
                "use --surface term (or [launch] {} = \"term\"), or run it on claude ([{}] {})",
                names::LAUNCH_KEY_SURFACE,
                names::AGENT_TABLE,
                names::AGENT_KEY_KIND
            ),
        ));
    }
    if (u.mcp || u.artifact) && c.mcp == McpJobs::Refused {
        return Err(Fail::new(
            Code::External,
            format!(
                "an {} job does not run on {kind} (bnt cannot read its MCP state)",
                if u.mcp { "--mcp" } else { "--artifact" }
            ),
            format!(
                "start the job without --mcp and --artifact, or run it on claude ({} claude)",
                names::env_var(names::AGENT_KIND)
            ),
        ));
    }
    Ok(())
}

/// What the input box on a role's screen holds ([`input_box`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputBox {
    /// no input box on the screen (not the agent's input screen: the trust prompt, a plain shell, …)
    Missing,
    /// the content of the input box (empty for an empty box; the faint example right after start is empty too)
    Text(String),
    /// the input box holds something that cannot be read as text (a shell mode, …); it holds the raw text
    Unreadable(String),
    /// the kind's screen is not read (codex): whether its input box is up is not known
    NotRead,
}

/// The MCP state of one server in a session ([`mcp_states`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpState {
    Ok,
    Failed(Option<String>),
    Pending,
}

/// The absolute path of an agent's executable: `BANTO_<var>` (an absolute path; exit 2 when it is not), else `exe` on
/// PATH, else `$HOME/<rel>`; exit 13 when there is none. Each kind calls it with its own names.
fn find_bin(env: &Env, var: &str, exe: &str, rel: &str) -> Res<PathBuf> {
    if let Some(p) = env.banto(var) {
        let p = PathBuf::from(p);
        if !p.is_absolute() {
            return Err(Fail::usage(
                format!("{} is not an absolute path", names::env_var(var)),
                format!("put an absolute path in {}", names::env_var(var)),
            ));
        }
        if p.is_file() {
            return Ok(p);
        }
    } else {
        if let Some(path) = env.get("PATH")
            && let Some(p) = std::env::split_paths(path)
                .map(|d| d.join(exe))
                .find(|p| p.is_absolute() && p.is_file())
        {
            return Ok(p);
        }
        let p = env.home()?.join(rel);
        if p.is_file() {
            return Ok(p);
        }
    }
    Err(Fail::new(
        Code::External,
        format!("{exe} not found"),
        format!(
            "install {exe} (on PATH or at $HOME/{rel}). For tests, put a fake in {}",
            names::env_var(var)
        ),
    ))
}

/// The pid of the agent that called the hook or the Bash: up from the parent, the first process that is not a shell.
/// Tests can replace it with `BANTO_DEV_CLAUDE_PID` (the name is kept for every kind), only with `BANTO_DEV=1`.
fn walk_caller_pid(env: &Env) -> Option<u32> {
    if env.dev_enabled()
        && let Some(p) = env.banto(claude::DEV_PID).and_then(|v| v.parse().ok())
    {
        return Some(p);
    }
    let mut pid = std::os::unix::process::parent_id();
    for _ in 0..8 {
        let o = crate::sys::tool("ps")?
            .args(["-o", "ppid=,comm=", "-p", &pid.to_string()])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let line = String::from_utf8_lossy(&o.stdout).trim().to_string();
        let (ppid, comm) = line.split_once(char::is_whitespace)?;
        let comm = comm.trim();
        let base = Path::new(comm)
            .file_name()
            .map(|n| n.to_string_lossy().trim_start_matches('-').to_string())
            .unwrap_or_default();
        if !crate::shell::NAMES.contains(&base.as_str()) {
            return Some(pid);
        }
        pid = ppid.trim().parse().ok()?;
    }
    None
}

/// The absolute path of the agent's executable; exit 13 when there is none.
pub fn bin(kind: AgentKind, env: &Env) -> Res<PathBuf> {
    match kind {
        AgentKind::Claude => claude::bin(env),
        AgentKind::Codex => codex::bin(env),
    }
}

/// The absolute path of the agent's executable for the SDK host (a lead on `surface = "sdk"` or the SDK banto): exit 2
/// for a kind with only terminals ([`may_run`]), exit 13 when there is none.
pub fn sdk_bin(kind: AgentKind, env: &Env) -> Res<PathBuf> {
    may_run(
        kind,
        JobUse {
            sdk: true,
            ..JobUse::default()
        },
    )?;
    bin(kind, env)
}

/// Before bnt starts a role: whether the agent's gate is alive. Claude Code runs the plugin hooks as they are; codex
/// needs the hooks feature, the user's trust of the bnt hooks and a login ([`codex::gate::ready`]), else exit 13 with what
/// is missing (nothing starts).
pub fn gate_ready(kind: AgentKind, env: &Env) -> Res<()> {
    match kind {
        AgentKind::Claude => Ok(()),
        AgentKind::Codex => codex::gate::ready(env),
    }
}

/// The env variables (`BANTO_<X>_BIN` and the agent's settings folder) of every kind, for a command bnt runs for the agents
/// (bnt self install runs `bnt hook install-plugin` with only these and HOME, PATH and LANG).
pub fn tool_vars() -> Vec<String> {
    KINDS
        .iter()
        .flat_map(|k| {
            std::iter::once(names::env_var(profile(*k).bin_var))
                .chain(profile(*k).config_vars.iter().map(|v| v.to_string()))
        })
        .collect()
}

/// The model of a role started on the kind, shown in the start line and kept in the ledger: Claude Code's from
/// `claude` (the brief's MODEL, `[models]` and the like), codex's from `[agent] codex_model`, else
/// [`codex::DEFAULT_MODEL`] (no `--model`: codex's own default).
pub fn role_model(kind: AgentKind, env: &Env, claude: impl FnOnce() -> String) -> String {
    match kind {
        AgentKind::Claude => claude(),
        AgentKind::Codex => codex::model(env),
    }
}

/// The plugin files of every kind, built into the binary (see [`crate::bundle`]).
pub fn plugin_files() -> impl Iterator<Item = &'static crate::bundle::File> {
    KINDS.iter().flat_map(|k| profile(*k).plugin_files)
}

/// The `K=V` items the `env` of a role terminal gets after the role's variables.
pub fn role_env(kind: AgentKind, env: &Env, role: &Role) -> Vec<String> {
    match kind {
        AgentKind::Claude => claude::role_env(env, role),
        AgentKind::Codex => codex::role_env(env),
    }
}

/// The `K=V` items the start environment of an SDK host gets.
pub fn host_env(kind: AgentKind, env: &Env) -> Vec<String> {
    match kind {
        AgentKind::Claude => vec![
            claude::silent_turn_reminder_env(env),
            claude::bg_shell_pressure_reap_env(env),
        ],
        AgentKind::Codex => codex::role_env(env),
    }
}

/// The agent's arguments after the start text of a role (model, permissions, hooks, tools, MCP, extra folders).
pub fn role_args(kind: AgentKind, env: &Env, l: &Launch) -> Res<Vec<String>> {
    match kind {
        AgentKind::Claude => claude::role_args(env, l),
        AgentKind::Codex => codex::role_args(l),
    }
}

/// The agent's arguments for the terminal banto that `bnt banto start` runs in the user's terminal.
pub fn terminal_banto_args(kind: AgentKind) -> Res<Vec<String>> {
    match kind {
        AgentKind::Claude => Ok(claude::terminal_banto_args()),
        AgentKind::Codex => codex::banto_args(),
    }
}

/// The warning `bnt banto register` prints when the terminal banto's agent misses a variable that `bnt banto start`
/// gives it.
pub fn terminal_banto_warning(kind: AgentKind, env: &Env) -> Option<String> {
    match kind {
        AgentKind::Claude => claude::terminal_banto_warning(env),
        AgentKind::Codex => None,
    }
}

/// The agent's arguments for the SDK banto (after the host's `--` and the agent's path).
pub fn banto_args(kind: AgentKind, env: &Env) -> Res<Vec<String>> {
    match kind {
        AgentKind::Claude => claude::banto_args(env),
        AgentKind::Codex => codex::banto_args(),
    }
}

/// When the banto's agent is not in the mode bnt starts it with, one sentence with the current mode and how to switch
/// (from a hook input).
pub fn banto_mode_warning(kind: AgentKind, input: &Value) -> Option<String> {
    match kind {
        AgentKind::Claude => claude::banto_mode_warning(input),
        AgentKind::Codex => None,
    }
}

/// The pid of the agent that called the hook or the Bash (walking up the parents).
pub fn caller_pid(kind: AgentKind, env: &Env) -> Option<u32> {
    match kind {
        AgentKind::Claude => claude::caller_pid(env),
        AgentKind::Codex => walk_caller_pid(env),
    }
}

/// The pid of the agent that the agent itself put in the hook's environment (None when it puts none).
pub fn env_pid(kind: AgentKind, env: &Env) -> Option<u32> {
    match kind {
        AgentKind::Claude => claude::env_pid(env),
        AgentKind::Codex => codex::env_pid(env),
    }
}

/// The session ID in the agent's Bash or hook environment (None when the agent puts none there or it is not set).
pub fn session_id(kind: AgentKind, env: &Env) -> Option<&str> {
    env.get(profile(kind).session_id_var?)
}

/// Whether `k` is the session ID variable of any kind (it is not passed to SETUP and VERIFY).
pub fn is_session_var(k: &str) -> bool {
    KINDS
        .iter()
        .any(|kind| profile(*kind).session_id_var == Some(k))
}

/// Reads the input box from the agent's screen (`hc read`).
pub fn input_box(kind: AgentKind, screen: &str) -> InputBox {
    match kind {
        AgentKind::Claude => claude::input_box_state(screen),
        AgentKind::Codex => codex::input_box(screen),
    }
}

/// What the agent's screen says about the permission prompt it shows ([`permission_screen`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionScreen {
    /// why the agent asks
    pub reason: Option<String>,
    /// how long until the agent denies by itself (None: no countdown)
    pub left: Option<std::time::Duration>,
}

/// Reads the permission prompt on the agent's screen (`hc read`). Nothing for a kind whose screen is not read.
pub fn permission_screen(kind: AgentKind, screen: &str) -> PermissionScreen {
    match kind {
        AgentKind::Claude => claude::permission_screen(screen),
        AgentKind::Codex => PermissionScreen::default(),
    }
}

/// Whether the agent's own frame is on the screen (for claude: a rule of its input box or its `⏵⏵` mode line); a kind
/// whose screen is not read has none.
pub fn shows_frame(kind: AgentKind, screen: &str) -> bool {
    match kind {
        AgentKind::Claude => claude::shows_frame(screen),
        AgentKind::Codex => false,
    }
}

/// The arguments that make the agent continue the saved session `sid` (empty when the kind has no resume form).
pub fn resume_args(kind: AgentKind, sid: &str) -> Vec<String> {
    profile(kind)
        .resume_arg
        .map(|a| vec![a.to_string(), sid.to_string()])
        .unwrap_or_default()
}

/// Whether bnt can continue the saved session `sid` of a role in `cwd`: the kind has a resume form and the session's
/// conversation record is in the folder of `cwd` (a resume from another folder can hang the agent, so only the same one).
pub fn can_resume(kind: AgentKind, env: &Env, cwd: &Path, sid: &str) -> bool {
    profile(kind).resume_arg.is_some()
        && cwd.is_dir()
        && projects_dir(kind, env)
            .ok()
            .and_then(|root| locate_transcript(kind, &root, cwd, Some(sid), 0))
            .is_some()
}

/// The root of the agent's conversation records.
pub fn projects_dir(kind: AgentKind, env: &Env) -> Res<PathBuf> {
    match kind {
        AgentKind::Claude => claude::projects_dir(env),
        AgentKind::Codex => codex::projects_dir(env),
    }
}

/// The conversation record of a session under `root` ([`projects_dir`]) for the work folder `cwd`: the record of `sid`
/// when it is known, otherwise the newest one changed after `since` (epoch ms).
pub fn locate_transcript(
    kind: AgentKind,
    root: &Path,
    cwd: &Path,
    sid: Option<&str>,
    since: i64,
) -> Option<PathBuf> {
    match kind {
        AgentKind::Claude => claude::transcript::locate(root, cwd, sid, since),
        AgentKind::Codex => codex::locate_transcript(root, cwd, sid, since),
    }
}

/// How long a cache write of a turn lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheTtl {
    FiveMinutes,
    OneHour,
}

/// One assistant turn of a conversation record with its token usage (epoch ms times).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageTurn {
    /// when the request of this turn was made (the last input before it)
    pub request_at: i64,
    /// when the answer was written
    pub at: i64,
    pub input: i64,
    pub cache_write: i64,
    pub cache_read: i64,
    /// the output tokens (the largest the record gives for this turn)
    pub output: i64,
    pub write_ttl: CacheTtl,
    /// the last tool call of this turn (Bash with the first two words of its command)
    pub last_tool: Option<String>,
}

/// The conversation record of session `sid` under `root` ([`projects_dir`]): in the folder of `cwd` when it is known,
/// else in any folder.
pub fn transcript_of_session(
    kind: AgentKind,
    root: &Path,
    cwd: Option<&Path>,
    sid: &str,
) -> Option<PathBuf> {
    match (kind, cwd) {
        (AgentKind::Claude, Some(c)) => claude::transcript::locate(root, c, Some(sid), 0)
            .or_else(|| claude::transcript::locate_session(root, sid)),
        (AgentKind::Claude, None) => claude::transcript::locate_session(root, sid),
        (AgentKind::Codex, c) => {
            codex::locate_transcript(root, c.unwrap_or(Path::new("")), Some(sid), 0)
        }
    }
}

/// The assistant turns with token usage in the text of a conversation record, in order (None when bnt cannot read the
/// usage of this kind).
pub fn usage_turns(kind: AgentKind, text: &str) -> Option<Vec<UsageTurn>> {
    match kind {
        AgentKind::Claude => Some(claude::transcript::usage_turns(text)),
        AgentKind::Codex => None,
    }
}

/// The last MCP state per server from the text of a conversation record (None when it has no MCP lines). `required`
/// are the server names the config asks for (they name the tools of a server).
pub fn mcp_states(
    kind: AgentKind,
    text: &str,
    required: &[String],
) -> Option<BTreeMap<String, McpState>> {
    match kind {
        AgentKind::Claude => claude::transcript::judge(text, required),
        AgentKind::Codex => None,
    }
}

/// The reason line in the MCP logs under `logs` ([`mcp_log_dir`]) why session `sid` cannot use `server`, if any.
pub fn mcp_log_reason(
    kind: AgentKind,
    logs: &Path,
    cwd: &Path,
    server: &str,
    sid: &str,
) -> Option<String> {
    match kind {
        AgentKind::Claude => claude::transcript::log_reason(logs, cwd, server, sid),
        AgentKind::Codex => None,
    }
}

/// The answers (question → chosen label) of the ask tool call `tool_use_id` in the conversation record `path`.
pub fn ask_answers_in_transcript(kind: AgentKind, path: &Path, tool_use_id: &str) -> Option<Value> {
    match kind {
        AgentKind::Claude => claude::transcript::ask_answers(path, tool_use_id),
        AgentKind::Codex => None,
    }
}

/// The root of the agent's MCP logs.
pub fn mcp_log_dir(kind: AgentKind, env: &Env) -> Res<PathBuf> {
    match kind {
        AgentKind::Claude => claude::mcp_log_dir(env),
        AgentKind::Codex => codex::projects_dir(env),
    }
}

/// The scratchpad roots of every kind (roots the banto and the workers of a scratch job may write). codex has no
/// scratchpad: its scratch roles write only under the job's reports/ and their own work folder.
pub fn scratch_roots() -> Vec<PathBuf> {
    KINDS
        .iter()
        .filter_map(|k| match k {
            AgentKind::Claude => Some(claude::scratch_root()),
            AgentKind::Codex => None,
        })
        .collect()
}

/// The agent's memory folders (a root the banto may write): the root under HOME and the pattern of the parts below it.
pub fn memory_root(kind: AgentKind, home: &Path) -> (PathBuf, &'static [&'static str]) {
    match kind {
        AgentKind::Claude => claude::memory_root(home),
        AgentKind::Codex => codex::memory_root(home),
    }
}

/// The kind of the child agent session a command (its head word and the words after it) launches, if any. Every kind
/// is looked for, whatever runs the command.
pub fn child_agent(head: &str, words: &[String]) -> Option<AgentKind> {
    KINDS.iter().copied().find(|k| match k {
        AgentKind::Claude => claude::launches_child(head, words),
        AgentKind::Codex => codex::launches_child(head, words),
    })
}

/// The paths a tool call writes, when the tool is a file write tool of any kind (Claude Code's Edit and Write, Codex's
/// apply_patch); None for other tools. Every kind is looked for, whatever runs the hook, so an input of either form is
/// checked.
pub fn write_targets(tool: &str, input: &Value) -> Option<Vec<String>> {
    KINDS.iter().find_map(|k| match k {
        AgentKind::Claude => claude::write_targets(tool, input),
        AgentKind::Codex => codex::write_targets(tool, input),
    })
}

/// Whether the banto may use the tool (its built-in tools and the reading MCP tools it is allowed).
pub fn banto_may_use(kind: AgentKind, tool: &str) -> bool {
    match kind {
        AgentKind::Claude => claude::tools::banto_may_use(tool),
        AgentKind::Codex => false,
    }
}

/// Whether the tool is one of the MCP tools the lead of an `--artifact` job may use (Claude Docs and the Artifact MCP).
pub fn artifact_mcp_tool(kind: AgentKind, tool: &str) -> bool {
    match kind {
        AgentKind::Claude => [
            claude::tools::DOCS_TOOL_PREFIX,
            claude::tools::ARTIFACTS_TOOL_PREFIX,
        ]
        .iter()
        .any(|p| tool.starts_with(p)),
        // an --artifact job does not run on codex
        AgentKind::Codex => false,
    }
}

/// The approval gate's rules the agent brings, checked after the user's `[[guard]]` (the Artifact delete tools are
/// data-delete).
pub fn guard_rules(kind: AgentKind) -> Vec<crate::guard::Rule> {
    match kind {
        AgentKind::Claude => claude::tools::guard_rules(),
        AgentKind::Codex => Vec::new(),
    }
}

/// `bnt hook install-plugin`: puts the hooks of bnt where the agent reads them (bnt self install and bnt-rollback call it).
/// The banto runs on Claude Code whatever the roles run on, so Claude Code's plugin always goes in. The Codex plugin goes
/// in when codex is found (a failure is a warning line), and must go in when the roles run on codex.
pub fn install_plugin(kind: AgentKind, rest: &[String], env: &Env) -> Res<()> {
    claude::settings::cmd_install_plugin(rest, env)?;
    match kind {
        AgentKind::Claude => {
            if let Ok(bin) = codex::bin(env)
                && let Err(f) = codex::gate::install_plugin(env, &bin)
            {
                println!(
                    "Warning: {} (fix: {}). The roles run on claude, so the install goes on",
                    f.msg, f.fix
                );
            }
            Ok(())
        }
        AgentKind::Codex => codex::gate::install_plugin(env, &codex::bin(env)?),
    }
}

/// `bnt hook sync-settings`: removes the hooks of bnt from the agent's personal settings (bnt self install calls it). The
/// banto's Claude Code settings are cleaned whatever the roles run on; bnt writes nothing in the Codex settings.
pub fn sync_settings(kind: AgentKind, rest: &[String], env: &Env) -> Res<()> {
    match kind {
        AgentKind::Claude | AgentKind::Codex => claude::settings::cmd_sync(rest, env),
    }
}

/// The doctor lines of the hooks: no bnt hooks left in the personal settings, and the hooks of bnt are installed (for
/// the banto's Claude Code whatever the roles run on), and for codex its gate ([`codex::gate::doctor`]).
pub fn doctor(kind: AgentKind, env: &Env, ng: &mut Vec<String>) {
    claude::settings::doctor(env, ng);
    match kind {
        AgentKind::Claude => {}
        AgentKind::Codex => codex::gate::doctor(env, ng),
    }
}

/// The approval gate line of doctor (`[[guard]]`): whether the agent's hooks reach the tools the rules hit.
pub fn guard_doctor(
    kind: AgentKind,
    env: &Env,
    rules: &[crate::guard::Rule],
    dropped: usize,
    ng: &mut Vec<String>,
) {
    claude::settings::guard_doctor(env, rules, dropped, ng);
    match kind {
        AgentKind::Claude => {}
        AgentKind::Codex => codex::gate::guard_doctor(env, rules.len(), ng),
    }
}
