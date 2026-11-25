# hc (herdr-core) only, and agent-neutral words

Date: 2026-11-25. PR: none (stage 16 of the staged build, committed to main)

## Context

The owner said that banto needs only `hc` (herdr-core), not the Herdr app, and that banto must not assume Claude Code.
`bnt` uses only these `hc` commands for the terminals: `run`, `get`, `ls`, `send`, `keys`, `read`, `label`, `kill`,
`rm`, `schema` and `events`. The Herdr app (`herdr-app`) is called only to rename a tab, and it is skipped when it is
missing. Still, the README, the guides, the fix lines of the errors and many comments said "Herdr" ("start the banto
in a Herdr terminal", "check that Herdr is running", "the Herdr banto"), so a reader would think the app is needed.
They also said "claude" where any agent is meant ("the claude pid", "this claude").

Some Claude Code code was also outside the agent boundary of `docs/decisions/20261125-agent-adapter.md`:
`bnt self install` used `agent::claude` directly, the bundle named the plugin manifests, `bnt mcp check` and the
approval ledger read Claude Code's conversation log, and two steps for the user (`!` in a prompt,
`/reload-plugins`) were in `askdel.rs` and `guide.rs`.

## Decision

- Docs, `bnt help`, the guides, the config descriptions, the fix lines and the comments say `hc` (herdr-core) for the
  terminals: "hc terminal", "terminal banto" (a banto in an hc terminal; the other is the SDK banto), "terminal
  watcher". A fix line says what to check with `hc` (`check that hc runs (hc ls)`), from one constant in `src/hc.rs`.
  The fix for a missing `hc` points at <https://herdr.dev/core/>.
- The Herdr app stays an optional extra: when it runs, `bnt` renames the tabs and puts the `herdr.space` and
  `herdr.tab` labels, so banto's terminals show up in its tabs. The docs say: the Herdr app is not needed; if it runs,
  banto's terminals show up in its tabs.
- `bnt doctor` checks `hc` as before (`hc --version`, `hc schema`). It does not read the settings of hc
  (`~/.config/herdr-core/config.toml`; another tool's settings) and does not call `hc server status` (its output was
  not checked on this machine, so it is not added).
- The config key `[herdr] status_osc` and `BANTO_HERDR_STATUS_OSC` keep their names: users set them, and the status
  OSC is read by hc (herdr-core) too. The stored values keep their names as well (`claude-home-deploy`,
  `registered-claude-gone`, `convs.cc_version`, `app=claude-code`, `BANTO_CLAUDE_*`).
- The supported agents are said in one line in three places: the README, the head of `bnt help` and
  `share/docs/banto.md` ("Supported agents: Claude Code"). Other text says "the agent" or "the coding agent", and
  "Claude Code: …" where a step is Claude's own. No second agent is added.
- The Claude Code code outside `src/agent/` moves behind `agent::` functions: the plugin paths and the environment
  that `bnt self install` passes to the agent, the plugin manifests of the bundle, the reading of the conversation
  log (`bnt mcp check` and the button answers of the approval ledger), the run-by-hand hint of `bnt ask-delete` and
  the restart line of an install.
- The README and the docs describe one way to start the banto: start the agent in an `hc` terminal and run
  `bnt banto register` in it (the owner's decision). The ways that start it on the Agent SDK host (`bnt banto start
  --sdk`, `--take-over`) are not written as start steps there; the code, `bnt help` and the reference entries keep
  them.
- `scripts/check-layers.sh` also fails when a file under `src/` outside `src/agent/` names `agent::claude` (on a line
  that is not a comment). Tests may name it: they hold the fakes of the agent.

### Guide changes

| guide | what changed | why it is not a command, a hook or a check |
|---|---|---|
| `share/docs/banto.md` | "terminal banto" for "Herdr banto" (four places); "Supported agents: Claude Code" without "others planned"; "CLAUDE.md or AGENTS.md" | only words; the rules themselves do not change |
| `share/docs/ask-rules.md`, `brief.md`, `lead-finish.md` | "CLAUDE.md or AGENTS.md" (or "CLAUDE.md, AGENTS.md or README") where the project's own instructions are meant | only words: the file name of the project's instructions depends on the agent |

## Options not chosen

- Remove the Herdr app support (the tab rename and the `herdr.space` and `herdr.tab` labels): it costs nothing when the
  app is missing, and users of the app would lose the tabs.
- Rename `[herdr] status_osc` to a neutral key: it would break the configs that set it, for a word only.
- Read `~/.config/herdr-core/config.toml` in doctor (for example `notes`): it is another tool's settings, and `bnt`
  already treats hc notes as data in the guides.
- Add a second agent (for example Codex CLI) now: the approval gate for an agent without one must be decided by the
  owner first, and a real one cannot be tried here (only fakes).
- A clippy `disallowed_*` rule for the boundary: clippy cannot ban a module path by the place of the file that uses
  it, and the layers check already reads `src/` in the same way.

## Unverified

- The output and the exit code of `hc server status` were not read, so doctor does not check whether the hc server
  runs.
- A real Herdr app with banto's terminals in its tabs was not tried after this change (the fake `herdr-app` was).
