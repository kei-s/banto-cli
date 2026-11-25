//! The agent boundary: everything that depends on which coding agent runs the roles goes through here. Each function
//! takes the [`AgentKind`] and matches on it (no catch-all arm), so adding a kind makes the compiler ask for a decision
//! at every place that depends on the agent. Only Claude Code is supported ([`claude`]).
//!
//! Two sources of the kind: what `bnt` starts (bin, arguments, environment, plugin and settings) uses the kind of the
//! config (`[agent] kind`); what reads the agent's own traces (the environment of its hooks and Bash, a hook input, a
//! terminal screen) uses [`RUNNING`].

pub mod claude;

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::context::Role;
use crate::env::Env;
use crate::error::Res;
use crate::launch::Launch;

crate::word::word_enum! {
    /// The coding agent that runs the roles (`[agent] kind`).
    pub enum AgentKind {
        /// Claude Code (`claude`)
        Claude => "claude",
    }
}

/// The kind when the config and the environment name none.
pub const DEFAULT: AgentKind = AgentKind::Claude;

/// Every kind. The match below has no catch-all arm, so a new kind does not compile until it is listed here too.
const KINDS: &[AgentKind] = &[AgentKind::Claude];
const _: () = match DEFAULT {
    AgentKind::Claude => (),
};

/// The words of every kind joined with `sep` (for the messages about a wrong `[agent] kind`).
pub fn kind_words(sep: &str) -> String {
    KINDS
        .iter()
        .map(|k| k.as_str())
        .collect::<Vec<_>>()
        .join(sep)
}

/// The kind of the agent sessions whose traces bnt reads: its hooks, the Bash of a role and a role's terminal screen.
/// Only Claude Code's plugin carries the hooks of bnt, so it is Claude. A second kind needs a way to tell the running
/// agent (for example a variable bnt sets at launch) before this can be anything else.
pub const RUNNING: AgentKind = AgentKind::Claude;

/// What the input box on a role's screen holds ([`input_box`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputBox {
    /// no input box on the screen (not the agent's input screen: the trust prompt, a plain shell, …)
    Missing,
    /// the content of the input box (empty for an empty box; the faint example right after start is empty too)
    Text(String),
    /// the input box holds something that cannot be read as text (a shell mode, …); it holds the raw text
    Unreadable(String),
}

/// The absolute path of the agent's executable; exit 13 when there is none.
pub fn bin(kind: AgentKind, env: &Env) -> Res<PathBuf> {
    match kind {
        AgentKind::Claude => claude::bin(env),
    }
}

/// The `K=V` items the `env` of a role terminal gets after the role's variables.
pub fn role_env(kind: AgentKind, env: &Env, role: &Role) -> Vec<String> {
    match kind {
        AgentKind::Claude => claude::role_env(env, role),
    }
}

/// The `K=V` item the start environment of an SDK host gets.
pub fn host_env(kind: AgentKind, env: &Env) -> String {
    match kind {
        AgentKind::Claude => claude::silent_turn_reminder_env(env),
    }
}

/// The agent's arguments after the start text of a role (model, permissions, hooks, tools, MCP, extra folders).
pub fn role_args(kind: AgentKind, env: &Env, l: &Launch) -> Res<Vec<String>> {
    match kind {
        AgentKind::Claude => claude::role_args(env, l),
    }
}

/// The agent's arguments for the SDK banto (after the host's `--` and the agent's path).
pub fn banto_args(kind: AgentKind, env: &Env) -> Res<Vec<String>> {
    match kind {
        AgentKind::Claude => claude::banto_args(env),
    }
}

/// The permission mode every agent bnt starts gets (shown in the start line of the SDK banto).
pub fn auto_mode(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => claude::PERMISSION_MODE_AUTO,
    }
}

/// When the banto's agent is not in the mode bnt starts it with, one sentence with the current mode and how to switch
/// (from a hook input).
pub fn banto_mode_warning(kind: AgentKind, input: &Value) -> Option<String> {
    match kind {
        AgentKind::Claude => claude::banto_mode_warning(input),
    }
}

/// The pid of the agent that called the hook or the Bash (walking up the parents).
pub fn caller_pid(kind: AgentKind, env: &Env) -> Option<u32> {
    match kind {
        AgentKind::Claude => claude::caller_pid(env),
    }
}

/// The pid of the agent that the agent itself put in the hook's environment (None when it puts none).
pub fn env_pid(kind: AgentKind, env: &Env) -> Option<u32> {
    match kind {
        AgentKind::Claude => claude::env_pid(env),
    }
}

/// The environment variable that holds the conversation's session ID in the agent's Bash.
pub fn session_id_var(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => claude::SESSION_ID_VAR,
    }
}

/// The `app=` value of the status OSC that bnt writes for an agent that does not report itself.
pub fn osc_app(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => claude::OSC_STATUS_APP,
    }
}

/// The name of the agent's tool that asks the user with buttons.
pub fn ask_tool(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => claude::ASK_TOOL,
    }
}

/// The tags at the head of the system notices the agent puts into a user prompt.
pub fn system_notice_tags(kind: AgentKind) -> &'static [&'static str] {
    match kind {
        AgentKind::Claude => claude::SYSTEM_NOTICE_TAGS,
    }
}

/// Reads the input box from the agent's screen (`hc read`).
pub fn input_box(kind: AgentKind, screen: &str) -> InputBox {
    match kind {
        AgentKind::Claude => claude::input_box_state(screen),
    }
}

/// The `hc keys` key that clears the agent's input box.
pub fn clear_input_key(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => claude::CLEAR_INPUT_KEY,
    }
}

/// The root of the agent's conversation records.
pub fn projects_dir(kind: AgentKind, env: &Env) -> Res<PathBuf> {
    match kind {
        AgentKind::Claude => claude::projects_dir(env),
    }
}

/// The root of the agent's MCP logs.
pub fn mcp_log_dir(kind: AgentKind, env: &Env) -> Res<PathBuf> {
    match kind {
        AgentKind::Claude => claude::mcp_log_dir(env),
    }
}

/// The agent's scratchpad root (a root the banto and the workers of a scratch job may write).
pub fn scratch_root(kind: AgentKind) -> PathBuf {
    match kind {
        AgentKind::Claude => claude::scratch_root(),
    }
}

/// The agent's memory folders (a root the banto may write): the root under HOME and the pattern of the parts below it.
pub fn memory_root(kind: AgentKind, home: &Path) -> (PathBuf, &'static [&'static str]) {
    match kind {
        AgentKind::Claude => claude::memory_root(home),
    }
}

/// Whether a command (its head word and the words after it) launches a child agent session.
pub fn launches_child(kind: AgentKind, head: &str, words: &[String]) -> bool {
    match kind {
        AgentKind::Claude => claude::launches_child(head, words),
    }
}

/// The banto's built-in tools (an allowlist).
pub fn banto_tools(kind: AgentKind) -> &'static [&'static str] {
    match kind {
        AgentKind::Claude => claude::tools::BANTO_TOOLS,
    }
}

/// The banto's tools whose target (`file_path`) is limited to the roots it may write.
pub fn banto_write_tools(kind: AgentKind) -> &'static [&'static str] {
    match kind {
        AgentKind::Claude => claude::tools::BANTO_WRITE_TOOLS,
    }
}

/// Whether the banto may use the tool (its built-in tools and the reading MCP tools it is allowed).
pub fn banto_may_use(kind: AgentKind, tool: &str) -> bool {
    match kind {
        AgentKind::Claude => claude::tools::banto_may_use(tool),
    }
}

/// Whether the tool is one of the docs tools the lead of an `--artifact` job may use.
pub fn artifact_mcp_tool(kind: AgentKind, tool: &str) -> bool {
    match kind {
        AgentKind::Claude => tool.starts_with(claude::tools::DOCS_TOOL_PREFIX),
    }
}

/// `bnt hook install-plugin`: puts the hooks of bnt where the agent reads them (bnt self install and bnt-rollback call it).
pub fn install_plugin(kind: AgentKind, rest: &[String], env: &Env) -> Res<()> {
    match kind {
        AgentKind::Claude => claude::settings::cmd_install_plugin(rest, env),
    }
}

/// `bnt hook sync-settings`: removes the hooks of bnt from the agent's personal settings (bnt self install calls it).
pub fn sync_settings(kind: AgentKind, rest: &[String], env: &Env) -> Res<()> {
    match kind {
        AgentKind::Claude => claude::settings::cmd_sync(rest, env),
    }
}

/// The doctor lines of the hooks: no bnt hooks left in the personal settings, and the hooks of bnt are installed.
pub fn doctor(kind: AgentKind, env: &Env, ng: &mut Vec<String>) {
    match kind {
        AgentKind::Claude => claude::settings::doctor(env, ng),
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
    match kind {
        AgentKind::Claude => claude::settings::guard_doctor(env, rules, dropped, ng),
    }
}
