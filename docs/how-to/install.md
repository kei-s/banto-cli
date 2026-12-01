# Install banto

How to install `bnt` the first time, from a release or from source, and what the install changes. To install a newer
version later, or to go back, see [update and roll back](update-and-rollback.md).

## What you need first

| tool | used for | if missing |
|---|---|---|
| `hc` ([herdr-core](https://herdr.dev/core/)) | the terminals of the banto, leads, workers and reviewers (`hc run`). Looked for at `BANTO_HC_BIN`, then `hc_bin` in the config, then `~/.local/bin/hc`, then `hc` on `PATH` | jobs cannot start; `bnt doctor` reports NG |
| a supported coding agent: Claude Code (`claude`), logged in | every role (the banto always; the others unless `[agent] kind = "codex"`, [run the roles on Codex CLI](codex.md)) | starting a role fails |
| `gh`, logged in (`gh auth status`) | PRs, merges, waiting for checks | `bnt pr`, `bnt merge` and `bnt sync` fail with exit 13 |
| `git`, and a repository on GitHub with `origin` | worktrees and branches | jobs of that repository cannot start |
| `node` 26.13.1 or later, with its `npm` next to it | `sdk-host` (the Agent SDK host; npm installs the SDK when you install `bnt`). Looked for at `BANTO_NODE_BIN`, then `mise which node`, then `node` on `PATH` | the install stops with `ng-build` |
| [mise](https://mise.jdx.dev/) and Rust (only to build from source) | the pinned Rust and node (`mise.toml`) | the build fails |
| `sqlite3` | `bnt-rollback --restore` (or `BANTO_SQLITE3_BIN`) | it stops with a fix line (an install needs none) |

Check them: `command -v hc`, `claude --version`, `gh auth status`, `node --version`. Each prints a path, a version or
"Logged in".

`bnt` needs only `hc`. The Herdr app is not needed; if it runs, banto's terminals show up in its tabs. `bnt` does not
read the settings of hc (`~/.config/herdr-core/config.toml`).

If your login shell is fish, set `shell = "/bin/zsh"` (or bash) in the personal config: `bnt` starts terminals with
`$SHELL -lic`.

## Install the first time

Do this only when there is no ledger yet. The release is for macOS on Apple silicon (aarch64-apple-darwin). Linux is
not checked yet.

Run one line:

```sh
curl -fsSL https://github.com/kei-s/banto-cli/releases/latest/download/install.sh | sh
```

`install.sh` belongs to one release. It downloads the shell installer of that release, checks it against the sha256
written in `install.sh`, and runs it. The installer downloads the archive, checks its sha256 and puts `bnt` in a
throwaway folder (it does not change `PATH` or your shell files). Then `install.sh` runs
`bnt self install --first-install`, which installs it into `$HOME`, and removes the throwaway folder. If there is a
ledger (`~/.local/state/banto/banto.db`) or an installed `bnt` already, it stops before it downloads anything (exit 2)
and prints the line for an update ([update](update-and-rollback.md#install-a-newer-release)).

The same steps by hand:

```sh
d=$(mktemp -d)
curl -LsSf https://github.com/kei-s/banto-cli/releases/latest/download/banto-cli-installer.sh | BANTO_CLI_UNMANAGED_INSTALL="$d" sh
"$d/bnt" self install --first-install
```

After the smoke test it prints `Installed: <hash> (previous version: none, smoke test OK, ...)` and then the output of
`bnt version`, `bnt doctor` and `bnt status --brief`.

From source instead (needs mise and Rust):

```sh
git clone https://github.com/kei-s/banto-cli.git && cd banto-cli
mise trust && mise install
mise run install
```

`scripts/install.sh` builds HEAD in a throwaway worktree and runs `bnt self install` of the built `bnt`. With no
approval arguments, it takes a HOME with no ledger (`~/.local/state/banto/banto.db`) and no installed `bnt`
(`~/.local/share/banto/bin/bnt`, or `~/.claude/banto/bin/bnt` from before the move) as a first install, the same as
`--first-install`. If either one is there, it stops before the build (exit 2) and prints the arguments to use. The
flags are in `bnt self install --help` and at the top of `scripts/install.sh`.

The install calls the installed `bnt` by its absolute path, so it does not need `~/.local/share/banto/bin` on `PATH`.

## Check the install

Run `~/.local/share/banto/bin/bnt doctor`. Follow the fix on any `NG:` line.

## Write the personal config

This is optional. Without a config every default applies and every always-ask kind is asked.

```sh
mkdir -p ~/.config/banto && ~/.local/share/banto/bin/bnt help config > ~/.config/banto/config.toml
```

`bnt doctor` shows the values it read. The keys are in the [config reference](../reference/config.md).

## What an install changes

| what | how it changes | how to undo |
|---|---|---|
| `~/.local/share/banto/` | `bin/bnt` (a symlink to a version), `bin/bnt-stats`, `bin/bnt-rollback`, the guides (`*.md`), the Claude Code plugin with the `bnt` hooks (`plugin/`), `sdk-host/`, and `releases/`: the binary, guides and plugin of each version and `history` (the record of installs and rollbacks) | `sh ~/.local/share/banto/bin/bnt-rollback` goes back one version; old versions are pruned by the next install. To stop using banto, remove this folder and the plugin |
| `~/.claude/banto/` | the place of versions before the move: an install removes what `bnt` made there ([move from ~/.claude/banto](update-and-rollback.md#move-from-claudebanto)) | — |
| Claude Code plugins (user scope) | installs and enables the `banto` plugin, which carries the hooks (the watcher, session start, stop, pre-tool) | `claude plugin` can disable or remove it |
| `~/.claude/settings.json` | removes `bnt` hooks written there by hand, because the plugin already runs them. Other hooks and keys stay | — |
| `~/.local/state/banto/` | the state root: the ledger `banto.db`, its backups and the jobs' worktrees (made by the first `bnt` command) | `bnt-rollback --restore <backup>` puts the ledger back from a backup |

The places are fixed. Only the personal config looks at the environment: `BANTO_CONFIG`, else
`$XDG_CONFIG_HOME/banto/config.toml`, else `~/.config/banto/config.toml`. Install does not touch the personal config.

## Not checked yet

These steps on a machine other than the author's, and the label `banto.role=banto` on the banto's terminal
(`share/docs/banto.md`).
