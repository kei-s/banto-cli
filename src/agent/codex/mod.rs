//! The Codex CLI adapter: how `bnt` finds and starts codex, the arguments it gives it, where codex keeps its records,
//! and the names of its files and tools. Only [`crate::agent`] calls into here; the rest of the crate goes through it.
//!
//! codex runs in an hc terminal only (no SDK host), with the same `bnt hook pre-tool` as its gate as Claude Code. Codex
//! skips a hook that the user has not trusted and lets a tool through when a hook answers `ask`, so bnt waits for the
//! SessionStart mark before it calls a role started, denies the tools of a role without that mark, and answers deny
//! where Claude Code gets ask ([`super::caps`]). Before it starts a role it checks that the gate is alive
//! ([`gate::ready`]: the hooks feature, the trust of the bnt hooks, the login).

pub mod gate;
pub mod patch;

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::launch::Launch;
use crate::names::{self, BIN};

use super::InputBox;

/// The default place of codex, relative to `$HOME` (`BANTO_CODEX_BIN` → PATH → this).
pub const BIN_REL: &str = ".local/bin/codex";
/// The env suffix of the place of codex (`BANTO_CODEX_BIN`; an absolute path; tests put a fake there).
pub const BIN_VAR: &str = "CODEX_BIN";
/// The name of the codex executable on PATH.
pub const EXE: &str = "codex";
/// The npm package of the Codex CLI (a child codex started with npx and the like).
const NPM_PACKAGE: &str = "@openai/codex";

/// The env that moves the Codex settings folder (config.toml, sessions/); `$HOME/.codex` without it.
pub const HOME_VAR: &str = "CODEX_HOME";
/// The Codex settings folder, relative to `$HOME`.
pub const HOME_REL: &str = ".codex";
/// The Codex config file inside the settings folder (it holds the hook trust, `[hooks.state]`).
pub const CONFIG_FILE: &str = "config.toml";
/// The root of the conversation records inside the settings folder (`sessions/YYYY/MM/DD/rollout-<time>-<id>.jsonl`).
pub const SESSIONS_DIR: &str = "sessions";
/// The head of a conversation record's file name.
const ROLLOUT_PREFIX: &str = "rollout-";

/// The `app` value of the status OSC that codex writes itself (hc shows it as `{"app":"codex",…}`).
pub const OSC_STATUS_APP: &str = "codex";

/// The sandbox and the approval policy of every codex bnt starts. As for Claude Code (permission mode auto), the gate is
/// the pre-tool hook, not an OS sandbox: workers write `.git` and use the network, and a read-only scratch job is held by
/// the read-only allowlist of the hook (docs/decisions, codex-agent).
pub const SANDBOX: &str = "danger-full-access";
pub const APPROVAL: &str = "never";

/// The feature that runs hooks; every codex bnt starts gets `--enable hooks`, and the gate check looks it up with the
/// same argument.
pub const HOOKS_FEATURE: &str = "hooks";

/// The `-c` overrides that remove the hosted web search, which the pre-tool hook does not see, and the user's MCP
/// servers, for this session only (config.toml is not written). The code mode is not turned off: the default model of
/// 0.172.0 has `tool_mode = "code_mode_only"`, and the nested calls of its code mode (exec_command, apply_patch, the
/// MCP tools) reach the hook.
pub const NO_WEB_SEARCH: &str = "web_search=\"disabled\"";
pub const NO_MCP: &str = "mcp_servers={}";
/// The folder trust prompt (checked with 0.172.0: "Folder access … Trust this folder?", the choice under the cursor
/// is "1. Trust and continue"). It does not report blocked to hc, and `-c projects."<cwd>".trust_level` does not
/// remove it (only a trust saved in config.toml does), so bnt answers it as it does Claude Code's.
pub const TRUST_PROMPT: super::TrustPrompt = super::TrustPrompt {
    mark: "Trust this folder?",
    keys: &["enter"],
};

/// The name of the Codex plugin that carries the hooks of `bnt` (`name` in share/plugin/.codex-plugin/plugin.json) and of
/// its local marketplace (`name` in share/plugin/.agents/plugins/marketplace.json).
pub const PLUGIN_NAME: &str = "banto";
pub const PLUGIN_MARKETPLACE: &str = "banto";
/// The files of the Codex plugin (`share/plugin/` in the repository), built into the binary. They share the plugin root
/// with Claude Code's files.
pub const PLUGIN_FILES: &[crate::bundle::File] = &[
    crate::bundle::embed!("share/plugin/.agents/plugins/marketplace.json", false),
    crate::bundle::embed!("share/plugin/.codex-plugin/plugin.json", false),
    crate::bundle::embed!("share/plugin/hooks/codex-hooks.json", false),
];
/// The hooks config of the Codex plugin inside the plugin root. It is not Claude Code's hooks.json: Codex treats a field
/// it does not know (`asyncRewake`) as a failed hook, and a failed hook lets the tool through.
pub const PLUGIN_HOOKS_JSON: &str = "hooks/codex-hooks.json";
/// The marketplace manifest inside the plugin root (`codex plugin marketplace add <root>` reads it).
pub const PLUGIN_MARKETPLACE_JSON: &str = ".agents/plugins/marketplace.json";

/// The tool Codex asks the user with (it has no buttons that bnt reads; asks go through the ledger).
pub const ASK_TOOL: &str = "request_user_input";
/// The file edit tool of Codex (its `tool_input.command` is the patch text, [`patch::targets`]).
pub const PATCH_TOOL: &str = "apply_patch";

/// The paths an `apply_patch` call writes (the patch text in `tool_input.command`); None for another tool. A patch that
/// names no path gives one empty path, which no root holds.
pub fn write_targets(tool: &str, input: &serde_json::Value) -> Option<Vec<String>> {
    if tool != PATCH_TOOL {
        return None;
    }
    let text = input
        .get("tool_input")
        .and_then(|t| t.get("command"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let t = patch::targets(text);
    Some(if t.is_empty() { vec![String::new()] } else { t })
}

/// The `hc keys` key that clears the input box (unverified for codex; [`input_box`] does not read the box, so bnt never
/// presses it).
pub const CLEAR_INPUT_KEY: &str = "ctrl+u";

/// The line `bnt self install` prints when the Codex hooks changed: codex skips a changed hook until it is trusted again.
pub const RESTART_LINE: &str = "Next: the bnt hooks for codex changed. codex skips a changed hook until it is trusted again: start codex once, trust the banto hooks with /hooks, then restart the running codex roles";
/// The last line `bnt self install` prints when it moved bnt's place.
pub const PLACE_MOVED_LINE: &str = "Next: bnt moved from ~/.claude/banto to ~/.local/share/banto: restart the running codex roles (end each codex and start it again)";
/// How a user runs a block of shell lines from the agent's prompt.
pub const RUN_BY_HAND_HINT: &str = "In codex, add ! at the head of each line";

/// The model word of a codex role without `[agent] codex_model`: no `--model`, codex's own default.
pub const DEFAULT_MODEL: &str = "default";

/// The model of a codex role: `[agent] codex_model` (`BANTO_CODEX_MODEL`), else [`DEFAULT_MODEL`].
pub fn model(env: &Env) -> String {
    Config::load(env)
        .codex_model(env)
        .unwrap_or_else(|| DEFAULT_MODEL.to_string())
}

/// The absolute path of codex (`BANTO_CODEX_BIN`, else codex on PATH, else `$HOME/.local/bin/codex`); exit 13 when there
/// is none.
pub fn bin(env: &Env) -> Res<PathBuf> {
    super::find_bin(env, BIN_VAR, EXE, BIN_REL)
}

/// The Codex settings folder: `CODEX_HOME` when it is absolute, else `$HOME/.codex`.
pub fn home(env: &Env) -> Res<PathBuf> {
    match env.get(HOME_VAR).map(Path::new).filter(|p| p.is_absolute()) {
        Some(p) => Ok(p.to_path_buf()),
        None => Ok(env.home()?.join(HOME_REL)),
    }
}

/// The `K=V` items for the `env` of a role terminal's codex: the settings folder bnt checked, so the codex reads the same
/// hook trust (an hc terminal does not inherit the caller's environment).
pub fn role_env(env: &Env) -> Vec<String> {
    env.get(HOME_VAR)
        .map(|v| format!("{HOME_VAR}={v}"))
        .into_iter()
        .collect()
}

/// The codex arguments after the start text: model, sandbox and approvals, hooks, the tools the hook does not see and
/// extra folders. Never the flag that bypasses the hook trust: the hooks run only when the
/// user trusted them, and [`gate::ready`] checks that before the start.
pub fn role_args(l: &Launch) -> Res<Vec<String>> {
    let mut a: Vec<String> = Vec::new();
    if l.model != DEFAULT_MODEL {
        a.extend(["--model".into(), l.model.clone()]);
    }
    a.extend([
        "--sandbox".into(),
        SANDBOX.into(),
        "--ask-for-approval".into(),
        APPROVAL.into(),
        "--enable".into(),
        HOOKS_FEATURE.into(),
        "-c".into(),
        NO_MCP.into(),
    ]);
    if !l.web {
        a.extend(["-c".into(), NO_WEB_SEARCH.into()]);
    }
    for d in &l.add_dirs {
        a.push("--add-dir".into());
        a.push(d.display().to_string());
    }
    Ok(a)
}

/// The SDK banto does not run on codex ([`super::may_run`] stops it before here).
pub fn banto_args() -> Res<Vec<String>> {
    Err(Fail::usage(
        "the banto does not run on codex",
        format!(
            "run the banto on Claude Code ([{}] {} = \"claude\")",
            names::AGENT_TABLE,
            names::AGENT_KEY_KIND
        ),
    ))
}

/// The pid of a test agent (`BANTO_DEV_CLAUDE_PID`, only with `BANTO_DEV=1`). codex puts no pid in the hook's
/// environment, so the pid comes from walking up the parents.
pub fn env_pid(env: &Env) -> Option<u32> {
    env.dev_enabled()
        .then(|| env.banto(super::claude::DEV_PID)?.parse().ok())
        .flatten()
}

/// The root of the conversation records (`$CODEX_HOME/sessions`).
pub fn projects_dir(env: &Env) -> Res<PathBuf> {
    Ok(home(env)?.join(SESSIONS_DIR))
}

/// The conversation record of session `sid` under `root` (`rollout-<time>-<sid>.jsonl`), else the newest record changed
/// after `since` (epoch ms) whose first line (`session_meta`) has `cwd`.
pub fn locate_transcript(
    root: &Path,
    cwd: &Path,
    sid: Option<&str>,
    since: i64,
) -> Option<PathBuf> {
    let mut files = Vec::new();
    rollouts(root, 0, &mut files);
    if let Some(sid) = sid {
        let tail = format!("-{sid}.jsonl");
        return files
            .into_iter()
            .find(|(p, _)| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().ends_with(&tail))
            })
            .map(|(p, _)| p);
    }
    files
        .into_iter()
        .filter(|(_, ms)| *ms > since)
        .filter(|(p, _)| meta_cwd(p).as_deref() == Some(cwd))
        .max_by_key(|(_, ms)| *ms)
        .map(|(p, _)| p)
}

/// The record files under `dir` (three levels of dates) with their change time in epoch ms.
fn rollouts(dir: &Path, depth: usize, out: &mut Vec<(PathBuf, i64)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if depth < 3 && p.is_dir() {
            rollouts(&p, depth + 1, out);
        } else if p
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with(ROLLOUT_PREFIX))
        {
            let ms = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
            out.push((p, ms));
        }
    }
}

/// The `cwd` of a record's first line (`{"type":"session_meta","payload":{"cwd":…}}`).
fn meta_cwd(p: &Path) -> Option<PathBuf> {
    use std::io::BufRead as _;
    let f = std::fs::File::open(p).ok()?;
    let mut line = String::new();
    std::io::BufReader::new(f).read_line(&mut line).ok()?;
    let v: serde_json::Value = serde_json::from_str(&line).ok()?;
    v.get("payload")?.get("cwd")?.as_str().map(PathBuf::from)
}

/// The memory folder of codex (a root the banto may write; the banto does not run on codex).
pub fn memory_root(home: &Path) -> (PathBuf, &'static [&'static str]) {
    (home.join(HOME_REL), &["memories"])
}

/// The words that launch a child codex: the command `codex`, or a word naming the Codex CLI npm package.
pub fn launches_child(head: &str, words: &[String]) -> bool {
    head == EXE || words.iter().any(|w| w.starts_with(NPM_PACKAGE))
}

/// The input box is not read from the codex screen: delivery sends as for a screen without one (hc waits for idle).
pub fn input_box(_screen: &str) -> InputBox {
    InputBox::Missing
}

/// `bnt hook sync-settings` for codex: bnt writes nothing in the Codex settings (its hooks come with the plugin).
pub fn sync_settings_line() -> String {
    format!(
        "{BIN} hook {}: not used for codex (the {BIN} plugin carries the hooks; nothing written)",
        names::HOOK_SYNC_SETTINGS
    )
}
