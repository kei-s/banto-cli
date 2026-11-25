# Finish: test-changed, the feature marks and docs that are checked against the code

Date: 2026-11-24. PR: none (stage 7 of the staged build, committed to main)

## Context

Stage 7 adds the last parts to banto: `scripts/test-changed` with its map, `tests/reach_marks.rs`, the user docs and
the README. Docs that keep the history of each change (decision numbers, work logs) or repeat most of `bnt help` in
long table cells drift from the code. A doc that names a removed function or command had already happened once in
this build (stage 5a), and only `docs/reference/machine-codes.md` had a check for it.

## Decision

- `mise run test-changed` and its map come in, with the names of today's files and tests. A change under `src/` also
  runs `tests/docs.rs`. `mise run lint-sh` runs `test-changed --check-map`, and its shellcheck skips the map (`*.map`).
  Lines for files and folders that do not exist (`src/store/*`, `src/wake/*`, folder forms of single-file modules,
  `scripts/ci-docs-only`, `scripts/probe/*`, `tests/e2e/*`) are dropped; stage 8 adds the e2e line with the e2e tests.
- `mise run test` is `cargo nextest run` again (the `--no-tests=pass` of the empty tree is gone).
- `tests/docs.rs` reads `README.md`, `AGENTS.md`, `CONTRIBUTING.md`, `docs/*.md` and `share/docs/*.md` and fails on a
  code name, a repository path or a `bnt` command or subcommand that no longer exists. It reads the commands and their
  subcommands from `bnt help`, so a command that is not in the help is not documented either; `bnt sdk close`, which
  the lead guide tells a lead to run, is now in the help. Decision records are not read.
- Docs written: `README.md` (what an install changes, what you need, getting started, install and
  rollback), `docs/README.md` (the list), `docs/explanation/overview.md`, `docs/contributing/shell.md`, and `docs/reference/commands.md` as a map from each
  command to its code (how to use a command stays in `bnt help` and `share/docs/`; the install and rollback details
  stay at the top of the two scripts).
- No conventions doc (the rules are in `AGENTS.md`) and no work logs.
- `CONTRIBUTING.md` points to the Commands and Branches sections of `AGENTS.md` instead of keeping its own copy of
  them.

## Options not chosen

- Check the `bnt` commands by running each one: some commands block or write the ledger; `bnt help` is the public list.
- A full command reference in `docs/reference/commands.md`: most of it would repeat `bnt help`, and a second copy drifts.
- Keep work logs in `docs/`: nothing in banto uses them, and git history already records the work.

## Unverified

- `mise run test-changed` against a real base with a merge-in (`BANTO_VERIFY_SCOPE=sync`) has not run here; it ran
  only on this clone.
- The README's getting-started steps have not been followed on a clean machine.
