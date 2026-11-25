# Install from source through `bnt self install`

Date: 2026-11-25. PR: none (stage 15 of the staged build, committed to main)

## Context

Since 20261125-release-with-dist.md there were two installers that did the same steps: `scripts/bnt-install` (sh,
for a source build: `mise run install` and the lead's production install after a merge) and `bnt self install` (Rust,
for a release). Two copies of the lock, the gates, the smoke test, the switch and history drift apart. The checks that
only `bnt-install` had were:

| check of `bnt-install` | where it is now |
|---|---|
| the job's repo is the same git as the repo to install (approval gate) | `bnt self install --repo` (`gate_check`) |
| a commit that is an ancestor of the current version's commit is refused (exit 3; `--force`), a diverged one warns | `bnt self install --repo --sha`, under the install lock (`check_ancestor`, reading history with `guide::current_version`) |
| `--skip-contained`: exit 0 and the machine line when the current version contains the commit | `bnt self install --skip-contained` (the line is `guide::install_skip_line`) |
| the SHA is fetched from origin when it is not in the repo yet | `scripts/install.sh` |
| the build in a throwaway worktree, with the mise.toml of that commit trusted for the build and for `mise which node` | `scripts/install.sh` (it runs `bnt self install` in the built tree) |
| the version name `<hash>-dirty` for `--dirty`, and no ancestor check for it | `scripts/install.sh --dirty` passes `--name <hash>-dirty --dirty` |
| history gets the full SHA (`bnt next` matches it with the merge commit) | `bnt self install --sha` |
| the guides, plugin, sdk-host and bnt-rollback come from the tree being installed; a tree without the plugin or the fake hc is refused, one without sdk-host or bnt-rollback skips them | `bnt self install --tree` (a tree without any file of the bundle but the guides is refused: only a tree whose bnt takes `--tree` gets here, and each has them all) |
| a build that fails writes `ng-build` to history | `scripts/install.sh` (the line in the format of `bnt self install`, so that `bnt next` says the previous install failed) |
| the lock poll and wait values: digits only, no leading zero | `bnt self install` (`take_lock`) |
| the ledger major of the new version comes from its `version --json` | `bnt self install` (`major_check`) |
| TERM, INT or HUP removes the lock | `bnt self install` (a signal sets a mark; the running step stops its child and the lock goes on the way out); `scripts/install.sh` passes the signal to it and waits |
| the `--job` name is only letters, digits, `.`, `_`, `-` | not moved: `bnt-install` checked it because it put the name into SQL text; `bnt self install` binds it as a parameter, and a wrong name finds no message (ng-approval) |

## Decision

- `scripts/bnt-install` is removed. `scripts/install.sh` picks the commit (`<SHA>`, or HEAD; `--dirty` for the work
  tree), fetches it when missing, builds it in a throwaway worktree with `cargo build --release --locked` (one build
  at a time in the shared target folder, `target/.install-build.lock`, so that two installs never copy each other's
  binary), and runs `bnt self install --bin <built bnt> --repo <repo> --sha <full SHA> --tree <tree> --name <name>` of
  the built `bnt` with the approval arguments. Its arguments and `BANTO_INSTALL_APPROVED`, `BANTO_INSTALL_JOB` and
  `BANTO_INSTALL_FIRST` keep their meaning; `--approved`, `--job`, `<SHA>` and `--skip-contained` are new.
- The lead's install command (`guide::install_cmd`) is `sh <repo>/scripts/install.sh <SHA> --skip-contained
  --approved <ID> --job <job>`.
- The ancestor check and `--skip-contained` run in `bnt self install` after it takes the install lock, not in
  install.sh before the build: two installs that both checked before the lock could install an older commit over a
  newer one. A skipped commit is still built first.
- `bnt self install` removes `~/.claude/banto/bin/bnt-install` when it switches: an old copy would install without the
  checks of this version. `tests/self_install.rs` `first_install_places_the_release` shows it.
- `--bin` lets `bnt self install` place a binary other than the one running (install.sh passes the binary it built;
  the tests pass wrappers that fail one step). `--tree` and `--name` are what install.sh passes; a release uses none of
  them.
- A commit from before this change is not installed by install.sh: its bnt has no `self install --repo`, so install.sh
  stops after the build with exit 1 and points to bnt-rollback. To go back to an older version, use bnt-rollback.
  After going back to a version from stage 14 or before, the install line its `bnt next` prints
  (`~/.claude/banto/bin/` and the old script) no longer works, since the new install removed that script; install
  from a newer checkout with `scripts/install.sh`.
- Who checks the approval gate changes: before, the copy installed earlier (`~/.claude/banto/bin/`, approved when it
  went in) checked it. Now `scripts/install.sh` of the working checkout and the bnt built from the commit to install
  check it, as `bnt self install` of a release does.

### Guide changes

`share/docs/ask-rules.md`, `share/docs/banto.md` and `share/docs/lead-install.md` named `bnt-install`; those lines now
name `scripts/install.sh`, `bnt self install` or "the install", and the skip line is `bnt self install: skip <hash>`.
No rule is added: the guides only follow the new names of a command that already enforces the rule.

## Options not chosen

- `bnt self install --from <repo> <SHA>`, where the installed `bnt` builds the commit itself: more Rust (fetch,
  worktree, cargo) for what a short script does, and the installed `bnt` would run a build of code it has not checked.
- The ancestor check in install.sh before the build (as `bnt-install` did, but without its lock): see the race above.
- The version name from `build.rs` (an environment variable at build time that adds `-dirty`): `--name` is simpler and
  lets the tests install one binary under many names.
- Keeping `~/.claude/banto/bin/bnt-install`: it would keep a second, older installer that nothing updates.

## Unverified

- The production install by a real lead after a real merge (the tests run install.sh with a prebuilt binary,
  `--bin`).
- The build lock under two installs at once. A real `cargo build --release` through install.sh was run once by hand,
  in a throwaway HOME with a fake claude and node (a first install, then `--skip-contained` of the same commit).
- KILL still leaves the install lock (only TERM, INT and HUP are caught).
