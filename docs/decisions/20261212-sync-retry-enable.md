Superseded by 20261212-enable-retry-shared.md (only the option "Retry in `bnt automerge enable` too" under Options not chosen; the rest stays)

# bnt sync tries again to turn auto-merge on while GitHub catches up with its push

Date: 2026-12-12. PR: #169

## Context

`bnt sync` under auto-merge turns auto-merge off, pushes, and turns it on again with
`gh pr merge <n> --auto --match-head-commit <pushed head>`. Some seconds after a push GitHub may still work on the
state before it, and the call fails. Auto-merge then stayed off until the lead ran `bnt automerge enable` by hand. Two
errors were seen (the PR number left out):

- `GraphQL: Failed to add PR #<n>: expected head oid does not match the current head oid (enablePullRequestAutoMerge)`:
  the PR still had the old head.
- `GraphQL: Base branch was modified. Review and try the merge again. (mergePullRequest)`: from the name of the
  mutation, gh probably still saw the PR as mergeable (the old head) and asked for a merge at once.

In both cases the same call by hand worked about 8 to 9 s after the failure.

## Decision

- `flow::enable_failure` reads the error of `flow::enable_auto` and gives `EnableFailure::NotCaughtUp` for these two
  texts and `Other` for the rest. gh's error text is not read elsewhere in this path (`serial_merge` reads the PR
  again instead); here the text is the only thing that tells these two from a real failure. A text that GitHub changes
  later counts as `Other`, which is the behavior before this change.
- On `NotCaughtUp`, sync tries again at most 3 times (`limits::ENABLE_RETRIES`), after waits of 2, 4 and 8 s
  (`limits::ENABLE_RETRY_MS`, doubled each time; `BANTO_ENABLE_RETRY_MS` replaces the first wait, for tests). Each try
  has the same `--match-head-commit` and method. `Other` fails at once.
- After each failed try sync still checks whether GitHub has auto-merge on anyway, and records it as on.
- The time between the turning off and the turning on is now longer, and the banto can withdraw the approval in it. So
  before each new try sync reads the ledger again. No ledger transaction is open while it waits.
  - The merge approval is not the same answer any more: auto-merge stays off, `pr_head` is cleared (event op=disable,
    why=approval-changed), and sync ends as for an approval that does not carry (exit 0, ask at final again).
  - `pr_head` is empty (`bnt automerge disable`) and the approval stands: exit 5; the fix is `bnt automerge enable`.
- When the tries run out: exit 13 and `enable-failed` as before, with the last error and the number of tries.
- The op=carry event has `retries` (0 when the first try worked), so the retries can be counted.
- `spec/Approval.qnt` has the wait: `SyncWith(true)` leaves auto-merge off on GitHub with the old head in `prHead`, and
  `SyncRetry` turns it on only after the new look at the ledger. The broken variant `ApprovalRetryNoReread` leaves out
  that look and breaks `NoOutsideOpWithoutApproval`. The wait is on in `ApprovalBase` (the inductive check) and
  `ApprovalQuestions`; it is off in the big searches (`ApprovalAll*`), so they do not grow.
- Waiting: only a call that failed waits, at most 14 s. Before, that failure needed a new turn of the lead. A sync whose
  first try works is as fast as before.

## Options not chosen

- Wait until `gh pr view` shows the pushed head before the first try: it adds a call to every sync, and it is not known
  that the view and the two mutations catch up at the same time.
- Try again on every error: it hides real failures (auth, conflicts) behind 14 s.
- Retry in `bnt automerge enable` too: it does not run right after a push of its own.

## Unverified

- The retry against the real GitHub: the tests use a fake gh that gives the two texts.
- Whether 14 s is always enough; the `retries` of the events will show how many tries it takes.
- Why GitHub gives the second text (read from the name of the mutation only).
- A withdraw that lands after the new look at the ledger and before gh returns is still possible, as it was for the one
  try before this change.
