# Config

The personal config is one TOML file. `bnt` reads only one of: `BANTO_CONFIG`, else
`$XDG_CONFIG_HOME/banto/config.toml`, else `~/.config/banto/config.toml`. Without the file every default applies.

A value comes from the environment first, then the config, then the default.

The keys, their meaning and their defaults are not copied here:

- `bnt help config` (the source of truth; `--json` for programs)
- `share/config.example.toml` (the template with comments; `bnt help config` prints a short version)
- `bnt help ask-rules` (the always-ask kinds that `[ask]` can remove)
- `bnt doctor` (the values it read, and NG with a line number for an unknown key)

## The user's screen

`[ui] addresses` is the list of addresses (`host:port`) the user's screen is served at, for example
`["127.0.0.1:8080", "host.example:8443"]`. `bnt hook pre-tool` denies requests to them from the Bash of the banto,
leads, workers and reviewers, reads included: the page holds the token that writes the user's answers. `127.0.0.1`,
`localhost` and `[::1]` count as one host, and the case of a host does not matter. Without the key there is no check. No
environment variable sets it. A value of another form is an NG line in `bnt doctor`.

## The agent

`[agent]` says what the roles run on:

- `kind` (`BANTO_AGENT_KIND`): `claude` (Claude Code; the default) or `codex` (the Codex CLI, for leads, workers and
  reviewers in terminals). The banto runs on Claude Code either way.
- `codex_model` (`BANTO_CODEX_MODEL`): the model of the roles on codex, passed as `--model`. Without it (or empty),
  codex's own default. `[models]` is for Claude Code only.

Setting up codex: [run the roles on Codex CLI](../how-to/codex.md).
