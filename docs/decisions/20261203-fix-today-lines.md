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

### MergeWakesOnly

When the PR of a held job merged by auto-merge, the reader of held PRs (`src/heldpr.rs`) only woke the banto, at most
`HELD_PR_WAKES_MAX` times in one hold, and the job stayed held until the banto ran `bnt reopen`. A banto busy with
something else could leave it held (property `MergedHeldCloses` of `spec/Wake.qnt`).

Now `heldpr::refresh`, when it judges a read as merged, reopens the job itself before it records the read. It calls
`lifecycle::reopen_launch` with bnt in the banto's role. That function is the body of `bnt reopen`, moved from
`src/cli/start.rs` (the hc check of the lead's terminal, `reopen_tx`, and the start of the lead in a terminal or in the
Agent SDK host); `bnt reopen` now parses its arguments, calls it and prints the same lines. The reopened lead takes
the job on from `bnt next`, as after the banto's reopen. The job is then not held, so its mark in the meta row is
dropped and no wake comes for the merge.

The lead is started from the reader's child (`bnt hook held-pr`), because that is the one place that sees the merge,
and it already runs apart from the watcher and the SDK tick (its own process group, null stdio, its own lock). The
start of the lead and the wait for its trust prompt happen there, so neither the watcher nor the tick waits longer.

When the reopen fails (the lead's agent still runs in its terminal, hc does not answer, the config is broken, the
agent cannot start), the read is recorded as before: the merge is a reason, and `heldpr::wake` wakes the banto with
`bnt reopen <job>`, at most `HELD_PR_WAKES_MAX` times in the hold. The banto's reopen then shows why it is refused.

Only the reopen is automatic, not the close. `CloseMerged` in the model moves the job out of held and lets the lead
take it on; the cleanup of the worktrees and the final to the banto are the lead's steps after a merge.

`spec/expect.txt` moves `WakeTodayMergeWakesOnly` to the broken variants as `WakeMergeWakesOnly` (the flag
`MERGE_WAKES_ONLY` stays).

Options not chosen:

- Call only `lifecycle::reopen_tx`: the job would be active with no lead, would look down, and the banto would have to
  run `bnt reopen` anyway.
- Copy the steps of `bnt reopen` into `src/heldpr.rs`: two copies of one procedure that drift apart.
- Run `bnt reopen <job>` as a child: the banto's role comes from the registered agent's pid, which a child of the
  reader does not have.
- Close the job (`close_held_tx`) without a lead: it closes with result abort and skips the cleanup and the final.
- Reopen in `heldpr::wake`: it runs inside the watcher's and the tick's judgment, which must not start a lead.

Unverified:

- A real Claude Code lead started from the reader's child: the tests use a fake hc and a fake claude. The child gets
  the environment of the watcher or the SDK host, the same one that `bnt reopen` gets from the banto's terminal.
- The reopen is done with no request body: the lead learns of the merge from `bnt next`.

### AnswerBeforeRelay

The banto could answer a question with `bnt post answer <id>` while the user's answer to an ask on that question
(`bnt ask --ref <id>`) waited unread. The answer message makes the ask count as relayed (`ask::Relayed::Answered`),
so the rewake, the Stop check and the alarms stop naming it, and the user's answer was never read (property
`NoLostAskAnswer` of `spec/Wake.qnt`).

Now `message::post_answer`, for the banto, looks for an answered ask on the message that is not relayed and not read
(`ask::unread_answer_on`: `seen_at` is NULL). When there is one, nothing is posted: exit 5 (`Guard`, reason `guard`
in `--json`) and the fix line names `bnt inbox`. `bnt inbox` lists the ask with the user's answer and marks it read,
and then the same post answer passes. The check sits right after the message is found to be answerable, before
anything else of the answer is read. The ui's answers are not checked: the ui is the user.

`spec/expect.txt` moves `WakeTodayAnswerBeforeRelay` to the broken variants as `WakeAnswerBeforeRelay` (the flag
`ANSWER_BEFORE_RELAY` stays). `spec/map.txt` maps `src/ask.rs` to `spec/Wake.qnt` too: the asks' wakes and their
relay are in that model.

The lead guide (`src/guide.rs`) now says that on a merged PR of a held job bnt reopens the job itself, and the banto
is woken only for the other reasons or when that reopen fails (MergeWakesOnly above).

Options not chosen:

- A new exit code or reason word: exit 5 is already "guard not satisfied (unread messages, …)", which is this case.
  A new word would need `src/error.rs` and `docs/reference/machine-codes.md` for no new action by the caller.
- Count the ask as read when it was woken for (`woke_session`): a wake names the ask but does not show the answer;
  only `bnt inbox` prints it.
- Print the user's answer in the refusal and mark it read: one command would both read and refuse, and a banto that
  ignores the output would pass on the second try.

Unverified:

- The tests write the ask row in the ledger and answer it as the ui; a real SDK banto with `[ask] channel = ledger`
  was not run.

### DeadSentSilent

A message that was sent to a worker, a reviewer or a lead and is still unread when that recipient's terminal ends
was named by nobody. The stale notice (`deliver::stale_due`, given by the terminal watcher and `bnt sdk tick` through
`deliver::stale_wake`) looked only at undelivered messages (`deliver::UNDELIVERED_WHERE` leaves out sent ones), and
the sent message gets no delivery attempt that could find the terminal gone. Its wait cannot read it either (property
`DeadRecipientIsTold` of `spec/Mail.qnt`).

Now `deliver::dead_sent` lists the sent messages that are still unread (the same open-job condition as undelivered)
whose recipient's latest terminal row is gone in the ledger (`terms.status`, which the watcher, a delivery and a wait
copy from hc), or that has no terminal row. `stale_due` adds them, minus held jobs, to the undelivered ones. They take
the same path as an undelivered message whose terminal ended: the gone wait (`GONE_STALE_MINUTES` after the post),
the same lines of `hook::stale_reason` (the lead's next step and `bnt withdraw`), and the same mark
(`deliver::mark_stale_woken`), so each message wakes the banto once. They are never redelivered (`dead_sent` is not
part of `watched_undelivered`).

`spec/expect.txt` drops `MailTodayDeadSentSilent`: the broken variant `MailDeadSentSilent` (flag `DEAD_SENT_SILENT`)
already checks `DeadRecipientIsTold`, and the code is the side with the flag off. The same request drops
`MailTodayNoBlockedAlarm`: read in the code, `alarm::agent_blocked` shows a lead, worker or reviewer whose terminal
is blocked, and `alarm::agent_limited` (with the mark of `hook::limited`) one whose turn ended on a usage limit, while
the state lasts; the broken variant `MailNoBlockedAlarm` keeps the flag `NO_BLOCKED_ALARM`.

- Not chosen: an alarm of status for such messages (`src/alarm.rs`). An alarm shows only on a status read and does not
  wake the banto; the stale notice already wakes it once per message with the lead's next step.
- Not chosen: write a `returned` row when the terminal ends, so that the message is undelivered again. It would make
  the redelivery try a gone terminal and change what "delivered" means for every reader of the deliveries.
- Not chosen: count the gone wait from the time the terminal ended (`terms.status_at`). The undelivered case counts
  from the post, and the latest terminal of a restarted recipient is not gone, so the notice does not fire then.
- Unverified: the wording of `hook::stale_reason` says "undelivered" for a sent message too (`src/hook.rs` is out of
  this task's paths).
- Unverified: an SDK recipient whose host is lost or closed (`terms.status` lost or closed) is not read as gone here,
  as delivery does not read it as gone either.

### BgWaitLost

A `bnt wait` that an agent runs in the background (Bash `run_in_background`) records the messages it takes as sent
(`wait::take_unread`, peer `wait`) before it prints them. When its shell is killed before the print, the messages
stay sent and unread: delivery skips sent messages, the agent is already idle so no Stop hook runs (the Stop hook
blocked nothing earlier, because the wait held its lock), and nothing sends them again (property `UnreadReadWithinK` of `spec/Mail.qnt`, flag `WAIT_DEATH_UNSEEN`).

Now `deliver::hand_back_lost_waits` finds them and hands them back (`deliver::hand_back`, a `returned` row), and
its caller redelivers them at once. A message is lost when all of these hold:

- it is sent and unread, of a job that has not ended and is not held, and its last attempt is the wait's `sent`
  (peer `wait`). A message an hc send or an SDK host delivered is left to the Stop hook, which hands it back already;
- that attempt is at least one watcher minute old (`deliver::minute_ms`), so a wait that just returned has time to
  print and to wake its agent;
- no wait holds the recipient's wait lock (`wait::waiting_for_message`): a running wait reads the messages itself;
- the recipient is idle. "Idle" is read from the ledger, `terms.status` of the recipient's latest terminal: `idle`
  or `done` (hc's word for a turn that ended). The watcher copies it from the hc events, and a delivery and a wait
  copy it from `hc get`. `working`, `blocked`, `gone`, `other` and no status are not idle; a working agent's print
  or its Stop hook reads the messages.

The terminal watcher calls it in `redeliver_due` (each poll, before it reads the undelivered messages) and adds the
IDs to the ones it hands to `bnt hook redeliver`. `bnt sdk tick` (the SDK banto's timer) calls it too and hands them
to `deliver::spawn_redeliver`, so its one input to the banto stays the same. The redelivery is the usual
`deliver_inner`: a wait that started since then gets them (`Waiting`), a working agent gets them at its Stop.

`spec/expect.txt` moves `MailTodayBgWaitLost` to the broken variants as `MailBgWaitLost` (the flag
`WAIT_DEATH_UNSEEN` and `K_MAIL = 40` stay). The table of `spec/Mail.qnt` maps `DeadWaitFound` to
`deliver::hand_back_lost_waits`.

- Not chosen: redeliver them only by time after the hand back (`Pending::at_once` keeps a handed back message for
  its interval). The message already waited a minute; one more interval adds waiting for no gain, since the
  recipient did not get it at all.
- Not chosen: read "idle" from the Stop hook (a mark that the turn ended with sent messages unread). The Stop hook
  passes while a wait lock is held, which is the case when the wait is killed later, so it never sees this state.
- Not chosen: find it in `src/wake.rs`. `wake` judges what wakes the banto; this is a delivery to a lead, worker or
  reviewer, next to `hand_back`.
- Unverified: a recipient whose terminal does not report its state to hc (`other`, as live worker terminals may be)
  is not read as idle, so its lost messages wait until its state is known.
- Unverified: the tests write the wait's `sent` row and the ledger state by hand; a real background wait killed by
  Claude Code was not run.
- Unverified: `bnt sdk tick` runs only for an SDK banto that is idle; the new call in it has no test of its own (the
  test drives the terminal watcher).

## Options not chosen

- Turn auto-merge off on GitHub with `disable_auto` after the error: see above.
- Treat the error as success when GitHub has auto-merge on: it would hide a failure of gh, which the user may need to
  look at (auth, network).

## Unverified

- That the real `gh pr merge --auto` fails after GitHub turned auto-merge on: the tests use a fake gh that does so.
- When `gh pr view` also fails right after, the ledger keeps auto-merge off as before (the first error is shown).
