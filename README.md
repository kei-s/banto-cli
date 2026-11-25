# banto-cli

`bnt` is a single Rust binary: the ledger and command line for running many coding agents.
Supported agents: Claude Code (others planned).
The user talks only to one agent session, the banto. The banto hands each job to a lead; the lead splits it into
tasks for workers (and reviewers) and asks the user, through the banto, only for judgments that are hard to undo, such
as a merge or an install. The roles and words are in [docs/explanation/overview.md](docs/explanation/overview.md); the list of docs is
[docs/README.md](docs/README.md).

It has been checked on macOS only. The screen for answering questions is a separate app (the UI app);
`bnt` works without it.

## What an install changes

| what | how it changes | how to undo |
|---|---|---|
| `~/.claude/banto/` | `bin/bnt` (a symlink to a version), `bin/bnt-stats`, `bin/bnt-install` (only from source), `bin/bnt-rollback`, the guides (`*.md`), the Claude Code plugin with the `bnt` hooks (`plugin/`) and `sdk-host/` | `sh ~/.claude/banto/bin/bnt-rollback` goes back one version. To stop using banto, remove this folder and the plugin |
| Claude Code plugins (user scope) | installs and enables the `banto` plugin, which carries the hooks (the watcher, session start, stop, pre-tool) | `claude plugin` can disable or remove it |
| `~/.claude/settings.json` | removes `bnt` hooks written there by hand, because the plugin already runs them. Other hooks and keys stay | — |
| `~/.local/share/banto/releases/` | the binary, guides and plugin of each version, and `history` (the record of installs and rollbacks) | old versions are pruned by the next install |
| `~/.local/state/banto/` | the state root: the ledger `banto.db`, its backups and the jobs' worktrees (made by the first `bnt` command) | `bnt-rollback --restore <backup>` puts the ledger back from a backup |

The places are fixed. Only the personal config looks at the environment: `BANTO_CONFIG`, else
`$XDG_CONFIG_HOME/banto/config.toml`, else `~/.config/banto/config.toml`. Install does not touch the personal config.

## What you need first

| tool | used for | if missing |
|---|---|---|
| Herdr and `hc` | the terminals of the banto, leads, workers and reviewers (`hc run`). Looked for at `BANTO_HC_BIN`, then `hc_bin` in the config, then `~/.local/bin/hc`, then `hc` on `PATH` | jobs cannot start; `bnt doctor` reports NG |
| Claude Code (`claude`), logged in | every role | starting a role fails |
| `gh`, logged in (`gh auth status`) | PRs, merges, waiting for checks | `bnt pr`, `bnt merge` and `bnt sync` fail with exit 13 |
| `git`, and a repository on GitHub with `origin` | worktrees and branches | jobs of that repository cannot start |
| `node` 26.13.1 or later, with its `npm` next to it | `sdk-host` (the Agent SDK host; npm installs the SDK when you install `bnt`). Looked for at `BANTO_NODE_BIN`, then `mise which node`, then `node` on `PATH` | the install stops with `ng-build` |
| [mise](https://mise.jdx.dev/) and Rust (only to build from source) | the pinned Rust and node (`mise.toml`) | the build fails |
| `sqlite3` | the approval check of an install from source (`scripts/bnt-install`) and `bnt-rollback --restore` (or `BANTO_SQLITE3_BIN`) | they stop with a fix line (a first install and `bnt self install` need none) |

If your login shell is fish, set `shell = "/bin/zsh"` (or bash) in the personal config: `bnt` starts terminals with
`$SHELL -lic`.

## Getting started

The release is for macOS on Apple silicon (aarch64-apple-darwin). Linux is not checked yet.

1. Check the tools: `command -v hc`, `claude --version`, `gh auth status`, `node --version`. Each prints a path, a
   version or "Logged in".
2. Install for the first time (only when there is no ledger yet). The installer only downloads the archive, checks its
   sha256 and puts `bnt` in a throwaway folder (it does not change `PATH` or your shell files); `bnt self install`
   then installs it into `$HOME`:

   ```sh
   d=$(mktemp -d)
   curl -LsSf https://github.com/kei-s/banto-cli/releases/latest/download/banto-cli-installer.sh | BANTO_CLI_UNMANAGED_INSTALL="$d" sh
   "$d/bnt" self install --first-install
   ```

   After the smoke test it prints `Installed: <hash> (previous version: none, smoke test OK, ...)` and then the
   output of `bnt version`, `bnt doctor` and `bnt status --brief`.

   From source instead (needs mise and Rust):

   ```sh
   git clone https://github.com/kei-s/banto-cli.git && cd banto-cli
   mise trust && mise install
   mise run install -- --first-install
   ```

3. Check: `~/.claude/banto/bin/bnt doctor`. Follow the fix on any `NG:` line.
4. Optional: write the personal config. Without one every default applies and every always-ask kind is asked.

   ```sh
   mkdir -p ~/.config/banto && ~/.claude/banto/bin/bnt help config > ~/.config/banto/config.toml
   ```

   `bnt doctor` shows the values it read; `bnt help config` and `bnt help ask-rules` explain the keys and the
   always-ask kinds.
5. Start the banto. Claude Code: in a Herdr terminal, start `claude --permission-mode auto` in the folder you use for
   the banto and ask it to run `~/.claude/banto/bin/bnt banto register` (from claude's Bash tool, so that the
   registration has claude's pid). It prints `Registered as the banto: terminal <name>. Unanswered: 0`. To talk to
   the banto on the screen app instead, run `~/.claude/banto/bin/bnt banto start --sdk` from a shell.

Then talk to the banto about a job. If something does not work, `bnt help stuck`. All commands: `bnt help`; the steps
of a phase: `bnt help <phase>`.

Not checked yet: these steps on a machine other than the author's, and the label `banto.role=banto` on the banto's
terminal (`share/docs/banto.md`).

## Install and rollback later

- A newer release: make the update one job, and when the banto has answered it with `--approve install`, run the same
  two lines with `"$d/bnt" self install --approved <message ID> --job <job>` (the answer is checked on a copy of the
  ledger before anything switches).
- From source: after the first install, a lead installs a merged change after the user approves it
  (`--approve install`); the steps are `bnt help install`. To install your local HEAD: `mise run install` (`--dirty`
  for uncommitted changes).
- `scripts/bnt-install` builds in a throwaway worktree and switches only when the smoke test and the ledger copy check
  pass; otherwise nothing changes.
- `sh ~/.claude/banto/bin/bnt-rollback --list` shows the versions; `bnt-rollback` goes back one version, or to
  `<hash>`. A ledger backup goes back with `--restore <backup>`, never with `cp`.
- The details are in `bnt self install --help` and at the top of `scripts/bnt-install` and `scripts/bnt-rollback`.

## Development

The rules and commands are in [AGENTS.md](AGENTS.md). Run `mise trust && mise install` once and `mise run ci` before
every commit. See [CONTRIBUTING.md](CONTRIBUTING.md) to send a change.

## License

Licensed under the MIT license ([LICENSE](LICENSE) or <https://opensource.org/licenses/MIT>).

## Third-party terms

banto-cli is MIT-licensed, but `sdk-host` depends on `@anthropic-ai/claude-agent-sdk`, which is not open source: it is
© Anthropic PBC and its use is governed by Anthropic's
[Commercial Terms of Service](https://www.anthropic.com/legal/commercial-terms) and the
[Claude Code legal agreements](https://code.claude.com/docs/en/legal-and-compliance). This repository does not include
the SDK; it is downloaded from npm when you install `sdk-host`, and you must use your own Anthropic API key or
supported credentials.

## Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you shall be licensed under the MIT license,
without any additional terms or conditions.

See [CONTRIBUTING.md](CONTRIBUTING.md).
