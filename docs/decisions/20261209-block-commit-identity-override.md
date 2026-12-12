# The PreToolUse hook stops workers and reviewers from overriding the commit identity

Date: 2026-12-09. PR: #147

## Context

`bnt` sets `user.name` and `user.email` in the git config of each worktree. In one job a worker ran
`git -c user.email=<a guess> commit`, and a commit with an address that is not a noreply address stayed in the
integration branch, although the worktree's own config was right. A line in a guide would not stop the next agent that
guesses.

## Decision

- The PreToolUse hook (`src/pretool.rs`, `check_identity`) denies, for workers and reviewers, a Bash command that
  overrides the commit identity:
  - `git -c <key>=…` and `git --config-env <key>=…` where the key is `user.name` or `user.email` (also `author.*` and
    `committer.*`, which git reads for the same thing), in any case;
  - `git config <key> <value>` and the writing forms (`set`, `unset`, `--add`, `--unset` and the like), with any scope
    flag; reading (`git config user.email`, `--get`, `get`) stays allowed;
  - `git commit --author …` and `--author=…`;
  - `GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL`, `GIT_COMMITTER_NAME` and `GIT_COMMITTER_EMAIL` set before the first word
    (`VAR=… git`, `env VAR=… git`) or by `export` and the like.
- It reuses the word splitting of the other checks (`walk_cmds`, and `git_sub`, which `push_args` now uses too), so it
  looks inside `$(…)`, `bash -c` and `eval` and skips `git -C` and `--git-dir`.
- The deny reason gives the fix: commit with the worktree's git config as it is.
- The lead and the banto are not checked. The codex agent goes through the same PreToolUse hook, so it has no copy.
- `scripts/test-changed` now runs the email check of `scripts/scan` (a parallel task of the same job does that part), so a
  wrong address is also found before a PR.

## Options not chosen

- A line in the worker guide: an agent that guesses an address may still do it; a hook does not forget.
- Checking only after the commit (`scripts/scan`): it finds the commit, but the history then has to be rewritten.

## Unverified

- Other ways to set the identity (a shell function or alias, a variable set in a separate `export` of a variable that
  holds the name) are not looked at.
