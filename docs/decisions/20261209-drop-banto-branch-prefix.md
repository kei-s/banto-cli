# The default branch names of a job have no banto/ prefix

Date: 2026-12-09. PR: #143

## Context

When `bnt start` ran without `--branch`, the integration branch of a job was `banto/<theme>` and each task branch was
`banto/<theme>--<task>` (constant `BRANCH_PREFIX` in `src/names.rs`). The integration branch is the head of the pull
request, so the prefix showed up in PR lists, merge commits and branch lists, and it did not fit repositories with their
own naming rule (issue #141). The ledger already stores the full names (`jobs.branch`, `tasks.branch`).

## Decision

- Option A of issue #141. The integration branch of a job started without `--branch` is `<theme>`. The branch
  `bnt worker` makes for a task is `<theme>--<task>`; the separator is `TASK_BRANCH_SEP` in `src/names.rs`.
  `BRANCH_PREFIX` is removed.
- Only the stored names are read. `bnt start` writes `jobs.branch`, and `bnt worker` writes `tasks.branch` in the same
  statement as `tasks.wt` (for a worktree that already exists, the branch it has checked out). So the fallbacks that
  rebuilt `banto/<theme>--<task>` when `tasks.branch` was empty (`task_branch` in `src/flow.rs`, the worker lookup in
  `src/pretool.rs`) are removed: a row without a branch has no branch yet. A job started before this change keeps its
  stored `banto/...` names; a task whose worker starts after the upgrade gets the new form, and it is stored too. When
  `bnt worker` makes a worktree again for a task row that has a branch, it uses that stored branch.
- `--branch` no longer refuses names under `banto/`. That namespace was kept for the names bnt made; bnt no longer makes
  names there, so the rule protects nothing.
- `bnt start` refuses (exit 2) an integration branch, from the theme or from `--branch`, that is already a local branch
  of the repo. Without the prefix a plain `<theme>` can be the name of a user's branch or of the branch of a job done
  before, and the job would take over its commits. The check that a job not done in the same repo holds the name stays.
  The refusal of the base and the main branches, before only for `--branch`, now applies to the theme too, and so do
  the rules of a valid branch name (a theme such as `-x` is refused).
- `scripts/latency` keeps its demo names `banto/demo-x`: they are stored in the ledger like any old job, and the script
  measures waiting, not naming.

### Guide changes

- `share/docs/banto.md`: the default of `--branch` is `<theme>`.
- `share/docs/brief.md` and `share/docs/reviewer.md`: a task branch is `<theme>--<task>`.

These lines only state the new names; the names come from `bnt` itself (it makes and stores them, and `bnt next`
prints the branch of each task), so there is no step an agent could forget that a command, hook or check could take
over.

## Options not chosen

- Option B, a config key `[git] branch_prefix`: a new key, a place to read it and tests for it, for a choice that
  `--branch` already covers for the integration branch.
- Option C, keep the prefix and pass `--branch` each time: the task branches would keep the prefix, and every start
  needs one more argument.
- Keep the fallbacks and make them compute the old form: every path that makes a task branch stores it, so the fallback
  had no caller that needed it.

## Unverified

- A branch with the same name only on the remote (`origin/<theme>`) is not checked at start; the push of that job
  would then fail or need a decision.
