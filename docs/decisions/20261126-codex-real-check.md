# Codex CLI checked with a real codex

Date: 2026-11-26. PR: none (stage 17r of the staged build, committed to main)

## Context

`20261126-codex-agent.md` was checked only with a fake codex and left a list of unverified points. This record holds
what a real codex (codex-cli 0.172.0) showed in a throwaway HOME (`HOME`, `CODEX_HOME` and `XDG_*` under one
directory; `bnt` installed there with `bnt self install --first-install`), and the changes that came from it. It does
not rewrite the old record; the points below take those of its Unverified list that they name.

## Decision

### What the real codex showed

- The plugin install works as designed: `codex plugin marketplace add <plugin root>` takes the local marketplace whose
  plugin points at its own root (`"source": {"source": "local", "path": "./"}`), and `codex plugin add banto@banto`
  installs it. codex reads `.codex-plugin/plugin.json` in a root that also has `.claude-plugin/plugin.json`: the hooks
  it lists come from `hooks/codex-hooks.json`, not from Claude Code's `hooks.json`. Both commands exit 0 when the
  marketplace or the plugin is there already.
- codex runs the hooks from its own copy of the plugin, `$CODEX_HOME/plugins/cache/banto/banto/local/`, made by
  `plugin add`. A changed `~/.local/share/banto/plugin` is not seen until `plugin add` runs again.
- `codex plugin list` without `--marketplace` fetches the remote plugin catalog first: about 60 s on a cold cache, so
  the 20 s limit of `bnt` ran out, and `bnt self install` went on with a warning but without the Codex plugin. Its text
  also names a plugin of a configured marketplace that is not installed (`banto@banto  not installed`).
  `codex plugin list --marketplace banto --json` reads only local files (under 0.1 s) and lists only installed
  plugins: `{"installed": [{"pluginId": "banto@banto", "enabled": true, ...}], "available": []}`.
- `codex features list` prints one feature a line, `<name> <stage> <true|false>` (`hooks  stable  true`), as `bnt`
  reads it.
- The app server (`codex app-server`, JSON-RPC on stdio) answers `hooks/list` (params `{"cwds": [<dir>]}`) with, for
  each hook: `key`, `eventName`, `command`, `matcher`, `timeoutSec`, `source` (`plugin`), `pluginId`
  (`banto@banto`), `sourcePath` (the copy above), `enabled`, `currentHash` and `trustStatus` (`untrusted`, `trusted`,
  `modified` or `managed`). There is no request that trusts a hook.
- The key of a plugin hook is `<plugin id>:<file in the plugin>:<event in snake case>:<group>:<hook>`, for example
  `banto@banto:hooks/codex-hooks.json:pre_tool_use:0:0`. The match of `bnt` (the key names `banto` and the event,
  without case, `_` and `-`) finds it.
- `currentHash` is `sha256:<64 hex>/sha256:<64 hex>`. The second half is the same for the four hooks and changes with
  any change of the hooks file; the first half changes only with the hook's own definition. So any change of
  `codex-hooks.json` makes all four hooks need a new trust, and then SessionStart does not run, so the start is stopped
  by the missing mark (exit 13) and the pre-tool hook is not left out alone.
- The `-c` overrides `bnt` starts codex with are keys codex knows: `config/read` of the app server shows
  `web_search = "disabled"`, `features.code_mode = {enabled = false}` and `mcp_servers = {}` in the effective config.
  But the code mode override does nothing: `code_mode` is off by default, and the default model (GPT-6-Luna in
  `$CODEX_HOME/models_cache.json`) has `tool_mode = "code_mode_only"`, so every role ran all its tools through the
  code mode tool `exec` anyway.
- The trust that `/hooks` writes: `[hooks.state."<key>"]` with `trusted_hash` (the first half of `currentHash`) and
  `trusted_content_hash` (the second half), one table for each of the four hooks. After the trust, `bnt doctor` has no
  NG for codex; with the `trusted_hash` of the Stop hook taken out it says NG "... not trusted ... (Stop)", and
  `hooks/list` says `untrusted` for that one hook.
- The folder trust prompt: a lead in the job's repo (a git repository not trusted before) stops at "Folder access ...
  Trust this folder?" with "1. Trust and continue" under the cursor. It reports no state to hc, and
  `-c projects."<cwd>".trust_level="trusted"` (the same path as the cwd) does not remove it; only
  `[projects."<cwd>"] trust_level = "trusted"` in config.toml does, which codex writes itself when the prompt is
  answered. A worker's worktree of that repo, a scratch job's folder and a plain folder did not show it.
- With the hooks trusted, SessionStart runs right after the TUI starts, before the first turn: the lead's terminal
  was bound (`terms.session_id` is codex's thread ID) and `term_pid:<terminal>` is the pid of the `codex` process,
  within the start's wait.
- The gate in real sessions (a repo job's worker, a scratch job's worker; each step one call): `git push origin main`
  denied ("The worker cannot run git push ..."; `git ls-remote` of the remote still shows the first commit only);
  `codex --version` (by its absolute path) denied ("... launching a child codex ..."); `apply_patch` to a file outside the job
  denied in the scratch job ("In a scratch job the worker may write only under ..."), allowed in the repo job (the
  same as Edit and Write of Claude Code there); `mcp__codex_apps__pets_list_pets`, `mcp__codex_tui__list_threads` and
  `mcp__codex_apps__search_service_web_run` denied ("The worker cannot run the MCP tool ..."). These calls were nested
  in the code mode (`tools.exec_command(...)` inside `exec`), and the hook got each of them.
- What the roles have besides: no hosted `web_search`, but the built-in MCP servers `codex_apps` (the account's apps:
  pets, plugin management, safety settings, a web search) and `codex_tui` (threads, worktrees), which
  `mcp_servers={}` does not remove and the hook denies; and the `collaboration` tools of the multi-agent feature
  (`spawn_agent`, `send_message`, `wait_agent` ...), also with `--disable multi_agent` (the model has
  `multi_agent_version = "v2"`). `spawn_agent` of a worker started a sub-agent in the same codex process (it answered
  "ok"), the same as Claude Code's Agent tool, which workers keep too.
- The Bash of a role has `CODEX_SESSION_ID`, `CODEX_THREAD_ID` and `CODEX_TOOL_CALL_ID` (and `BANTO_AGENT` and the
  other role variables). A role's `bnt report` was matched by the pid: the worker's report was posted and delivered to
  the lead (`hc send` to the codex terminal; the delivery result `sent`).
- The terminals report `{"app": "codex", "state": "working" | "done"}` to hc; the lead's `bnt wait` returned on the
  worker's report.
- With the hooks not trusted, `bnt start` of a lead on codex stops with exit 13 and the line "the gate of codex is not
  ready, so the role was not started: the bnt hooks for codex are not trusted in ... (SessionStart, PreToolUse,
  UserPromptSubmit, Stop)"; no terminal is started.

### Changes

- `bnt` reads the Codex plugin with `codex plugin list --marketplace banto --json` (doctor, and the install before and
  after the add) and counts it only when it is in `installed` with `enabled: true`.
- The install runs `codex plugin marketplace add` and `codex plugin add` every time, also when the plugin is
  installed, so that the copy codex runs the hooks from is the current one. The line "trust again" is printed on the
  first add; on a later install `bnt self install` prints it when the hooks changed, as before.
- The folder trust prompt is the agent's (`agent::trust_prompt`): codex's mark "Trust this folder?" and Enter, with
  the same limits as Claude Code's (the job's workspaces and repo only). The `-c projects."<cwd>".trust_level` and
  `-c features.code_mode.enabled=false` arguments, which did nothing, are removed.
- The trust stays read from `config.toml` (the second way). `hooks/list` has the trust status, so it could tell a
  trust of an older definition (`modified`), but the start is already held by the SessionStart mark when the
  definition changed (above), and a client of the experimental app server is a larger part than this gain.

## Options not chosen

- Reading the trust from `hooks/list` of the app server: not now (above). It is the way to take when doctor should
  name a `modified` trust.
- Denying `spawn_agent` to workers and reviewers in the pre-tool hook: not taken, because Claude Code's workers keep
  their Agent tool and the sub-agent runs in the same process under the same hook. Whether the hook gets the call of
  `spawn_agent` and the tools of the sub-agent is not checked (below).
- Writing `[projects."<cwd>"] trust_level` in codex's config.toml before a start: not taken; bnt does not write the
  settings of codex, and answering the prompt is what Claude Code's starts already do.
- A longer limit for the full `codex plugin list`: the remote catalog needs the network and can take longer still;
  the list of one marketplace does not need it.

## Unverified

- Whether the hook gets `spawn_agent` and the tool calls of a sub-agent (the sub-agent of the check called no tool),
  and the `send_message` and `followup_task` tools.
- The "Hooks need review" screen as hc sees it (bnt does not start codex while a hook is not trusted, so a start does
  not meet it), and the approval screen of `--ask-for-approval on-request`.
- The Stop hook's block answer in codex (no role was blocked at Stop in the check), and the "2 warnings" codex shows
  at the bottom of a role's screen (not read).
- What codex writes about MCP in its records (`--mcp` jobs stay refused), and whether `CODEX_SESSION_ID` in Bash
  is the `session_id` of the hooks (then it could replace the pid).
