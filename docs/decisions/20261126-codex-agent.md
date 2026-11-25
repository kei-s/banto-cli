# Codex CLI as the second agent kind

Date: 2026-11-26. PR: none (stage 17 of the staged build, committed to main)

## Context

The agent adapter (`20261125-agent-adapter.md`) put everything that depends on the coding agent behind `src/agent/`,
with Claude Code as the only kind, and said the capability table would be built with the second kind. The owner
chose the Codex CLI (`codex`, checked with codex-cli 0.172.0) as that kind.

Codex has the same kind of PreToolUse hook as Claude Code: it reaches Bash (also unified exec), `apply_patch`, MCP
tools and the nested calls of the code mode, and it reads the same deny answer
(`hookSpecificOutput.permissionDecision = "deny"`). But its gate fails open, where Claude Code's does not:

- a hook the user has not trusted (a plugin hook is never trusted by the install) is skipped without a word, and a
  trust is lost when the hook's definition changes;
- a hook that fails, times out or prints an answer codex does not accept lets the tool through;
- `permissionDecision: "ask"` is read but not supported: the tool runs;
- hosted tools (`web_search`) do not reach the hook.

## Decision

Option 1 of the comparison below: codex in an `hc` terminal, gated by `bnt hook pre-tool` from the Codex plugin of
`bnt`, with three things added that close the open failures.

- `AgentKind::Codex` (`src/agent/codex/`). `agent::caps` is the capability table, as enums:

  | | `ask` | `surfaces` | `trust` | `mcp` |
  |---|---|---|---|---|
  | claude | `Ask` | `TermAndSdk` | `Always` | `Checked` |
  | codex | `DenyInstead` | `TermOnly` | `Reviewed` | `Refused` |

- What runs on codex (owner's decision 2): leads in a terminal, workers and reviewers, also of scratch jobs. Not on
  codex: the banto (it stays on Claude Code; Claude Code's plugin is always installed for it), a lead or banto on the
  SDK host (exit 2, the same as a wrong surface), and `--mcp` and `--artifact` jobs and their workers (exit 13: `bnt`
  cannot read the MCP state of codex from its records). `agent::may_run` stops them before anything is written.
- How codex is found and started (the owner's answer on the place): `BANTO_CODEX_BIN` (absolute), `codex` on `PATH`,
  then `$HOME/.local/bin/codex`, through the same `agent::find_bin` as claude; started by that absolute path through
  the login shell, as claude is (hc-core has no `~/.local/bin` on its `PATH`).
- The arguments: `--ask-for-approval never`, `--sandbox danger-full-access`, `--enable hooks`, and `-c` overrides that
  remove what the hook does not see: `web_search="disabled"` (kept for `--web` jobs), `features.code_mode.enabled=false`,
  `mcp_servers={}`; `projects."<cwd>".trust_level="trusted"` so the folder trust screen, which does not report blocked
  to hc, does not stop the start. `[agent] codex_model` (`BANTO_CODEX_MODEL`) is `--model`; without it codex's own
  default (owner's decision 6). Never `--dangerously-bypass-hook-trust`, by default or by config.
- No OS sandbox for any role, also not for read-only scratch jobs (owner's decision 4, "the same as Claude Code"):
  Claude Code runs in permission mode auto and is held by the hook (the allowlist of `src/roallow.rs` for scratch
  jobs) and by the start arguments that remove tools (`--disallowedTools`). codex gets the same: the hook, and the
  `-c` overrides above in place of `--disallowedTools`. A sandbox on scratch jobs alone would be a second rule that
  only one kind has, and workspace-write also makes `.git` read-only and closes the network, so its gain is small
  against the escalations it adds.
- The three additions to the gate:
  1. Before a start (`bnt start`, `reopen`, `worker`, `reviewer`), `agent::gate_ready`: the hooks feature is on with
     `--enable hooks` (`codex features list`), the four `bnt` hooks have a `trusted_hash` in `[hooks.state]` of
     `$CODEX_HOME/config.toml`, and `codex login status` exits 0 (only its exit code is read; its output is not
     shown). Else exit 13 with the fix; codex is not started.
  2. The SessionStart mark: a start counts as started only when SessionStart bound the bind and wrote the agent pid
     (an hc state alone does not count); without it in time, the terminal is stopped and the start is exit 13. And
     the hook denies every tool of a codex role whose bind has no pid in the ledger (the role is told from that pid,
     so without it every check would let the tool through).
  3. `ask` becomes `deny` on codex, with the way to ask first (`pretool::ask_json`).
  `apply_patch` goes through the same writable roots of a scratch job as Edit and Write: every path the patch adds,
  updates, deletes or moves to (`codex::patch::targets`; a patch with no path is denied).
- The hooks (owner's decision 3): the plugin root `~/.local/share/banto/plugin` gets `.codex-plugin/plugin.json`
  (`"hooks": "./hooks/codex-hooks.json"`), a local marketplace (`.agents/plugins/marketplace.json`) and
  `hooks/codex-hooks.json` with SessionStart, PreToolUse (`*`), UserPromptSubmit and Stop. It is not Claude Code's
  `hooks.json`: codex counts a field it does not know (`asyncRewake`) as a failed hook, which opens the gate. `bnt self
  install` (`bnt hook install-plugin`) adds it with `codex plugin marketplace add` and `codex plugin add banto@banto`
  when codex is found, and requires it when the roles run on codex. The user's `~/.codex/hooks.json` is not touched.
  The trust is the user's one step by hand (`/hooks` in codex); `bnt` does not write `trusted_hash` itself, because
  that would take the safety check away from the user. doctor checks the login, the feature, the plugin and the
  trust without writing anything, with the fix in each NG line.
- The trust is read from `config.toml` (the second way of the design). The first way, `hooks/list` of the app server
  with its trust status, relies on fields not yet seen in a real codex; it is decided in the next task, after looking
  at a real one. How codex computes the hash is not documented, so a trust of an older definition cannot be told
  from a current one: doctor says so in a warning, and the install says to trust again when the hooks changed.
- `BANTO_AGENT=<kind>` in every role terminal tells the hooks and the Bash of the role which agent runs there
  (`agent::running`); codex puts no session ID in its Bash, so a role command on codex is matched by the agent pid
  that SessionStart remembered. A role passes `BANTO_AGENT_KIND` on, so the roles it starts run on the same kind.

### Guide changes

| guide | what changed | why it is not a command, a hook or a check |
|---|---|---|
| `share/docs/banto.md` | the "Supported agents" line names Codex CLI for leads, workers and reviewers, says the banto runs on Claude Code, and that an `--mcp`, `--artifact` or `--surface sdk` job is started on claude | the start commands already refuse these on codex (exit 2 and 13); the line tells the banto how to start such a job instead of meeting the refusal |

## Options not chosen

| | 1: codex in a terminal + PreToolUse hook (chosen) | 2: sandbox and approval policy first, hook second | 3: `codex exec` or the app server, `bnt` answers the approvals |
|---|---|---|---|
| gate | `bnt hook pre-tool`, the same checks and tests as Claude Code | the OS sandbox (what it may write, the network) | the sandbox plus `bnt`'s answers to approval requests |
| cost | the gate fails open; closed by the three additions above | `.git` is read-only and the network is closed, so a worker's `git commit`, `cargo` and `gh` all need escalation; role-specific rules (a lead may push its branch) cannot be written as a sandbox | only what leaves the sandbox reaches `bnt`; no terminal to look into; the app server is experimental; a new host the size of `sdk-host/` |

- A sandbox on scratch jobs only (`workspace-write` with the job's reports as writable root): not taken, by the owner's
  decision 4 (above).
- `requirements.toml` managed hooks (no trust needed, cannot be turned off): needs root and a file in `/etc/codex`
  by hand.
- `--dangerously-bypass-hook-trust` when the owner allows it in the config: not taken; the trust stays a step the user
  takes.

## Unverified

Checked only with a fake codex (`tests/common/fake-codex.sh`); the real codex is checked in the next task.

- The key form of `[hooks.state]` for a plugin hook (`bnt` matches a key that names `banto` and the event in any
  spelling), and how `trusted_hash` is computed.
- Whether codex reads `.codex-plugin/plugin.json` before `.claude-plugin/plugin.json` in the same root, and whether a
  local marketplace may point at its own root (`"path": "./"`).
- Whether `-c projects."<cwd>".trust_level="trusted"` removes the folder trust screen, and whether
  `features.code_mode.enabled=false` and `mcp_servers={}` are the keys that turn those off (an unknown key is ignored
  without `--strict-config`).
- Whether SessionStart runs right after codex starts in the TUI (the start waits for it).
- Whether the "Hooks need review" screen reports blocked to hc or stops the start.
- The pid chain: that the hook and the Bash of codex have the same first non-shell ancestor (the codex process).
- The Stop hook's block answer and the SessionStart and UserPromptSubmit answers in codex's own hook schema.
- What codex writes about MCP in its records (`--mcp` jobs stay refused until then), the screen of its input box
  (delivery does not read it on codex), and the variable of its session ID in Bash, if any.
- `codex features list` output (the `hooks` line ends with `true`) and `codex plugin list` output (it names
  `banto@banto`).
