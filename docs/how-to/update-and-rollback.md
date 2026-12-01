# Update and roll back

How to install a newer version after the first install, and how to go back. The first install is in
[install](install.md).

## Install a newer release

Make the update one job. When the banto has answered its question with `--approve install`, run the same line as the
first install, with the approved message and the job before `sh`:

```sh
curl -fsSL https://github.com/kei-s/banto-cli/releases/latest/download/install.sh | BANTO_INSTALL_APPROVED=<message ID> BANTO_INSTALL_JOB=<job> sh
```

`install.sh` then runs `bnt self install --approved <message ID> --job <job>`. Give both variables or neither: one
without the other stops before the download (exit 2).

The same steps by hand:

```sh
d=$(mktemp -d)
curl -LsSf https://github.com/kei-s/banto-cli/releases/latest/download/banto-cli-installer.sh | BANTO_CLI_UNMANAGED_INSTALL="$d" sh
"$d/bnt" self install --approved <message ID> --job <job>
```

The answer is checked on a copy of the ledger before anything switches.

## Install from source

After the first install, a lead installs a merged change after you approve it (`--approve install`); the lead's steps
are `bnt help install`. To install your local HEAD yourself: `mise run install -- --approved <message ID> --job <job>`
(`--dirty` for uncommitted changes). Without the approval arguments it stops before the build (exit 2), because a
ledger or an installed `bnt` is there.

`scripts/install.sh` builds the commit in a throwaway worktree and runs `bnt self install` of the built `bnt`, which
switches only when the smoke test and the ledger copy check pass; otherwise nothing changes. It refuses a commit that
is older than the current version (an ancestor of it; `--force` installs it anyway). A commit from before
`scripts/install.sh` ran `bnt self install` cannot be installed this way, even with `--force`: go back to such a
version with `bnt-rollback`, which warns about it. After that, the install line of that version's `bnt next` does not
work; install from a newer checkout.

## Move from ~/.claude/banto

Versions before the move kept `bnt` in `~/.claude/banto/`; now it is in `~/.local/share/banto/` (next to
`releases/`). The first install of a newer version moves it, with no step of yours:

- It puts every part in `~/.local/share/banto/`, takes the plugin's marketplace out and adds it again from the new
  root (Claude Code: `claude plugin marketplace remove banto`, then `add`), and removes the `bnt` hooks of either place
  from `~/.claude/settings.json`.
- It removes from `~/.claude/banto/` only what `bnt` made there (the binary links, `bnt-rollback`, the guides, the
  plugin's files, `sdk-host/bin/bnt-sdk-host`), then the folder when it is empty. A file you put there stays: the
  install lists it with a fix line, and `bnt doctor` reports NG until you move it and remove the folder (the next
  install moves nothing again). No symlink is left at the old place.
- Its last line says to restart the running banto, leads and workers: they still have the guides and hooks of the
  old place, which is gone.

## Roll back

- `sh ~/.local/share/banto/bin/bnt-rollback --list` shows the versions.
- `sh ~/.local/share/banto/bin/bnt-rollback` goes back one version; `bnt-rollback <hash>` goes to that version.
- A ledger backup goes back with `bnt-rollback --restore <backup>`, never with `cp`.

`bnt-rollback` refuses a version from before the move (exit 1, nothing switched): that version looks for its guides,
hooks and plugin in `~/.claude/banto/`.

### Go back to a version from before the move

That version's own `bnt self install` puts back `~/.claude/banto/`. It needs an install approval like any install:
make the rollback one job, and have the banto get `--approve install` for it.

1. Claude Code: `claude plugin marketplace remove banto`, so that the old version adds the plugin again from
   `~/.claude/banto/plugin`.
2. `~/.local/share/banto/releases/<hash>/bnt self install --approved <message ID> --job <job> --force` (`<hash>` from
   `bnt-rollback --list`). It installs under the name of its build.
3. Remove the parts of the new place (keep `releases/`): `rm -r ~/.local/share/banto/bin ~/.local/share/banto/plugin
   ~/.local/share/banto/sdk-host ~/.local/share/banto/*.md`.
4. Restart the running banto, leads and workers.

The next install of a newer version moves everything again.

The details are in `bnt self install --help` and at the top of `scripts/install.sh` and `scripts/bnt-rollback`.
