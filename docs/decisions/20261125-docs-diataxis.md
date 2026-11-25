# Docs in the four kinds of Diátaxis

Date: 2026-11-25. PR: none (stage 14 of the staged build, committed to main)

## Context

The README held the install tables, every install step, the rollback and the start of the banto in one long page, and
`docs/` was a flat folder where the user docs (overview, machine codes) sat next to the docs for people who change
banto (testing, shell, the glossary, two lint baselines). A reader could not tell where to start or where a kind of
answer lives. Diátaxis (<https://diataxis.fr>) splits docs by what the reader needs: a tutorial to learn, how-to
guides for one task, reference to look up, explanation to understand.

`tests/docs.rs` read only the files right under `docs/` and `share/docs/`, so a doc moved into a subfolder would leave
the check without any test failing.

## Decision

- `README.md` is short: one line, Highlights, Getting started in four numbered lines, How it works (one diagram and
  three lines), When not to use banto, then the links to the docs. The Development, License, Third-party terms and
  Contribution sections are unchanged. The tables "What you need first" and "What an install changes" move to
  `docs/how-to/install.md`, and the README links to them.
- `docs/` has one folder per kind and one for contributors:
  - `tutorial/first-job.md` (new)
  - `how-to/install.md`, `how-to/update-and-rollback.md`, `how-to/approve.md` (new, from the README)
  - `reference/commands.md`, `reference/machine-codes.md` (moved with `git mv`), `reference/config.md` (new)
  - `explanation/overview.md` (moved)
  - `contributing/testing.md`, `contributing/shell.md`, `contributing/i18n-glossary.md` and the two lint baselines
    (moved)
  - `decisions/` stays where it is; `docs/README.md` links to it under Explanation.
- Every place that named an old path (`AGENTS.md`, `mise.toml`, the scripts, `scripts/test-changed.map`, the tests and
  the comments in `src/`) names the new one. The path names in two earlier decision records are changed to the new
  paths too, so that no tracked file names a path that is gone; what they decided is not changed.
- `tests/docs.rs` reads every `*.md` under `docs/` and its subfolders except `docs/decisions/`, and a test fails
  when a subfolder doc (`docs/explanation/overview.md`, `docs/contributing/testing.md`) is not read or a decision
  record is.
- The rule of `20261124-finish-docs.md` stays: the docs do not copy `bnt help`. The how-to guides and
  `reference/config.md` write only what a user types and sees, and link to `bnt help <topic>` and
  `share/config.example.toml` for the rest. Nothing under `share/` moves.

## Options not chosen

- Keep the files where they are and split only the list in `docs/README.md` into the four kinds: the smallest change,
  but the new tutorial and how-to files would sit in one flat folder with the rest, and the place of a file would say
  nothing.
- Keep `machine-codes.md` at the top of `docs/`: no program outside this repository links to that path, so the
  reference folder can hold it.
- Move `decisions/` under `explanation/`: the guide that `bnt` ships (`share/docs/lead-finish.md`), the guide decision
  check and several scripts and tests name `docs/decisions/`; moving it would change a shipped guide for no gain to
  the reader.
- Keep the contributor docs right under `docs/`: the top of `docs/` would mix user docs and contributor docs again.

## Unverified

- How GitHub draws the mermaid diagram of the README (it was checked only as text).
- The relative links and anchors were checked with a small script, not by a test; a moved doc with a broken
  `[x](../y.md)` link still passes `mise run ci`.
