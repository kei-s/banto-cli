# Release with dist and `bnt self install`

Date: 2026-11-25. PR: none (stage 13 of the staged build, committed to main)

## Context

Installing `bnt` needed mise and Rust: `scripts/bnt-install` builds from a clone, then lays the version out (releases,
the symlink, guides, plugin, sdk-host, smoke test, ledger copy, approval gate, history). Users should be able to
install a built release instead. The repository builds on a runner on the owner's machine, because GitHub-hosted
runners are not available to it. The first target is macOS on Apple silicon.

Facts of dist (cargo-dist) 0.34.0, checked locally:

- The shell installer chooses the target, downloads the archive, checks the sha256 written into the installer, and
  moves only the `[bin]` binaries (`bnt`, `bnt-stats`) into one folder. Files added with `include` are unpacked to a
  temporary folder and then removed. There is no post-install hook.
- `BANTO_CLI_UNMANAGED_INSTALL=<dir>` puts the binaries in `<dir>` and writes no `PATH` lines, no receipt and no
  updater. `INSTALLER_DOWNLOAD_URL=file://<dir>` takes the archive from a folder.
- The workflow that dist generates for GitHub needs hand edits on the owner's runner (a global git config, a
  `~/.cargo/bin` cache path, artifacts between jobs), and `dist plan` then fails until `allow-dirty = ["ci"]`.

## Decision

- dist builds the release: `dist-workspace.toml` has `targets = ["aarch64-apple-darwin"]`, `installers = ["shell"]`
  and `install-updater = false`, and no `ci` key, so dist never writes or checks a workflow. Cargo.toml has
  `[package.metadata.dist] dist = true` (the package is `publish = false`) and `[profile.dist]`.
- The installer only fetches, checks and unpacks into a throwaway folder (`BANTO_CLI_UNMANAGED_INSTALL`); then the
  user runs `<dir>/bnt self install --first-install`. `bnt self install` does what `scripts/bnt-install` does after
  the build, in Rust: the lock, the version check, `releases/<short git hash>`, the symlinks, the guides, the plugin,
  removing the `bnt` hooks from settings.json, the sdk-host with npm install, the smoke test, the ledger copy, the
  approval and major gates, bnt-rollback, history and pruning, the post-install checks and the restart line. The
  guides, the plugin, the sdk-host sources, bnt-rollback and the fake hc of the smoke test are built into the binary
  (`src/bundle.rs` is the one list; a test checks it against the tree). The ledger copy is read with rusqlite, so
  `sqlite3` is not needed. The exit codes and lines are those of bnt-install (`guide::INSTALL_*`).
- The version check of a release compares the `version` of `bnt version --json` of the current version with this one
  (exit 3 for an older one, `--force` to go on), because a release has no git history to compare.
- The approval gate of a release is that of bnt-install without "the job's repo is the same git": a release has no
  repo. The rest stays: an answer, not withdrawn, of `--job`, with `install` in approve, and not older than the job's
  merge approval. An update is one job, and its `--approve install` answer is passed as `--approved <ID> --job <job>`
  (with no merge approval in the job, the merge comparison passes).
- `.github/workflows/release.yml` is written by hand: on a tag `v*`, on the owner's runner (its labels are in the
  workflow): checkout, `jdx/mise-action` (which installs the dist of mise.toml), `dist plan --tag` (it stops when the
  tag is not `v<Cargo.toml version>`), `dist build --artifacts=all`, `scripts/release-smoke` (the built installer and
  archive in a throwaway HOME up to `bnt self install`, first and update), then `gh release create`.
  `permissions: contents: write` only. Actions are written with full versions and pinned in
  `.github/workflows/actions.lock` (`gh actions-lock`); the `actions-lock` workflow checks it on pull requests.
  `scripts/scan` lets the runner labels and settings appear only under `.github/`. `mise run lint` runs actionlint;
  `mise run release-check` runs the build and the smoke test locally.
- The source path stays `scripts/bnt-install` for now. Stage 14 moves it to `bnt self install` and removes
  bnt-install.

## Options not chosen

- The workflow that dist generates, edited by hand: the edits are lost on `dist generate`, need `allow-dirty`, and use
  artifacts and global paths of the runner user.
- `bnt-install --release <archive>` (the archive with share/, sdk-host/ and the scripts, and no dist installer): it
  keeps the sh and sqlite3, and the release user would still need to fetch the script by hand.
- Laying everything out on the first start of `bnt`: every command would get a hidden side effect, and an update has
  no place for the approval gate.

## Unverified

- Linux targets.
- While the repository is private, the installer cannot download: `releases/download/...` is 404 even with a token
  (tried with a test release); the API `releases/assets/<id>` and `gh release download` work.
- The workflows on the real runner (it is not registered yet). When dist is raised, change
  `cargo-dist-version` in dist-workspace.toml and `cargo-dist` in mise.toml together, and do not run `dist init` or
  `dist generate` (they add `ci` and write a workflow).
- A lock left by an install that was killed (TERM or KILL): `bnt self install` removes its lock when it returns, but
  not when a signal ends it; the lock error says how to check and remove it.
