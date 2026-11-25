# Banned words

Date: 2026-11-25. PR: none (stage 11 of the staged build, committed to main)

## Context

The owner chose words that must not appear in the repository, and asked for a check that keeps them out. The built-in
approval core table (`delegate::CORE_PATHS`) lists only banto-cli, so a delegation in another repository, such as the
UI app, has nothing that guards that repository's approval files; the UI's repository name and one of its paths hold
a banned word, so they cannot be built in.

## Decision

- `scripts/check-banned-words.sh` (run by `mise run lint`) fails when the content or the path of a tracked file holds
  one of the banned words, in any case. It builds the words from parts, so it does not hold them itself. Text calls
  the UI "the UI" or "the UI app".
- A `[[delegate]]` element takes an optional `core`: paths (`<path>` or `<dir>/**`, relative to the repo) that this
  element never passes, on top of the built-in table. The owner lists the UI's approval files there, in the personal
  config, so the shipped code holds no UI repository name or paths.
- `core` is part of the content of an element that the Stop hook compares (`delegate::element_shas`), so a change of
  `core` alone is told to the user like any other change of the delegation. The stored sha256 of every element
  changes with this, so the first Stop after the update tells once that every element changed.

## Options not chosen

- Add the UI's repository to the built-in table under a neutral key (`ui`): the key must match the UI repository's
  go.mod module or folder name, which is a banned word, so it would either hold the word or match nothing.
- Give the UI repository name by an environment variable or config key and build its paths in: the paths themselves
  (one holds a banned word) would be in the code.
- Leave `core` out of `element_shas`, so that the update tells nothing: then removing `core` (which widens what a
  delegation passes) would not be told either.

## Unverified

- The owner's config has no `core` yet: until it is added, a delegation in the UI repository does not guard the UI's
  approval files (`share/config.example.toml` says so).
