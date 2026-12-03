# The integration branch can have a name the banto gives

Date: 2026-12-04. PR: #51

## Context

`bnt start` always named the integration branch of a repo or machine job `banto/<theme>`, and `bnt pr create` pushes that branch as the PR head. Some target repositories have their own branch rule (for example `<type>/<topic>`), so a PR from bnt did not follow it.

The prefix `banto/` looked like the way bnt recognises its own branches. We looked at every place that builds or matches the prefix:

| place | what it is | after this change |
|---|---|---|
| `src/lifecycle.rs` (start) | writes `jobs.branch = banto/<theme>` | writes `--branch <name>` when given, else `banto/<theme>` as before |
| `src/flow.rs` `task_branch` | a task's branch: `tasks.branch`, else `banto/<theme>--<task>` | unchanged (task branch) |
| `src/workers.rs` `worker_branch` | the name `bnt worker` gives a new task branch | unchanged (task branch) |
| `src/pretool.rs` `find_worker` | the worker's own branch for the ref guards: `tasks.branch`, else `banto/<theme>--<task>` | unchanged (task branch) |

Every other place already reads the ledger: `flow::git_target`, `ensure_integration_branch`, merge, cleanup, `pr create`, `sync`, `automerge`, verify, `bnt show` and the reviewer's prompt read `jobs.branch`; the lead's push guard in `pretool` reads `jobs.branch` and `jobs.base`; the worker's ref guard allows only its own `tasks.branch`. No guard allows or refuses a ref because it starts with `banto/`.

## Decision

- `bnt start` (and `bnt queue add`, which checks the same arguments, so `start --from-queue` too) takes `--branch <name>` for kind repo and machine. The job's `jobs.branch` is that name. Without it, `banto/<theme>` as before. No schema change.
- The name is checked once where it enters (`startargs::BranchName`): the rules of `git check-ref-format --branch` on a smaller set of characters (`a-z A-Z 0-9 - _ . /`), and not under `banto/`. `start` then refuses (exit 2) a name equal to the base, `main` or `master`, and a branch that another job not done holds in the same repo. The last check is for every repo and machine job, the default name too (two jobs with the same theme on different days shared one branch before).
- How bnt recognises its own branches: by the ledger, not by the name. The integration branch is the job's `jobs.branch`, and a task branch is its `tasks.branch`. The pushes of `pr create` and `sync` and the guards read these columns, so a custom name is treated as the job's own exactly like `banto/<theme>`: its lead's bnt pushes it, and other jobs' workers cannot write it (they may write only their own task branch).
- `banto/` stays the namespace of the names bnt makes itself (the default integration branch and the task branches). A `--branch` under `banto/` is refused, so a given name can never take the name of a task branch of any job.
- Worker task branches stay `banto/<theme>--<task>`. They are local (merged into the integration branch with `bnt merge`, never pushed as the PR head), so the target repository's rule does not apply to them, and keeping them in bnt's namespace keeps them apart from given names.

## Options not chosen

- Run `git check-ref-format --branch`: it also expands `@{-1}` and depends on the current repository; a plain function is deterministic and stricter.
- Keep recognising branches by the prefix (for example `banto/` plus a custom suffix): it would not follow the target repository's rule, which is the point of the change.
- A per-repository branch pattern in the config: no caller needs it now; the banto gives the name per job.

## Unverified

- Names with characters outside the smaller set (non-ASCII, `+`, `@`) are refused although git allows them; no repository rule we know needs them.
- A `--branch` that already exists in the repository (for example a branch a person made) is taken as the integration branch as it is, like an existing `banto/<theme>` is today.
