# Fix the code behind Today lines of the models

Date: 2026-12-03. PR: (this PR)

## Context

`docs/decisions/20261201-spec-gap-today.md` added "Today" instances to the Quint models: each one stands for code
that does not hold a property yet, and its line in `spec/expect.txt` passes only while the property breaks. This
request fixes the code behind these Today lines:

- WakeTodayRewakeNamesDue
- WakeTodayAskWakeEachConversation
- SlotsTodayChildOutlives
- WakeTodayMergeWakesOnly
- MailTodayDeadSentSilent
- MailTodayBgWaitLost
- WakeTodayAnswerBeforeRelay
- ApprovalTodayEnableErrorLost

Each fix keeps the flag and the instance and moves the line in `spec/expect.txt` to the broken variants (the Today
form). Each task of the request adds its own section under Decision.

## Decision

### EnableErrorLost

`gh pr merge --auto` can fail (a network error, a timeout) after GitHub took the request and turned auto-merge on.
`bnt automerge enable` (`src/flow.rs` automerge_enable) then returned the error before it wrote `pr_head`, and
`bnt sync` (`src/sync.rs` reenable) cleared `pr_head`. The ledger said auto-merge was off while GitHub could merge,
so a withdraw of the merge approval did not turn it off (property `LedgerKnowsMerge` of `spec/Approval.qnt`).

Now, when `enable_auto` fails, both read the PR again with `gh pr view` (`flow::auto_on_after_error`). When
`autoMergeRequest` is set and the PR head is the head that was asked for (`--match-head-commit`), they write the same
ledger event as on success (`enable`, or `carry` for sync), so `pr_head` is that head. The command still fails with
the first error (exit 13), and the message says that GitHub has auto-merge on and the ledger records it. When the read
fails or shows auto-merge off, nothing changes from before.

We record what GitHub has, instead of turning it off with `gh pr merge --disable-auto`:

- The approval checks already passed for this head before `enable_auto` ran, so auto-merge on at this head is a
  state the approval allows. Turning it off would undo an approved step.
- `--disable-auto` is a second write to GitHub that can fail the same way, and would leave the same gap. Reading the
  PR only changes the ledger.
- Once the ledger knows, the existing paths work: a withdraw of the merge approval turns auto-merge off.

`spec/expect.txt` moves `ApprovalTodayEnableErrorLost` to the broken variants as `ApprovalEnableErrorLost`
(the flag `ENABLE_ERROR_LOST` stays).

## Options not chosen

- Turn auto-merge off on GitHub with `disable_auto` after the error: see above.
- Treat the error as success when GitHub has auto-merge on: it would hide a failure of gh, which the user may need to
  look at (auth, network).

## Unverified

- That the real `gh pr merge --auto` fails after GitHub turned auto-merge on: the tests use a fake gh that does so.
- When `gh pr view` also fails right after, the ledger keeps auto-merge off as before (the first error is shown).
