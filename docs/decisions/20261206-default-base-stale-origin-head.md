# The default base checks that origin/HEAD is not stale

Date: 2026-12-06. PR: #(unfilled)

## Context

`bnt start` without `--base` takes the base from the target of the repo's local `refs/remotes/origin/HEAD`. That
symbolic ref is only set at clone time (or by `git remote set-head`), so it can point to a branch that origin no
longer has. In another project this gave jobs the base of an old branch three times, and their worktrees were made
from an old tree.

## Decision

- `ext::git::default_base` returns a `DefaultBase` enum: `Origin(b)` when `refs/remotes/origin/<b>` resolves
  (`git rev-parse --verify --quiet`), `Stale(b)` when it does not, and `Fallback` without git or origin/HEAD.
- `Stale` and `Fallback` give `BASE_DEFAULT`. Only `Stale` gives a warning, which `bnt start` prints with its other
  notice lines: it names the stale target and `BASE_DEFAULT` and shows `git remote set-head origin --auto`.
- Only local refs are read; nothing is fetched.

## Options not chosen

- Run `git remote set-head origin --auto` from `bnt`: it touches the network and changes the user's repo.
- Stop the start with an error: a working fallback exists, and the warning tells how to fix the cause.

## Unverified

- A repo whose real default branch is neither `main` nor the stale target still gets `main` until the user fixes
  origin/HEAD.
