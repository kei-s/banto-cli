# The agent adapter

Date: 2026-11-25. PR: none (stage 12 of the staged build, committed to main)

## Context

bnt was built on Claude Code alone: finding and starting `claude`, its arguments and environment, the variables it puts
in its hooks and Bash, its settings file and plugin, its tool names and its screen were spread over `launch.rs`,
`names.rs`, `hook.rs`, `pretool.rs`, `settings_hooks.rs`, `hc.rs` and others. The owner chose to stop assuming Claude
and to put what depends on the coding agent behind one boundary, while Claude Code stays the only supported agent.
The behavior must not change.

## Decision

- The boundary is `src/agent/`. `src/agent/mod.rs` holds `AgentKind` (a `word_enum!` with one variant, `Claude =>
  "claude"`) and the functions the rest of the crate calls (`bin`, `role_args`, `role_env`, `banto_args`,
  `caller_pid`, `session_id_var`, `input_box`, `install_plugin`, `doctor` and the others). Each one takes the kind
  and is a `match` with no catch-all arm, so a second kind does not compile until every place that depends on the
  agent has an answer for it. The Claude Code code is in `src/agent/claude/` (`mod.rs`, `tools.rs`, `settings.rs`).
  Outside `src/agent/`, only the kept names below and the messages name Claude Code's files, variables or tools.
- The kind comes from `[agent] kind` in the config, or `BANTO_AGENT_KIND` (environment > config > default `claude`).
  An unknown value in the environment is exit 2; in the config file it is an NG line of doctor and the default is
  used. doctor shows the kind in effect, and `bnt help config --json` has it as `agent_kind`.
- What bnt starts (the agent's path, arguments and environment, the SDK banto, the plugin and settings commands, the
  doctor lines) uses the kind of the config. `Launch` carries it, so a role is started with one kind from the check of
  the binary to the `hc run`. What bnt reads from an agent that is already running (the environment of its hooks and
  Bash, a hook input, a terminal screen) uses `agent::RUNNING`, which is Claude: only Claude Code's plugin carries the
  hooks of bnt, and a second kind needs a way to tell which agent runs a session (for example a variable bnt sets at
  launch) before that can change. Hooks do not read the config for it, so they cost no more than before.
- Kept as they are, because they are stored values, places or names that users and tests set: `~/.claude/banto/`
  (bnt's own place, next to the plugin), `BANTO_CLAUDE_BIN`, `BANTO_CLAUDE_PROJECTS_DIR`, `BANTO_DEV_CLAUDE_PID` and
  `BANTO_DEV_CLAUDE_TTY`, the always-ask ID `claude-home-deploy`, the ledger (`convs.cc_version` and the schema), the
  `app=claude-code` of the status OSC, `sdk-host/` (the Agent SDK host is Claude's SDK entry), the error messages and
  the old decision records.
- Docs, `bnt help` and the config descriptions say "the agent" or "the coding agent" in general text, and "Claude
  Code: …" where a step is Claude's own. README and the banto's guide say which agents are supported.
- What only Claude has, and how a second kind will be handled. These are rules for when a kind is added; there is no
  capability table in the code yet, because every caller today only gets Claude's answers:
  - The approval gate (the PreToolUse hook `bnt hook pre-tool`, `[[guard]]`, the read-only allowlist of scratch jobs).
    An agent without a gate is not started in a role that needs one (workers, reviewers, scratch jobs, jobs with
    `[[guard]]`): `bnt start` and `bnt worker` stop with exit 13 and say the agent has no gate, and doctor shows an NG.
    Whether such an agent may run read-only or only inside a worktree is asked of the owner when the kind is added.
  - The stop notice (the Stop hook). A terminal agent uses the hc state (done, idle) instead; a host agent has its host
    tell bnt over the socket.
  - Asking with buttons (AskUserQuestion and its PostToolUse hook). An agent without it asks only through the ledger
    (`[ask] channel = "ledger"`, `bnt ask`); `dialog` in the config is an NG for it.
  - How the hooks are put in (the plugin, `--plugin-dir`, settings.json). Each kind's adapter knows its own way; a kind
    without hooks makes `bnt hook install-plugin` and `sync-settings` print one "not used" line and exit 0.
  - Where it starts (`[launch] surface`): `term` and the Agent SDK host for Claude. Another kind gets its own host (its
    SDK, or a protocol host such as ACP) or only `term`; `surface = "sdk"` for a kind with no host is exit 2.
  - The caller's pid and the session ID (`CLAUDE_PID`, `CLAUDE_CODE_SESSION_ID`). Each adapter reads its own; a kind
    that puts none in the environment falls back to walking up the parents.

### Guide changes

| guide | what changed | why it is not a command, a hook or a check |
|---|---|---|
| `share/docs/banto.md` | a "Supported agents" line; "the agent" for claude in the general sentences; the permission mode bullet starts with "Claude Code:" | it tells the banto what it runs on; nothing to enforce |
| `share/docs/lead.md`, `lead-finish.md` | "the agent" for claude in the general sentences | only words; the rules themselves do not change |

The guides keep `claude` where it is the command the pre-tool hook stops (launching `claude`) and where it names
Claude Code's own files (`CLAUDE.md`, `~/.claude`).

## Options not chosen

- A trait (`trait Agent` with `struct Claude`, passed as `&dyn Agent`): adding a kind would be only a new file, but
  with one kind it adds an abstraction no caller needs, threads a trait object through `Launch`, the SDK host and the
  hooks, and default methods would let a new kind miss a decision without a compile error.
- Only moving the Claude code into `src/agent/claude.rs`, with callers calling it directly: the smallest diff, but the
  boundary would be weak (every caller would change when a kind is added) and the config key would select nothing.
- A capability table in the code now (`Caps` with the gate, the stop notice, asking and hooks as enums): every caller
  would read only Claude's values, so it is written above as rules and is built with the second kind.
- Moving bnt's place out of `~/.claude/banto/` or renaming the Claude variables: that changes install, rollback and
  what users set, which is not this change.

## Unverified

- No second kind was tried, so the boundary is checked only by Claude going through it with the same results.
- The rules for an agent without a gate, without a Stop hook or without buttons are not built or tested.
- ACP and other SDK hosts were not looked at for this change.
