Superseded by 20261203-spec-changed-rows.md

# Local checks run only the models a change touches

Date: 2026-12-02. PR: (this PR)

## Context

`mise run ci` ran `mise run spec` (every `spec/*.qnt`), and the per-task checks also ran `scripts/spec-verify` of
their models. When the integration and sync checks chained the per-task checks, every model was checked again and
again: the local runs took about 42 minutes and ran out of a 1200-second limit. Running `spec-verify` in parallel once
failed with "Address already in use" on the Apalache port; that was fixed earlier by a port per run in
`scripts/spec-verify`, and it is not changed here. On GitHub, `.github/workflows/spec.yml` already runs `mise run spec`
and every line of `spec/expect.txt` on each pull request.

## Decision

- A new script `scripts/spec-changed [--list] [<base>]` (task `mise run spec-changed`) picks the models a change
  touches and checks only those. The base and the changed files follow `scripts/test-changed`. A model is picked by
  a changed file that a glob of `spec/map.txt` matches, by a changed `spec/<model>.qnt`, or by a changed line (old or
  new) of `spec/expect.txt`. Each picked model gets the steps of `mise run spec` for its file, then one
  `scripts/spec-verify` of every picked model. With no model picked it prints one line and starts no quint. `--list`
  prints the choice and why, and runs nothing.
- A change to the spec tooling (`scripts/spec-verify`, `scripts/quint-evaluator`, `scripts/spec-changed`, or any
  change to `mise.toml`, where the quint and Java versions are) runs the steps of `mise run spec` for every model (no
  Java, a few minutes) and leaves `spec-verify` of every model to GitHub (`spec.yml`). Any `mise.toml` change counts,
  because telling the quint and java lines from the rest would need a diff parser for little gain. A base the script
  cannot compare with is handled the same way.
- `mise run ci` depends on `spec-changed` instead of `spec`; `scripts/test-changed` runs `spec-changed` with its base
  after its tests and checks, and passes the base to `mise run ci` in `BANTO_VERIFY_BASE`.
- On GitHub Actions (`GITHUB_ACTIONS=true`) `spec-changed` prints one "skipped" line: `ci.yml` runs `mise run ci` on
  macOS, and `spec.yml` already checks every model.
- `mise run spec` and `mise run spec-verify` stay the whole checks; `spec.yml` runs them, and people run them by hand
  only when they need every model.

## Options not chosen

- Keep the full local run with a longer time limit: still about 42 minutes per chained check, for models the change
  does not touch and that `spec.yml` checks anyway.
- Put the model choice into `bnt` (a command that reads `spec/map.txt`): the choice is a development check of this
  repository, not a feature for users of `bnt`; a script next to `scripts/test-changed` and `scripts/spec-verify` is
  smaller.
- Run `spec-verify` of every model on a tooling change: that is the 42-minute run again; `spec.yml` runs it on the
  pull request.

## Unverified

- That a model only reached through code no glob of `spec/map.txt` names is never broken by a local change; `spec.yml`
  still checks every model before a merge.
- The time saved in the integration and sync checks of a real request (measured here only for one-model runs).
