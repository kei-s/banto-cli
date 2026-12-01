# One-line install with install.sh on each release

Date: 2026-12-01. PR: #<n>

## Context

A first install from a release took three lines: make a throwaway folder, run dist's shell installer with
`BANTO_CLI_UNMANAGED_INSTALL` set to it, then run `<folder>/bnt self install --first-install`. An update was the same
three lines with `--approved <message ID> --job <job>`. dist 0.34.0 cannot run `bnt self install` after it installs:
its shell installer has no post-install hook.

## Decision

- Each GitHub Release also carries `install.sh` (five files). The first install is
  `curl -fsSL https://github.com/kei-s/banto-cli/releases/latest/download/install.sh | sh`; an update is the same line
  with `BANTO_INSTALL_APPROVED=<message ID> BANTO_INSTALL_JOB=<job>` before `sh`. The 3-line form stays in the docs as
  the manual way.
- `install.sh` is rendered from the template `scripts/release-install.sh` by `scripts/release-render <dist folder>
  [<tag>]`: the URL of the tag's `banto-cli-installer.sh` (from `repository` in `Cargo.toml`) and the sha256 of that
  installer are written into it. The release workflow and `mise run release-check` both run this one command after
  `dist build`, and `scripts/release-smoke` installs through the rendered `install.sh`.
- `install.sh` chooses the approval before it downloads anything, with the same check as `scripts/install.sh`: both
  variables give `--approved <ID> --job <job>`; neither, in a HOME with no ledger and no installed `bnt`, gives
  `--first-install`; anything else stops with exit 2 and a `Fix:` line. It never chooses an update on its own; the
  approval gate of `bnt self install` is unchanged.
- It downloads the installer into a throwaway folder, checks its sha256 with `shasum -a 256` and stops before it runs
  anything if it differs, runs it with `BANTO_CLI_UNMANAGED_INSTALL=<throwaway folder>`, then runs
  `<throwaway folder>/bnt self install`. `bnt self install` copies `bnt` and `bnt-stats` into `$HOME`, so the
  throwaway folder is removed on exit.
- The installer URL is pinned to the tag, so `latest` cannot switch versions in the middle of one install, and the
  embedded sha256 makes the installer download stronger than before. `install.sh` itself is only protected by HTTPS,
  the same as `banto-cli-installer.sh` was.
- `BANTO_INSTALL_BASE` (a folder URL such as `file://<dir>`) takes the installer and the archive from another place,
  for the smoke and the tests only. It is documented in the template's header, not in the user docs; the embedded
  sha256 is still checked.

## Options not chosen

- dist alone: dist 0.34.0 has no post-install hook. Its shell installer "Cannot run any kind of custom install logic"
  (https://axodotdev.github.io/cargo-dist/book/installers/shell.html), and the request for one is open
  (https://github.com/axodotdev/cargo-dist/issues/1696).
- An own installer without dist: it would rewrite dist's target choice and archive check, and it gets heavier when
  more targets are added.

## Unverified

- The workflow upload of `install.sh` and the one line against a real published Release (no Release was made in this
  change).
- Linux (the release is for macOS on Apple silicon only).
