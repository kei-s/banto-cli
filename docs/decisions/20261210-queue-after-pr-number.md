# The after: names of the queue and the backlog accept a PR number

Date: 2026-12-10. PR: #<n>

## Context

The banto names a wait with `bnt queue add --after <name>` or a hold reason `after:<name>` (`queue hold`,
`backlog hold`). The name had to be a job name, `q<ID>` or a queued title. The user often names the wait by its PR
("after #127"), so the banto had to look up the job of that PR by hand (backlog B91).

## Decision

- A name of the form `#<digits>` (the prefix is `names::QUEUE_AFTER_PR_PREFIX`) is resolved in `queue::resolve_after`
  when the name is written, to the name of the job whose `jobs.pr_url` has that PR number (`flow::pr_number`). The
  stored after: list holds the job name, and the rewrite is printed on a `Resolved:` line, like a title that becomes
  `q<ID>`.
- A job name cannot start with `#`, so `#<digits>` is never tried as a job name first. `#` followed by anything but
  digits stays an unknown name (the missing-name refusal).
- PR numbers are per GitHub repository. When two or more jobs have that number, only the jobs whose PR is in a
  repository (`<owner>/<repo>`, `flow::pr_repo`) where a job of the waiting item's project has a PR are kept, if that
  leaves exactly one. The project is the `--project` of the start arguments for `queue add`, the held item's start
  arguments for `queue hold <ID>`, and the project of the item's source job for `backlog hold` (a backlog item has no
  project of its own; none when it has no source job). Still two or more: exit 2, nothing written, the candidate job
  names listed, and the fix says to use the job name. None: exit 2 like a missing name. The ledger alone decides;
  GitHub is never called.
- The hold check, the watcher wakes and `queue::HoldCheck::after_failed` do not change: they read only stored names.
- The Quint model `spec/Wake.qnt` (mapped to `src/queue.rs`) is unchanged: it models the stored after: names and their
  jobs' states. A `#<PR>` never reaches the stored list; it is only another spelling that is turned into a job name
  before the write, like a queued title.

## Options not chosen

- Store `#<PR>` and resolve it at each check: the hold check, the watcher and the model would all have to learn PRs,
  and a stored name could change meaning when a new job opens a PR with the same number in another repository.
- Ask GitHub (`gh`) which repository the queued item is in: a network call inside the write transaction, and the
  queued item's repository is not always known before it starts.
- Map the project to a repository by reading the git remote of the repository folder: the start arguments of some
  kinds have no folder, and the ledger already holds the PR URLs of the project's jobs.

## Unverified

- Whether the project of the source job is the right repository hint for every backlog item (an item added by hand has
  no source job, so two matching jobs are refused there).
- A project whose jobs opened PRs in two or more repositories keeps candidates from all of them; it is refused when
  that leaves two or more.
