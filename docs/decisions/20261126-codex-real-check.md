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
  `web_search = "disabled"`, `features.code_mode = {enabled = false}` and `mcp_servers = {}` in the effective config,
  and `codex features list -c features.code_mode.enabled=true` turns `code_mode` on, so the table form is read.
  (`code_mode` is off by default in this version.)
- With the hooks not trusted, `bnt start` of a lead on codex stops with exit 13 and the line "the gate of codex is not
  ready, so the role was not started: the bnt hooks for codex are not trusted in ... (SessionStart, PreToolUse,
  UserPromptSubmit, Stop)"; no terminal is started.

### Changes

- `bnt` reads the Codex plugin with `codex plugin list --marketplace banto --json` (doctor, and the install before and
  after the add) and counts it only when it is in `installed` with `enabled: true`.
- The install runs `codex plugin marketplace add` and `codex plugin add` every time, also when the plugin is
  installed, so that the copy codex runs the hooks from is the current one. The line "trust again" is printed on the
  first add; on a later install `bnt self install` prints it when the hooks changed, as before.
- The trust stays read from `config.toml` (the second way). `hooks/list` has the trust status, so it could tell a
  trust of an older definition (`modified`), but the start is already held by the SessionStart mark when the
  definition changed (above), and a client of the experimental app server is a larger part than this gain.

## Options not chosen

- Reading the trust from `hooks/list` of the app server: not now (above). It is the way to take when doctor should
  name a `modified` trust.
- A longer limit for the full `codex plugin list`: the remote catalog needs the network and can take longer still;
  the list of one marketplace does not need it.

## Unverified

Not checked with the real codex yet, because the trust needs `/hooks` in the codex TUI:

- The form of `trusted_hash` in `[hooks.state]` (whether it is `currentHash` as is) and that `bnt doctor` has no NG
  after the trust.
- SessionStart right after the TUI start and the pid in the ledger, the folder trust screen with
  `projects."<cwd>".trust_level="trusted"`, and the "Hooks need review" screen.
- The gate in a session: `git push`, `apply_patch` outside the job, starting `codex`, no `web_search`, no MCP and no
  code mode tools; the pid chain of the hook and the Bash; the answers of Stop, SessionStart and UserPromptSubmit in
  codex's hook schema; the MCP state in codex's records, the input box screen and a session ID variable in Bash.
