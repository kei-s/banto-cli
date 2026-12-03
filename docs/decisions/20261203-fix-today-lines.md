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

### ChildOutlives

`bnt slot` and the verify child run their command in a new session (`sys::new_session`), so that a timeout or a
signal they catch stops the whole group. When the holder of the slot is killed with SIGKILL, nothing stops the
command, but the slot's flock went with the holder: another `bnt slot` took the slot while the first command still
ran, and more commands ran than there are slots (property `AtMostNSlots` of `spec/Slots.qnt`).

Now `slot::try_take` keeps, right after it takes the flock, a copy of the slot's fd that children inherit
(`sys::pass_to_children`: `fcntl(F_DUPFD, 20)`, a new fd without `FD_CLOEXEC`). A flock belongs to the open file and
lives until every copy of the fd is closed, so the command (and what it starts) keeps the slot taken until it ends,
also when the holder is gone. The fd is 20 or more because bash as an interactive login shell (`-lic`, how the
command is run) does not pass the inherited fds 3 to 19 on (seen with bash 3.2 of macOS: fd 19 did not reach the
command, fd 20 did). `flock` and `fcntl` work the same on macOS and Linux. It is done in `try_take`, so both holders
pass it: `bnt slot` (`run_cmd`, and the recorded run through `verify::run_in`) and the verify child.

`spec/expect.txt` moves `SlotsTodayChildOutlives` to the broken variants as `SlotsChildOutlives` (the flag
`CHILD_OUTLIVES` stays).

Options not chosen:

- Clear `FD_CLOEXEC` on the fd as it is: its number is below 20, so bash drops it (the new test failed this way).
- Clear `FD_CLOEXEC` only in the command's child (in `pre_exec` of `run_cmd`): it would leave the verify child and
  the recorded run of `bnt slot` (`verify.rs`) with the same fault, and needs the fd passed down to each spawn.
- Keep the command in the holder's session or process group so that it dies with the holder: a timeout and the
  signals need the command in its own session, and the holder's group is the caller's (a terminal or the agent).
- A watcher process that holds the flock and waits for the command's group: one more process and protocol for what
  the OS already does with an inherited fd.

Unverified:

- A process the command leaves running in the background (a daemon that does not close its fds) keeps the slot
  taken until it ends. The checks of this repository leave none (quint stops the Apalache server it starts).
- Short commands the holder runs while it holds the slot (git) also get the fd; they end at once, so they do not
  keep the slot.
- Linux (CI): the test runs there, but the fd range that bash drops was only looked at on macOS.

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
