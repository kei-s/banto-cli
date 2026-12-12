# bnt sync checks the delegation again before it tries again to turn auto-merge on

Date: 2026-12-12. PR: #172

## Context

`20261212-enable-retry-shared.md` made `bnt automerge enable` check the delegation again before each new try, and left
`bnt sync` as it was. `bnt sync` waits at most 14 s in all for GitHub to catch up with its push. When the delegation
ended in that time (the config changed, or its date passed), sync still turned auto-merge on with the delegated
approval it had carried to the new head.

## Decision

- Before each new try, `bnt sync` runs `delegate::recheck_carried` again, with the config and the date of that moment,
  when the approval was delegated and was carried to the pushed head. Otherwise nothing changes.
- When the delegation does not cover the job any more, the result is that of the first try: no more enable calls,
  `pr_head` cleared, the op=refuse event for the approval, and `bnt next` asks for the final again. One piece of code
  writes the event for both.
- The delegation is checked outside any ledger transaction, and the ledger is read after it, right before the try. A
  withdrawn or replaced approval, or auto-merge turned off meanwhile, gives the same result as before and wins.
- `spec/Approval.qnt`: `SyncRetry` reads the cover of the delegation again. The retry without the look breaks
  `DelegatedCarryInScope` in the new broken variant `ApprovalRetryNoRecheck`.
- Waiting: the check runs only after a failed try and adds no wait.

## Options not chosen

- Only turn auto-merge off (op=disable): the approval would still stand, so `bnt next` would send the lead to
  `bnt automerge enable`, which then refuses.
- Put the check into `flow::enable_auto_retrying`: its two callers write different results.

## Unverified

- The check against the real GitHub: the tests use a fake gh.
- A delegation that ends after the check and before gh returns is still missed, as on the first try.
