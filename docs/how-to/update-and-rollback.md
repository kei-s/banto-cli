# Update and roll back

How to install a newer version after the first install, and how to go back. The first install is in
[install](install.md).

## Install a newer release

Make the update one job. When the banto has answered its question with `--approve install`, run the same lines as the
first install, but end with the approved message and the job:

```sh
d=$(mktemp -d)
curl -LsSf https://github.com/kei-s/banto-cli/releases/latest/download/banto-cli-installer.sh | BANTO_CLI_UNMANAGED_INSTALL="$d" sh
"$d/bnt" self install --approved <message ID> --job <job>
```

The answer is checked on a copy of the ledger before anything switches.

## Install from source

After the first install, a lead installs a merged change after you approve it (`--approve install`); the lead's steps
are `bnt help install`. To install your local HEAD yourself: `mise run install` (`--dirty` for uncommitted changes).

`scripts/install.sh` builds the commit in a throwaway worktree and runs `bnt self install` of the built `bnt`, which
switches only when the smoke test and the ledger copy check pass; otherwise nothing changes. It refuses a commit that
is older than the current version (an ancestor of it; `--force` installs it anyway). A commit from before
`scripts/install.sh` ran `bnt self install` cannot be installed this way, even with `--force`: go back to such a
version with `bnt-rollback`. After that, the install line of that version's `bnt next` does not work; install from a
newer checkout.

## Roll back

- `sh ~/.claude/banto/bin/bnt-rollback --list` shows the versions.
- `sh ~/.claude/banto/bin/bnt-rollback` goes back one version; `bnt-rollback <hash>` goes to that version.
- A ledger backup goes back with `bnt-rollback --restore <backup>`, never with `cp`.

The details are in `bnt self install --help` and at the top of `scripts/install.sh` and `scripts/bnt-rollback`.
