Superseded by 20261212-sync-retry-delegation.md (only the statement under Unverified that `bnt sync` does not check the delegation again before its new tries; the rest stays)

# bnt automerge enable tries again while GitHub has not caught up, with the retry of bnt sync

Date: 2026-12-12. PR: #<n>

## Context

`20261212-sync-retry-enable.md` made `bnt sync` try again when GitHub has not caught up with its push, and left
`bnt automerge enable` out because that command does not run right after a push of its own. On PR #169, `bnt land` then
ended with exit 13 at its enable, after the merge approval and with all checks passed:

`gh pr merge --auto failed: GraphQL: Base branch was modified. Review and try the merge again. (mergePullRequest)`

The same command run by hand worked. The likely cause is that another PR was merged into `main` at that moment (not
confirmed). So the error can come without a push of its own.

## Decision

- `flow::enable_auto_retrying` holds the only retry loop: the call, the check whether GitHub turned auto-merge on anyway,
  `enable_failure`, the count and the waits (at most 3 more tries after 2, 4 and 8 s; the limits stay as they are).
  `bnt sync` and `bnt automerge enable` (also as run by `bnt land`) both call it. Each gives its own look before the next
  try and writes the result in the ledger itself. `bnt sync` behaves as before.
- `bnt automerge enable` looks again before each new try, with no ledger transaction open while it waits. It stops with
  exit 5, with no more enable calls and without recording auto-merge as on, when
  - the PR is not open, or its head is not the head that passed the approval check;
  - the merge approval is not the same answer any more (when the config asks for it);
  - auto-merge was on when the command began and is off now;
  - the approval was delegated and carried to this head, and the delegation does not cover the job any more. The first
    try has this check too; without it a retry would be weaker than running the command again.
- The ledger is read last, right before the try. Each try has the same `--match-head-commit` and method.
- "expected head oid does not match" can also mean that the PR head really changed. The look at the PR tells the two
  apart, and `--match-head-commit` still guards every call.
- When the tries run out: exit 13 with the last error and the number of tries, and the ledger as for any failed enable.
- The op=enable event has `retries` (0 when the first try worked), as op=carry has.
- `spec/Approval.qnt` keeps its states. `AutomergeEnable` is one step that reads the approval, the head and the
  delegation; a failed try changes nothing and each new try looks again, so a retry is the same step taken later. The
  retry without the look is the broken variant `ApprovalRetryNoReread`.
- Waiting: only a call that failed waits, at most 14 s. Before, that failure needed a new turn of the lead. An enable
  whose first try works is as fast as before.

## Options not chosen

- Retry in `bnt land` only: `bnt automerge enable` run by hand gets the same error.
- A second loop in `automerge_enable`: the two would drift apart.
- Retry on the serial path (`serial_merge`, a repo that does not allow auto-merge): it already reads the PR again after a
  failed merge and goes by what GitHub shows.
- Run the whole `automerge_enable` again for each try: it repeats the probe and the carry check, which read things that
  do not change with the head.

## Unverified

- The retry against the real GitHub: the tests use a fake gh that gives the two texts.
- The cause of the error on PR #169, and whether 14 s is enough for it; the `retries` of the events will show.
- On the first enable `pr_head` is empty from the start, so a `bnt automerge disable` run during the wait is not seen.
  Only the same lead can run it. A withdraw of the approval is seen in every case.
- A withdraw that lands after the look and before gh returns is still possible, as it was for the one try before.
- `bnt sync` does not check the delegation again before its new tries (unchanged here).
