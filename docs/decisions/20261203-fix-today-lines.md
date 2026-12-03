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

### RewakeNamesDue and AskWakeEachConversation

The rewake of the banto for answered asks that were not relayed (`src/askrelay.rs` rewake) named only the asks due
for it at that time. An ask answered a minute later waited for its own rewake, so the banto could end its turn with
it unrelayed (property `EveryAnsweredAskNamed` of `spec/Wake.qnt`). Now the text names every unrelayed ask
(`askrelay::unrelayed`). A rewake still happens only when some ask is due, and it counts and marks only the due asks
(`mark_rewoken`), so the times and the limit of each ask stay the same and no wake is added.

An answered ask the banto had not read woke each new conversation of an SDK banto once (`src/ask.rs` to_wake looked
only at `woke_session`), with no bound over the conversations (property `AskWakesBounded`). Now the asks table has a
column `wakes` (schema 1.11, a new minor step that adds the column with default 0). `ask::transition::woke` adds one
for each ask the notice woke for (not woken in this conversation yet and under the limit), and `to_wake` does not
take an ask as a trigger once it reached `limits::ASK_WAKES_MAX`. The limit is 1, the same as `ASK_WAKES_MAX` in the
instances of `spec/Wake.qnt`: the wake at the answer (`deliver::wake_ask`) or at the next idle counts, and a new
conversation is not woken again for the ask. After that:

- The ask is still at the head of the banto's `bnt inbox` (`ask::answered_open`) in any conversation.
- An ask with a ref keeps its rewakes (`askrelay::rewake`, up to `REWAKE_MAX`), which do not read `wakes`.
- The alarms of status: `alarm::answer_wait` names the ref message when it is a question or a final to the banto
  that has no answer after `[limits] answer_wait_min`, `alarm::banto_down` names unread messages while the banto is
  gone, and `alarm::agent_limited` names a banto at its usage limit. Read in the code, an unrelayed ask always has a
  ref message that is open (`ask::Relayed`); when that message is a question or a final, `answer_wait` names it in
  the end, whatever the banto's state.

`spec/expect.txt` moves both lines to the broken variants as `WakeRewakeNamesDue` and `WakeAskWakeEachConversation`
(the flags `REWAKE_NAMES_DUE` and `ASK_WAKE_EACH_CONVERSATION` stay).

`WakeTodayNoUnrelayedAlarm` stays. `bnt ask --ref` also takes a declaration info to the banto (`ask::put`,
`message::is_declare`). Such a message is not done when read, and `answer_wait` reads only questions and finals, so
an unrelayed ask on a declaration info that the banto read has no alarm while the banto is gone or past its rewakes.
The comment of the flag `NO_UNRELAYED_ALARM` now says so.

Options not chosen:

- Keep the count in meta, as the rewake count (`ask_rewake:<id>`): it needs a new meta key name in `src/names.rs`,
  and the asks row already holds `woke_session` for the same wake.
- A limit above 1: the model checks 1, and after the first wake the inbox, the rewake and the alarms cover the ask.
- Count every ask the wake notice names: an ask named only beside the one that woke would use up its limit without
  waking the banto.

Unverified:

- That a real SDK banto gets a new `session_id` in `convs` for a new conversation: the test changes the row by hand.
- A refless ask that is past its limit is not in any alarm (it cannot be relayed; it stays in the inbox until read).

## Options not chosen

- Turn auto-merge off on GitHub with `disable_auto` after the error: see above.
- Treat the error as success when GitHub has auto-merge on: it would hide a failure of gh, which the user may need to
  look at (auth, network).

## Unverified

- That the real `gh pr merge --auto` fails after GitHub turned auto-merge on: the tests use a fake gh that does so.
- When `gh pr view` also fails right after, the ledger keeps auto-merge off as before (the first error is shown).
