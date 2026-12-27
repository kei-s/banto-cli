# Config

The personal config is one TOML file. `bnt` reads only one of: `BANTO_CONFIG`, else
`$XDG_CONFIG_HOME/banto/config.toml`, else `~/.config/banto/config.toml`. Without the file every default applies.

A value comes from the environment first, then the config, then the default.

The keys, their meaning and their defaults are not copied here:

- `bnt help config` (the source of truth; `--json` for programs)
- `share/config.example.toml` (the template with comments; `bnt help config` prints a short version)
- `bnt help ask-rules` (the always-ask kinds that `[ask]` can remove)
- `bnt doctor` (the values it read, and NG with a line number for an unknown key)

The settings of one repository are in its own file: [the repository's file](repo-file.md).

## Permission prompts

`[permission] ui` (`BANTO_PERMISSION_UI`; true or false, default false) says whether the user may answer the permission
prompts of leads, workers and reviewers on the screen (the `ui` role) too. With false they are answered only in the
terminal. With true the terminal still shows the prompt, and the first answer counts. It works for roles on Claude Code in
a terminal.

To turn it on, write `ui = true` under `[permission]` in the config file. No agent has to be started again: the hook reads
the key at each prompt (an agent that ran before a `bnt` with this hook was installed has to be). To turn it off, write `ui = false`. The prompts that wait then leave the screen (`open_perms`) within
about a second and stay in their terminals; the banto is told once of each one that it was not told of.

While a prompt can be answered on the screen, the banto is told of it only when nobody looks or answers: after 6 seconds
when the screen has not read status for 30 seconds, else after 5 minutes (30 seconds when the prompt has a countdown). The
lead's `bnt wait` and `bnt land` do not return for it. Why:
[decision record](../decisions/20261213-answer-permission-from-screen.md).

## The agent

`[agent]` says what the roles run on:

- `kind` (`BANTO_AGENT_KIND`): `claude` (Claude Code; the default) or `codex` (the Codex CLI, for leads, workers and
  reviewers in terminals). The banto runs on Claude Code either way.
- `codex_model` (`BANTO_CODEX_MODEL`): the model of the roles on codex, passed as `--model`. Without it (or empty),
  codex's own default. `[models]` is for Claude Code only.

Setting up codex: [run the roles on Codex CLI](../how-to/codex.md).
