//! The Claude Code adapter: how `bnt` finds and starts claude, the arguments and environment it gives it, what Claude Code
//! puts in the environment of its hooks and Bash, the names of its files and tools, and how its screen is read. Only
//! [`crate::agent`] calls into here; the rest of the crate goes through it.
//!
//! The start command gets `CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=false` (workers also `CLAUDE_CODE_PROMPT_CACHE_TTL=1h`,
//! reviewers `CLAUDE_CODE_PROMPT_CACHE_TTL=5m`), `--plugin-dir <the root of bnt's plugin>` and the `--tools=…` of the
//! role. claude is called by its absolute path.

pub mod settings;
pub mod tools;
pub mod transcript;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::context::Role;
use crate::env::Env;
use crate::error::Res;
use crate::launch::Launch;
use crate::names;

use super::{InputBox, PermissionScreen};

/// The trust prompt ("Do you trust the files in this folder?" and "Yes, I trust this folder"), answered with the
/// second choice. Measured with 2.1.335: "No, exit" comes first and has the cursor (`❯ `), down wraps, and number keys do
/// nothing; an enter right after the prompt shows can be lost while a down is not.
pub const TRUST_PROMPT: super::TrustPrompt = super::TrustPrompt {
    mark: "trust this folder",
    answer: super::TrustAnswer::Select {
        selected: "❯ Yes, I trust this folder",
    },
    // the words a user saw after Claude Code quit at the prompt (issue #18; the full line is unverified)
    quit_mark: Some("isn't trusted"),
    by_hand: "run claude in that folder, choose \"Yes, I trust this folder\" and quit it",
};
/// The project memory files Claude Code loads from the folder it starts in (`CLAUDE.md`, and `CLAUDE.local.md` for the
/// user's own additions), and its import form (`@<file>`). Claude Code does not load an import of a file outside the
/// folder in a non-interactive session (seen with one version; unverified for others), so the banto home holds a copy
/// of the guide.
pub const HOME_FILES: super::HomeFiles = super::HomeFiles {
    main: "CLAUDE.md",
    local: "CLAUDE.local.md",
    import: "@",
};
/// The default place of claude, relative to `$HOME` (`BANTO_CLAUDE_BIN` → PATH → this).
pub const BIN_REL: &str = ".local/bin/claude";
/// The env suffix of the place of claude (`BANTO_CLAUDE_BIN`; an absolute path; tests put a fake there).
pub const BIN_VAR: &str = "CLAUDE_BIN";
/// The name of the claude executable on PATH.
const EXE: &str = "claude";

/// The claude permission mode argument and the value every claude that `bnt` starts gets (lead, worker, reviewer and
/// the banto on the SDK). The hooks compare the input's `permission_mode` with the same value.
pub const PERMISSION_MODE_ARG: &str = "--permission-mode";
pub const PERMISSION_MODE_AUTO: &str = "auto";

/// The claude argument that continues a saved session by its ID (the same ID goes on; bnt never adds `--fork-session`,
/// which would give it a new one).
pub const RESUME_ARG: &str = "--resume";

/// The env (`K=V`) that turns off the input suggestion (the grey text in the input box) of each claude `bnt` starts.
/// Claude Code reads it before the setting `promptSuggestionEnabled`.
pub const NO_PROMPT_SUGGESTION: &str = "CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=false";

/// The env (`K=V`) that makes the prompt cache writes of the worker's claude last 1 hour. A worker waits for VERIFY and
/// for messages without API calls, often for 5 to 15 minutes; a 5-minute cache would be gone by then
/// (`docs/decisions/20261201-worker-cache-ttl.md`).
pub const PROMPT_CACHE_TTL_1H: &str = "CLAUDE_CODE_PROMPT_CACHE_TTL=1h";

/// The env (`K=V`) that makes the prompt cache writes of the reviewer's claude last 5 minutes. A 1-hour write costs
/// more, and a reviewer is taken to work without pauses (not measured yet).
pub const PROMPT_CACHE_TTL_5M: &str = "CLAUDE_CODE_PROMPT_CACHE_TTL=5m";

/// The env that turns off the Claude Code nudge after silent turns ("The user hasn't heard from you…"), and the value
/// `bnt` gives each claude it starts. It is not documented (0, false, no and off mean off). A value the caller already
/// has is passed as it is.
pub const SILENT_TURN_REMINDER_VAR: &str = "CLAUDE_CODE_SILENT_TURN_REMINDER";
pub const SILENT_TURN_REMINDER_OFF: &str = "0";

/// The env that stops Claude Code from killing an idle session's background shells when the OS reports critical memory
/// pressure, and the value `bnt` gives each claude it starts: a lead's background `bnt wait` or `bnt land` must keep
/// running (`docs/decisions/20261206-bg-shell-pressure-reap.md`). Claude Code reads it at start (1, true, yes and on
/// mean on). A value the caller already has is passed as it is.
pub const BG_SHELL_PRESSURE_REAP_VAR: &str = "CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP";
pub const BG_SHELL_PRESSURE_REAP_OFF: &str = "1";

/// The name of the Claude Code plugin that carries the hooks of `bnt` (`name` in
/// share/plugin/.claude-plugin/plugin.json).
pub const PLUGIN_NAME: &str = "banto";
/// The name of the local marketplace that carries the plugin (`name` in share/plugin/.claude-plugin/marketplace.json).
pub const PLUGIN_MARKETPLACE: &str = "banto";
/// The plugin root, relative to `$HOME`. Passed with `--plugin-dir` to the claude of each role. It has no bin/,
/// because a plugin's bin/ goes on the PATH of every claude.
pub const PLUGIN_DIR_REL: &str = ".local/share/banto/plugin";
/// The files of the plugin (`share/plugin/` in the repository), built into the binary.
pub const PLUGIN_FILES: &[crate::bundle::File] = &[
    crate::bundle::embed!("share/plugin/.claude-plugin/marketplace.json", false),
    crate::bundle::embed!("share/plugin/.claude-plugin/plugin.json", false),
    crate::bundle::embed!("share/plugin/hooks/hooks.json", false),
];
/// The claude argument that passes the plugin root (the SDK host copies it into the Agent SDK `plugins`).
pub const PLUGIN_DIR_ARG: &str = "--plugin-dir";
/// The hooks config inside the plugin root (share/plugin/ in the repository).
pub const PLUGIN_HOOKS_JSON: &str = "hooks/hooks.json";
/// The marketplace manifest inside the plugin root. `bnt hook install-plugin` reads it to check the root.
pub const PLUGIN_MARKETPLACE_JSON: &str = ".claude-plugin/marketplace.json";
/// The scope the plugin is installed and checked in (`claude plugin install --scope <this>`, `scope` of
/// `claude plugin list --json`).
pub const PLUGIN_SCOPE: &str = "user";

/// The personal Claude Code settings, relative to `$HOME`. The user-scope plugin carries the hooks of `bnt`, so
/// bnt self install removes them from here with `bnt hook sync-settings`, and doctor checks none are left.
pub const SETTINGS_JSON_REL: &str = ".claude/settings.json";
/// The env that moves the Claude Code settings folder. Only when it is absolute, [`SETTINGS_FILE`] under it is used
/// instead of [`SETTINGS_JSON_REL`]. The place of `bnt` itself (`~/.local/share/banto`) does not move.
pub const CONFIG_DIR_VAR: &str = "CLAUDE_CONFIG_DIR";
/// The name of settings.json inside the Claude Code settings folder.
pub const SETTINGS_FILE: &str = "settings.json";

/// The session ID that Claude Code puts in the env of Bash.
pub const SESSION_ID_VAR: &str = "CLAUDE_CODE_SESSION_ID";
/// The claude pid that Claude Code puts in the hook's environment.
pub const PID_VAR: &str = "CLAUDE_PID";
/// The test door that replaces the pid of the claude that called the hook (`BANTO_DEV_CLAUDE_PID`, only with
/// `BANTO_DEV=1`).
pub const DEV_PID: &str = "DEV_CLAUDE_PID";

/// The `app=` value of the status OSC (the same as Claude Code writes).
pub const OSC_STATUS_APP: &str = "claude-code";

/// The root of the Claude Code conversation records (under HOME; `BANTO_CLAUDE_PROJECTS_DIR` replaces it; tests use
/// the sandbox HOME).
pub const PROJECTS_REL: &str = ".claude/projects";
pub const PROJECTS_DIR: &str = "CLAUDE_PROJECTS_DIR";
/// The Claude Code auto memory folder (`<project>/<this>/` under [`PROJECTS_REL`]; a root the banto may write).
pub const MEMORY_DIR: &str = "memory";
/// The head of the Claude Code scratchpad root (`<this><uid>/`; a root the banto may write).
pub const SCRATCH_PREFIX: &str = "/private/tmp/claude-";
/// The root of the Claude Code MCP logs (under HOME; `BANTO_MCP_LOG_DIR` replaces it).
pub const MCP_LOG_REL: &str = "Library/Caches/claude-cli-nodejs";
pub const MCP_LOG_DIR: &str = "MCP_LOG_DIR";

/// The name of the Claude Code tool that asks with buttons (`tool_name` and matcher of PostToolUse).
pub const ASK_TOOL: &str = "AskUserQuestion";
/// The name of the Claude Code tool that asks the user to accept a plan.
pub const PLAN_TOOL: &str = "ExitPlanMode";

/// The words before the time (`M:SS`) in the countdown of a permission prompt that Claude Code denies by itself.
const COUNTDOWN: &str = "automatically block this request in ";

/// The tags at the head of system notices that Claude Code puts into the UserPromptSubmit `prompt`. A body that starts
/// with one (after trimming) is neither recorded nor matched as the user's words (`apprledger::is_system_notice`).
pub const SYSTEM_NOTICE_TAGS: &[&str] = &["<task-notification>", "<system-reminder>"];

/// The `hc keys` key that clears Claude Code's input box to the start of the line.
pub const CLEAR_INPUT_KEY: &str = "ctrl+u";

/// The line `bnt self install` prints when the plugin's hooks.json changed (also on the first install): a running
/// claude reads the plugin hooks only when it starts or on /reload-plugins (which Remote Control cannot run). The lead
/// copies it into its info.
pub const RESTART_LINE: &str = "Next: the bnt plugin hooks changed. A running claude reads them only when it starts or on /reload-plugins: restart the running banto (on the Mac, end its claude and start it again, or run /reload-plugins in it)";

/// The last line `bnt self install` prints when it moved bnt's place from `~/.claude/banto` to `~/.local/share/banto`.
pub const PLACE_MOVED_LINE: &str = "Next: bnt moved from ~/.claude/banto to ~/.local/share/banto, and every running claude still has the guides and hooks of ~/.claude/banto, which is gone: restart the running banto, leads and workers (end each claude and start it again; /reload-plugins reloads only the hooks, not the guides)";

/// How a user runs a block of shell lines from the agent's prompt (`bnt ask-delete`).
pub const RUN_BY_HAND_HINT: &str = "In a Claude Code prompt, add ! at the head of each line";

/// The npm package of Claude Code (a child claude started with npx and the like).
const NPM_PACKAGE: &str = "@anthropic-ai/claude-code";

/// The absolute path of claude (`BANTO_CLAUDE_BIN`, else claude on PATH, else `$HOME/.local/bin/claude`); exit 13 when
/// there is none.
pub fn bin(env: &Env) -> Res<PathBuf> {
    super::find_bin(env, BIN_VAR, EXE, BIN_REL)
}

/// The prompt cache TTL env (`K=V`) of the role, or none to keep Claude Code's default (a lead and a banto).
fn prompt_cache_ttl(role: &Role) -> Option<&'static str> {
    match role {
        Role::Worker(_) => Some(PROMPT_CACHE_TTL_1H),
        Role::Reviewer(_) => Some(PROMPT_CACHE_TTL_5M),
        Role::Banto | Role::Lead | Role::Ui => None,
    }
}

/// Whether the role's claude moves the dynamic sections out of the system prompt ([`tools::EXCLUDE_DYNAMIC_OPT`]):
/// workers and reviewers, which each run in their own worktree, so they share the cached prefix.
fn excludes_dynamic_sections(role: &Role) -> bool {
    match role {
        Role::Worker(_) | Role::Reviewer(_) => true,
        Role::Banto | Role::Lead | Role::Ui => false,
    }
}

/// The `K=V` items for the `env` of a role terminal's claude, after the role's variables.
pub fn role_env(env: &Env, role: &Role) -> Vec<String> {
    // stop the faint suggestions in the input box: hc read cannot tell them from a person's text, and they would mix with
    // the delivery signal. Passed by an environment variable, so that neither the user's settings.json nor the plugin's
    // hooks.json changes
    let mut a = vec![NO_PROMPT_SUGGESTION.to_string()];
    // stop the built-in nudge (silent_turn_reminder): it conflicts with the [output] rule of not writing narration
    a.push(silent_turn_reminder_env(env));
    // keep the background `bnt wait` / `bnt land` alive under memory pressure
    a.push(bg_shell_pressure_reap_env(env));
    if let Some(ttl) = prompt_cache_ttl(role) {
        a.push(ttl.into());
    }
    a
}

/// The `K=V` for the `env` of every claude that bnt starts (role terminals, SDK hosts) that stops the built-in nudge
/// (silent_turn_reminder). An hc terminal does not inherit the parent's environment, so a value the caller gives is
/// passed (the user's explicit value wins); otherwise the value that stops it.
pub fn silent_turn_reminder_env(env: &Env) -> String {
    caller_or(env, SILENT_TURN_REMINDER_VAR, SILENT_TURN_REMINDER_OFF)
}

/// The `K=V` for the `env` of every claude that bnt starts (role terminals, SDK hosts) that stops the reap of idle
/// background shells under memory pressure. A value the caller gives is passed, like [`silent_turn_reminder_env`].
pub fn bg_shell_pressure_reap_env(env: &Env) -> String {
    caller_or(env, BG_SHELL_PRESSURE_REAP_VAR, BG_SHELL_PRESSURE_REAP_OFF)
}

/// `var=<the caller's value>`, or `var=value` when the caller has none.
fn caller_or(env: &Env, var: &str, value: &str) -> String {
    format!("{var}={}", env.get(var).unwrap_or(value))
}

/// The claude arguments after the start text: model, permissions, hooks, the tool limits, MCP, extra folders. A lead
/// started in an SDK host passes the same to the claude after the host's `--`.
pub fn role_args(env: &Env, l: &Launch) -> Res<Vec<String>> {
    let home = env.home()?;
    let mut a: Vec<String> = Vec::new();
    a.extend([
        "--model".into(),
        l.model.clone(),
        PERMISSION_MODE_ARG.into(),
        PERMISSION_MODE_AUTO.into(),
        // bnt's hooks come with the plugin (a plugin with the same name installed in user scope is hidden, so the hooks do not
        // run twice)
        PLUGIN_DIR_ARG.into(),
        home.join(PLUGIN_DIR_REL).display().to_string(),
    ]);
    // Limit the tools per role and remove the unused tools and MCP. The list is one argument with `=`, so that variadic
    // reading does not take the following --add-dir; the first prompt goes before it. The user's settings and the default
    // system prompt are read (no --setting-sources or --system-prompt). The lead of an `--artifact` job gets Artifact, and
    // `--strict-mcp-config` and `mcp__*` are left out so that Claude Docs (the claude.ai connector) is visible (strict would
    // not read the claude.ai connector either; the pre-tool hook stops MCP other than Docs).
    let artifact = tools::lead_artifact(l);
    if let Some(mut t) = tools::role_tools(&l.role, l.web) {
        if artifact {
            t.extend(tools::LEAD_ARTIFACT_TOOLS);
        }
        a.push(format!("{}={}", tools::TOOLS_OPT, t.join(",")));
    }
    a.push(tools::disallowed_tools_arg(l.mcp, artifact));
    if excludes_dynamic_sections(&l.role) {
        a.push(tools::EXCLUDE_DYNAMIC_OPT.into());
    }
    // remove MCP unless the job allows it (only a `start --mcp` job keeps the user's MCP config)
    if !l.mcp && !artifact {
        a.push(tools::STRICT_MCP_OPT.into());
    }
    for d in &l.add_dirs {
        a.push("--add-dir".into());
        a.push(d.display().to_string());
    }
    Ok(a)
}

/// The arguments of the SDK banto's claude (after the host's `--` and the path of claude).
pub fn banto_args(env: &Env) -> Res<Vec<String>> {
    let home = env.home()?;
    Ok(vec![
        // the banto's hooks also come with the plugin, as for the roles
        PLUGIN_DIR_ARG.into(),
        home.join(PLUGIN_DIR_REL).display().to_string(),
        // the banto is always auto (the same value as for starting leads; default would ask permission for most operations)
        PERMISSION_MODE_ARG.into(),
        PERMISSION_MODE_AUTO.into(),
        // the banto makes no artifacts (the Artifact and Claude Docs writes are removed; the hook stops them too)
        tools::banto_disallowed_tools_arg(),
        // the banto's tools are an allowlist (limits the built-in tools; it does not work on MCP, so --disallowedTools above
        // and the hook guard that)
        tools::banto_tools_arg(),
    ])
}

/// The claude arguments of the terminal banto that `bnt banto start` runs in the user's terminal. The plugin is the
/// user's (installed at user scope), so only the permission mode (always auto, as for the SDK banto).
pub fn terminal_banto_args() -> Vec<String> {
    vec![PERMISSION_MODE_ARG.into(), PERMISSION_MODE_AUTO.into()]
}

/// The warning for `bnt banto register` of a terminal banto whose claude lacks [`SILENT_TURN_REMINDER_VAR`] (an empty
/// value counts as missing, as in [`silent_turn_reminder_env`]): it was started by hand, not by `bnt banto start`.
pub fn terminal_banto_warning(env: &Env) -> Option<String> {
    if env.get(SILENT_TURN_REMINDER_VAR).is_some() {
        return None;
    }
    Some(format!(
        "Warning: this claude has no {SILENT_TURN_REMINDER_VAR}, so Claude Code may nudge it to write narration. Fix: end it and start the banto with {} banto start",
        names::BIN
    ))
}

/// When the claude of the banto (no role) is not in auto mode, one sentence with the current mode and how to switch.
/// None when the hook input has no `permission_mode` (one of the Common input fields of the official hooks; some events
/// lack it) or it is auto. Measured with Claude Code 2.1.329: SessionStart does not get it, UserPromptSubmit does.
pub fn banto_mode_warning(input: &Value) -> Option<String> {
    let mode = input
        .get("permission_mode")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    if mode == PERMISSION_MODE_AUTO {
        return None;
    }
    let auto = PERMISSION_MODE_AUTO;
    let bin = names::BIN;
    Some(format!(
        "Note: the banto's claude is in permission mode {mode}, not {auto} (it asks for permission on most actions). The banto always runs in {auto}. \
         Ask the user to switch to {auto} with Shift+Tab, or relaunch with claude {PERMISSION_MODE_ARG} {auto} and run {bin} banto register"
    ))
}

/// The pid of the claude that called the hook ([`super::walk_caller_pid`]).
pub fn caller_pid(env: &Env) -> Option<u32> {
    super::walk_caller_pid(env)
}

/// The pid in `CLAUDE_PID` (Claude Code puts it in the hook's env; no ps).
pub fn env_pid(env: &Env) -> Option<u32> {
    env.get(PID_VAR).and_then(|v| v.parse().ok())
}

/// The root of the conversation records (`BANTO_CLAUDE_PROJECTS_DIR`, else `~/.claude/projects`).
pub fn projects_dir(env: &Env) -> Res<PathBuf> {
    Ok(match env.banto(PROJECTS_DIR) {
        Some(p) => PathBuf::from(p),
        None => env.home()?.join(PROJECTS_REL),
    })
}

/// The root of the MCP logs (`BANTO_MCP_LOG_DIR`, else `~/Library/Caches/claude-cli-nodejs`).
pub fn mcp_log_dir(env: &Env) -> Res<PathBuf> {
    Ok(match env.banto(MCP_LOG_DIR) {
        Some(p) => PathBuf::from(p),
        None => env.home()?.join(MCP_LOG_REL),
    })
}

/// The root of Claude Code's scratchpad (`/private/tmp/claude-<uid>`).
pub fn scratch_root() -> PathBuf {
    // SAFETY: getuid never fails
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("{SCRATCH_PREFIX}{uid}"))
}

/// The auto memory folders: the root under HOME and the pattern of the parts below it (`~/.claude/projects/*/memory/`).
pub fn memory_root(home: &Path) -> (PathBuf, &'static [&'static str]) {
    (home.join(PROJECTS_REL), &["*", MEMORY_DIR])
}

/// The words that launch a child claude: the command `claude`, or a word naming the Claude Code npm package.
pub fn launches_child(head: &str, words: &[String]) -> bool {
    head == EXE || words.iter().any(|w| w.starts_with(NPM_PACKAGE))
}

/// The target (`file_path`) of an Edit or Write call; None for another tool.
pub fn write_targets(tool: &str, input: &Value) -> Option<Vec<String>> {
    if !tools::WRITE_TOOLS.contains(&tool) {
        return None;
    }
    let path = input
        .get("tool_input")
        .and_then(|t| t.get("file_path"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    Some(vec![path.to_string()])
}

/// A line of only box-drawing characters (above and below Claude Code's input box).
fn is_rule(line: &str) -> bool {
    let t = line.trim();
    t.chars().count() >= 3 && t.chars().all(|c| c == '─')
}

/// Whether a part of Claude Code's frame is on the screen: a rule (the input box has one above and below) or the mode line
/// under the input box (`⏵⏵`).
pub fn shows_frame(screen: &str) -> bool {
    screen.lines().any(|l| is_rule(l) || l.contains("⏵⏵"))
}

/// Reads the input box from Claude Code's screen (between the last two rules, its first line starting with `❯`). Wrapped
/// lines are joined with their spaces squeezed.
pub fn input_box_state(screen: &str) -> InputBox {
    let lines: Vec<&str> = screen.lines().collect();
    let rules: Vec<usize> = (0..lines.len()).filter(|&i| is_rule(lines[i])).collect();
    let [.., a, b] = rules.as_slice() else {
        return InputBox::Missing;
    };
    let body = &lines[a + 1..*b];
    let raw = body.iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ");
    let Some(first) = body.first().and_then(|l| l.trim_start().strip_prefix('❯')) else {
        return InputBox::Unreadable(raw);
    };
    let mut text = first.trim().to_string();
    for l in &body[1..] {
        text.push_str(l.trim());
    }
    let example = text
        .strip_prefix("Try \"")
        .and_then(|r| r.strip_suffix('"'))
        .is_some_and(|inner| !inner.is_empty() && !inner.contains('"'));
    if example {
        return InputBox::Text(String::new());
    }
    InputBox::Text(text)
}

/// Reads the part of a permission prompt below the tool input (the input is between two dashed lines, and its text may
/// hold anything): the reason is the lines with `│` before them.
pub fn permission_screen(screen: &str) -> PermissionScreen {
    let lines: Vec<&str> = screen.lines().map(str::trim).collect();
    let below = lines
        .iter()
        .rposition(|l| is_rule(l) || (l.starts_with('╌') && l.chars().all(|c| c == '╌')))
        .map_or(0, |i| i + 1);
    let reason: Vec<&str> = lines[below..]
        .iter()
        .filter_map(|l| l.strip_prefix('│'))
        .map(str::trim)
        .collect();
    PermissionScreen {
        reason: (!reason.is_empty()).then(|| reason.join(" ")),
        left: lines[below..].iter().find_map(|l| countdown(l)),
    }
}

/// The time left in a line with [`COUNTDOWN`].
fn countdown(line: &str) -> Option<Duration> {
    let (_, time) = line.split_once(COUNTDOWN)?;
    let (min, rest) = time.split_once(':')?;
    let sec = rest.get(..2)?;
    let secs = min.parse::<u64>().ok()?.checked_mul(60)? + sec.parse::<u64>().ok()?;
    Some(Duration::from_secs(secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of a permission prompt with a countdown (Claude Code 2.1.346)
    #[test]
    fn permission_screen_reads_below_the_tool_input() {
        let screen = |command: &str, below: &str| {
            format!(
                "────────\n Bash command\n╌╌╌╌\n {command}\n╌╌╌╌\n\n{below}\n Do you want to proceed?\n"
            )
        };
        let got = permission_screen(&screen(
            "rmdir /tmp/x",
            " │ Dangerous rmdir operation\n ⚠ Claude Code will automatically block this request in 1:32, to avoid holding up an unattended session",
        ));
        assert_eq!(got.reason.as_deref(), Some("Dangerous rmdir operation"));
        assert_eq!(got.left, Some(Duration::from_secs(92)));
        // the text of the command is not read as the prompt's own
        let faked = screen("│ x automatically block this request in 0:01", "");
        assert_eq!(permission_screen(&faked), PermissionScreen::default());
        let odd = screen("ls", "automatically block this request in soon");
        assert_eq!(permission_screen(&odd).left, None);
        assert_eq!(permission_screen(SCREEN_EMPTY), PermissionScreen::default());
    }

    /// The screen of a real Claude Code 2.1.325 (`hc read` of hc 0.1.21).
    const SCREEN_EMPTY: &str = "\n ▐▛███▛█   Claude Code v2.1.325\n❯ <hc from=\"t1b9 x\">reply with just: ok1</hc>\n\n⏺ ok1\n\n✻ Churned for 2s · done 15:04\n\n────────────────────\n❯ \n────────────────────\n  ⏵⏵ auto mode on (shift+tab to cycle)\n";

    #[test]
    fn role_env_gives_workers_a_1_hour_cache_and_reviewers_5_minutes() {
        let env = Env::from_pairs([("HOME", "/home/user")]);
        let ttl = |role: Role| -> Vec<String> {
            role_env(&env, &role)
                .into_iter()
                .filter(|kv| kv.starts_with("CLAUDE_CODE_PROMPT_CACHE_TTL="))
                .collect()
        };
        assert_eq!(
            ttl(Role::Worker("w1".into())),
            ["CLAUDE_CODE_PROMPT_CACHE_TTL=1h"]
        );
        assert_eq!(
            ttl(Role::Reviewer("r1".into())),
            ["CLAUDE_CODE_PROMPT_CACHE_TTL=5m"]
        );
        assert!(ttl(Role::Lead).is_empty());
        assert!(ttl(Role::Banto).is_empty());
    }

    #[test]
    fn input_box_reads_between_the_last_two_rules() {
        assert_eq!(input_box_state(SCREEN_EMPTY), InputBox::Text(String::new()));
        let draft = SCREEN_EMPTY.replace("❯ \n─", "❯ hello\n─");
        assert_eq!(input_box_state(&draft), InputBox::Text("hello".into()));
        // wrapped
        let wrapped = SCREEN_EMPTY.replace(
            "❯ \n─",
            "❯ bnt messages: answer 1, request 2\n  . read with bnt inbox\n─",
        );
        assert_eq!(
            input_box_state(&wrapped),
            InputBox::Text("bnt messages: answer 1, request 2. read with bnt inbox".into())
        );
        // the faint example right after start is empty
        let fresh = SCREEN_EMPTY.replace("❯ \n─", "❯ Try \"fix lint errors\"\n─");
        assert_eq!(input_box_state(&fresh), InputBox::Text(String::new()));
        // no input box (the trust prompt, a plain shell)
        assert_eq!(
            input_box_state(" ❯ No, exit\n   Yes, I trust this folder\n"),
            InputBox::Missing
        );
        assert_eq!(input_box_state("$ ls\n"), InputBox::Missing);
        assert!(matches!(
            input_box_state("──────\nfoo\n──────\n"),
            InputBox::Unreadable(_)
        ));
    }

    #[test]
    fn input_box_try_quote_alone_does_not_panic() {
        // `Try "` is 5 bytes; cutting it out as the example form (`Try "…"`) would give a reversed range
        for t in ["Try \"", "Try \"\"", "Try \"x"] {
            let screen = SCREEN_EMPTY.replace("❯ \n─", &format!("❯ {t}\n─"));
            assert_eq!(input_box_state(&screen), InputBox::Text(t.into()), "{t}");
        }
    }

    #[test]
    fn input_box_without_prompt_mark_is_unreadable() {
        // a line between the two rules that does not start with ❯ (the `!` of bash mode, …) cannot be read (do not send)
        let bang = SCREEN_EMPTY.replace("❯ \n─", "! ls\n─");
        assert!(matches!(input_box_state(&bang), InputBox::Unreadable(_)));
        let empty = SCREEN_EMPTY.replace("❯ \n", "");
        assert!(matches!(input_box_state(&empty), InputBox::Unreadable(_)));
        // a screen without rules has no input box (send as before)
        assert_eq!(input_box_state("$ ls\n"), InputBox::Missing);
    }
}
