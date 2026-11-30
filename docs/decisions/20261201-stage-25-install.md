# A first install from source without --first-install

Date: 2026-12-01. PR: none (stage 25 of the staged build, committed to main)

## Context

Two things went wrong in a real install from source:

1. `mise run install` (`sh scripts/install.sh` with no arguments) on a machine with no ledger stopped with `no install
   approval`: `bnt self install` needs `--first-install` or `--approved <ID> --job <job>`, and `mise run install`
   passes neither.
2. The install printed `/bin/sh: bnt: command not found` after the line `== check: .../bnt-stats --json` and ended
   with exit 127, although the install itself had switched.

For 2, every call in `scripts/install.sh` and `bnt self install` was read: install.sh runs the built `bnt` by its
path in the throwaway folder, and the smoke test, the banto home step and the post-install checks run
`~/.local/share/banto/bin/bnt` and `bnt-stats` by their absolute paths built from `HOME`. None of them looks up `bnt`
on `PATH`. An install with `PATH=/usr/bin:/bin:/usr/sbin:/sbin` in a throwaway HOME ends with exit 0, both before and
after this change.

## Decision

- With no approval inputs (no `--first-install`, `--approved` or `--job`, and none of their `BANTO_INSTALL_*`
  variables), `scripts/install.sh` looks at three places under `HOME`: the ledger
  (`~/.local/state/banto/banto.db`), the installed `bnt` (`~/.local/share/banto/bin/bnt`) and the `bnt` of the old
  place (`~/.claude/banto/bin/bnt`). If none of them is there (not even a dangling symlink), it is a first install: the
  script passes `--first-install` and says so on stderr. If one is there, it stops before the build with exit 2, the
  place it found, and the two forms to type next (`--first-install` while there is no ledger, `--approved <message ID>
  --job <job>` after that).
- The approval gate is not weaker. `bnt self install` is unchanged and still decides: it already lets
  `--first-install` through whenever there is no ledger, and refuses it when there is one. The script only picks
  `--first-install` in a narrower case than `bnt self install` allows (no installed `bnt` either), so a HOME that has
  been used by `bnt` keeps needing an explicit argument. A test pins that a HOME with a ledger, or with an installed
  `bnt`, and no approval inputs stops with exit 2 and switches nothing.
- The absolute paths stay as they are (2 above): a test pins that a first install with a `PATH` that has no `bnt` and
  no `~/.local/share/banto/bin` ends with exit 0. No line about `PATH` was added to the end of the output: `bnt doctor`,
  which the install runs, already prints `bnt on PATH: none (guides and hooks call ~/.local/share/banto/bin/bnt)`, and
  another line would change the output of a skip (`--skip-contained`), which a lead reads.

## Options not chosen

- Make `bnt self install` treat a missing ledger as `--first-install` by itself: the release install
  (`"$d/bnt" self install --first-install`) and the lead's install would change too, and the gate in Rust would get a
  second way to pass. The problem is only in how `mise run install` calls it.
- Only print the hint and keep stopping: the user asked for the first install to work as `mise run install`, and a
  HOME with no ledger and no `bnt` has nothing an approval could be checked against.
- Look at the ledger only (as `bnt self install` does): a HOME that has an installed `bnt` but lost its ledger would
  then switch without anyone saying so.

## Unverified

- Where the `/bin/sh: bnt: command not found` and the exit 127 came from. The real HOME was not opened. It printed
  `/bin/sh` as the shell, which is how a command run by `/bin/sh -c` (for example a hook of a running Claude Code
  session, or a command typed after the install) reports it, not how `scripts/install.sh` would.
