Superseded by 20261208-reviewer-term-name.md

# Terminal names are checked against the 32 characters hc run takes

Date: 2026-12-08. PR: #121

## Context

`bnt worker` failed twice with `hc run` exit 6 "bad name": the terminal name `bnt-<job short>-<task>` was over 32
characters (for example `bnt-askdel-text-readable-question`, 33). The help of `hc run --name` says "Name, unique among
live terminals: 1-32 of a-z 0-9 - _". The check in `worker_precheck` allowed `TERM_MAX` (32) plus `TERM_PREFIX` (4),
plus 4 more for a reviewer, so names of 33 to 40 characters passed it and failed only at `hc run`. A reviewer's name
adds `-reviewer` (9 characters), so a task whose worker name fit could still fail later at `bnt reviewer`. The failed
launch left the task in the ledger, and the task had to be discarded and launched again under a new name.

## Decision

- `TERM_MAX` (src/workers.rs) is the limit of the whole terminal name, prefix and `-reviewer` included: 32, the limit
  of `hc run`. `workers::term_fits` is the one check against it; `worker_precheck` calls it for the worker or reviewer
  name.
- When the brief has `REVIEW: yes`, `bnt worker` also checks the reviewer's name for the same task, right after it
  reads the brief and before it makes a worktree, branch, terminal or task row.
- The refusal names the longest task name that fits for this job short: "use a task name of at most N characters".

## Options not chosen

- Shorten or cut the name to fit: the name is how the lead and the banto find a terminal, and a cut name could clash
  with another task's.
- Lower the task name limit (24) to fit every job short: the job short varies, so one fixed task limit is either too
  strict for short job names or not enough for long ones.

## Unverified

- The limit is read from the help text of the installed `hc`; a later `hc` may change it, and then `TERM_MAX` changes.
