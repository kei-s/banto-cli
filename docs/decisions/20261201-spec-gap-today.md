# The models hold what the code does not do yet

Date: 2026-12-01. PR: none yet

## Context

A review of the interactions between the roles found gaps between the Quint models in `spec/` and the code: behavior
of the code that no model had, properties without a broken variant that breaks them, and places where the code today
does not hold a property that the design wants. A model that only follows the code cannot show the last kind: its
properties would be written so that they pass. The models must say what the design wants, show where the code does
not hold it yet, and still keep `scripts/spec-verify` green, so that CI catches a new fault.

This request changes only the models (`spec/*.qnt` and `spec/expect.txt`), not the code. It follows the instance
forms of `docs/decisions/20261126-quint-spec.md` (pass instances, `*Base` instances, broken variants).

## Decision

### The Today form

- The model with every flag off is the intended design, the code after its fix. New properties go into `Ind` (the
  safety properties) or `Bounded` (the bounded ones), as the module already does, and the existing pass instances
  keep passing.
- What the code does today (or the code that is missing) is a new `const` flag of the module, like the flags of the
  broken variants. Every instance of the module sets it (false in all but one).
- Each such flag has one instance `<Module>Today<Topic>` with the flag true, and one line in `spec/expect.txt`:
  `<Module> <Module>Today<Topic> invariant:<Property>`. So the check passes only while the code's behavior still
  breaks the property.
- These lines stand at the end of their module's part of `spec/expect.txt`, under the comment
  `# today: the code does not hold these yet (the fix moves the line to the broken variants)`.
- The PR that fixes the code keeps the flag and the instance, and moves the line up to the broken variants (its name
  may lose `Today`): the fixed code holds the property, and the flag is then a broken variant that must break it.
- A gap that is only "the property exists but no broken variant breaks it" gets a normal broken variant.
- Next to each new flag and property, a short comment says what it is, and for a Today flag, which part of the code
  (a file or function under `src/`) it stands for, or "no code yet".

### The Today lines

| instance | property | what the code does today | code |
|---|---|---|---|
| MailTodaySendGap | NoSendWhileWaiting | a delivery looks at the wait lock, then calls hc get and hc send in later steps, so a wait can start between them and the send comes while it waits | `src/deliver.rs` deliver_inner |
| MailTodaySdkIgnoresWait | NoPushWhileWaiting | a delivery to an SDK host does not look at the wait lock (only a terminal is held off while it waits) | `src/deliver.rs` deliver_inner |
| MailTodayDeadSentSilent | DeadRecipientIsTold | the banto is told only of unread messages to a gone recipient that were not sent | `src/deliver.rs` undelivered, stale_wake |
| MailTodayBgWaitLost | UnreadReadWithinK | nothing finds a wait in the background that was killed, so its messages wait | no code yet (`src/wake.rs` would hold it) |
| MailTodayNoBlockedAlarm | StuckAgentIsTold | nothing tells the banto that an agent waits for a permission or hit its usage limit | no code yet (`src/alarm.rs`) |
| MailTodayNoLimitResume | StuckAgentIsTold | nothing starts an agent again after its usage limit ended | no code yet |
| MailTodayWaitWorkerOnly | WaitReturnsOnStop | a lead's wait returns for a stopped worker only, not for a stopped reviewer | `src/wait.rs` wait, unreported_workers |
| MailTodayStaleGone | NoReturnForOldStop | a lead's wait returns for a worker that is gone each time, also when it was gone from the start | `src/wait.rs` wait |
| WakeTodayNoUnrelayedAlarm | UnrelayedIsAlarmed | no alarm names an answered ask that waits on a banto that is gone, limited or past its rewakes | no code yet (`src/alarm.rs`) |
| WakeTodayMergeWakesOnly | MergedHeldCloses | a merged PR of a held job only wakes the banto, a bounded number of times; the job waits for bnt reopen | `src/heldpr.rs` wake |
| WakeTodayHeldReasonAgain | HeldWakeOncePerHold | the held PR mark keeps only the last reason, and a read with no change clears it, so a reason wakes again | `src/heldpr.rs` refresh |
| WakeTodayAnswerBeforeRelay | NoLostAskAnswer | the banto's answer to a question does not look for an answered ask on it that the banto has not read | no code yet (`src/cli/post.rs` would hold it) |
| WakeTodayRewakeNamesDue | EveryAnsweredAskNamed | a rewake names only the asks due for it, not every answered ask that is not relayed | `src/askrelay.rs` rewake |
| WakeTodayAskWakeEachConversation | AskWakesBounded | an unread answered ask wakes each new conversation of the banto once, with no bound over the conversations | `src/ask.rs` to_wake |
| JobLifeTodayWithdrawKeepsAwaiting | AwaitingFinalLeaves | when the lead withdraws its final, the job stays awaiting_final (no new final, no wait) | `src/message.rs` withdraw |
| ApprovalTodayHeadByAnswerTime | MergeIsWhatFinalShowed | the merge approval is bound to the PR head at answer time, not compared with the head the question showed | `src/approval.rs` Approval::head, `src/message.rs` post_answer |
| ApprovalTodayExtraKinds | GrantsWereAsked | an answer by the user's route may carry approval kinds the question did not ask for | `src/message.rs` check_answer_approvals |
| ApprovalTodayInstallAnySha | InstallIsMergedHead | the install gate does not look at which head it installs | `src/cli/selfinstall.rs` gate_check |
| ApprovalTodayEnableErrorLost | LedgerKnowsMerge | when gh pr merge --auto fails after GitHub turned auto-merge on, the ledger keeps auto-merge off | `src/flow.rs` automerge_enable |
| ApprovalTodayChildUngated | NoOutsideOpWithoutApproval | a child process of the agent (another claude it starts) runs an always-ask tool without the pre-tool gate | no code yet |
| HandoffTodayClearSilent | NewBantoReadsWithinK | a /clear of the terminal banto without a handoff note gives the new conversation nothing: messages delivered to the old one and unread wake nobody again | `src/handoff.rs` wake, `src/hook.rs` session_start |
| HandoffTodaySwapSilent | NewBantoReadsWithinK | a take-over (bnt banto start --sdk --take-over) puts no start text: the new banto is not told of the messages delivered to the old one and unread | `src/sdk.rs` cmd_banto_start |
| SlotsTodayChildOutlives | AtMostNSlots | the holder of a slot is killed and its command runs on in its own session, while the slot's flock goes with the holder | `src/slot.rs` run_cmd |

### New properties

| module | property | what it says |
|---|---|---|
| Mail | NoPushWhileWaiting | no push at all while the recipient's wait waits for messages: no hc send, and no input to an SDK host |
| Mail | DeadRecipientIsTold | the banto is told of an unread message whose recipient is gone, also when it was sent |
| Mail | StuckAgentIsTold | the banto is told of an agent that is blocked or limited, and an agent whose limit ended is started again |
| Mail | WaitReturnsOnStop | a lead's wait does not end at its limit while a stop or end of a worker or reviewer is new |
| Mail | NoReturnForOldStop | a lead's wait returns only for a new stop or end, not for one it returned for, nor for an event that needs no hand |
| Mail | WaitReturnsOnMail (changed) | also: a wait never returns while it leaves out an unread message |
| Wake | UnrelayedIsAlarmed | someone knows of every answered ask: the banto can work on it, or an alarm names it |
| Wake | NoWakeForRelayed | no rewake is due for an ask that was relayed |
| Wake | EveryAnsweredAskNamed | every rewake names every answered ask that is not relayed |
| Wake | NoLostAskAnswer | the banto never answers a question whose ask has an answer it did not read |
| Wake | AskWakesBounded | one answered ask wakes the banto a bounded number of times, however many conversations it has |
| Wake | HeldWakeOncePerHold | the held PR wakes the banto only for a held job, and once per reason in one hold |
| Wake | MergedHeldCloses | a held job whose PR merged is reopened |
| JobLife | AwaitingFinalLeaves | a job whose final the lead withdrew leaves awaiting_final within a bound |
| Approval | UserApprovalHasRecord | an approval by the user's route has a record of the user's words |
| Approval | GrantsWereAsked | an answer approves only kinds that its question asked for |
| Approval | InstallIsMergedHead | an install builds the head that was merged |
| Approval | LedgerKnowsMerge | GitHub merges only while the ledger has auto-merge on |
| Approval | DelegatedCarryInScope | a delegated approval is carried to another head only while the delegation covers the job |
| Approval | MergeIsWhatFinalShowed | the lines GitHub merged are those of the head the question showed when the user approved |
| Handoff | NoteGivenOnce | a terminal banto's handoff note is given at most once: the SessionStart that gives it removes the mark |

`NewBantoReadsWithinK` of Handoff now also covers a /clear of a terminal banto and a take-over by another SDK banto
(the new paths of the model). The broken variant of each new property is in `spec/expect.txt`, or its Today line is
above.

`K_WAIT` in `spec/Mail.qnt` went down from 14 to 11, the smallest bound that passes: a worker on the SDK surface no
longer gets pushes while it waits, so the longest wait is shorter.

## Options not chosen

- A separate file of known failures that `scripts/spec-verify` reads: a second list to keep in step with
  `spec/expect.txt`, and a change to the script. The Today lines are normal lines of `spec/expect.txt` and need no new
  code.
- Leaving the properties out of the models until the code is fixed: the models would only follow the code, and the
  gaps would be in no file that a check reads.

## Unverified

The gaps this request does not model:

- The rounds between a worker and a reviewer, and the cap on reworks: they need a new module, so a new job in
  `.github/workflows/spec.yml`. A later request.
- A wait at its time limit that does not wait long for the delivery lock: it is about time, which Quint does not
  model.
- Ask drafts and their states, the land sequence, and a lead's wait under a watcher: there is no code yet; model them
  with the code.
- In Handoff: a second /clear before the first turn of the conversation that got the note (the note is not given
  again), a take-over to or from a terminal banto (bnt banto register --take-over), and a lead's conversation that bnt
  reopen moves to a new host (it resumes the same conversation).

The fixed designs that the models chose and that have no code yet; each needs a decision when the code is fixed:

- The job rule awaiting_final -> active after the lead withdraws its final (T14 in `spec/JobLife.qnt`).
- bnt reopening a held job whose PR merged by itself (CloseMerged in `spec/Wake.qnt`).
- One wake per reason per hold (HeldWakeOncePerHold in `spec/Wake.qnt`), while the code today wakes again after the
  change goes away.
- A lead's wait that returns once for a worker that was gone from the start (the Today line MailTodayStaleGone in
  `spec/Mail.qnt`), while the code today returns each time; that may be meant for restarts.
- After a /clear without a note, and after a take-over, the new banto is told of the messages delivered to the old
  conversation and unread (a start context and the kick, or a start text, as `sdk::cmd_relaunch` does for a
  replacement).
