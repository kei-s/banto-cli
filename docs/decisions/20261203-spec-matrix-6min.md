# Re-split the spec verify matrix toward 6 minutes

Date: 2026-12-03. PR: #27

## Context

The `spec` workflow (`.github/workflows/spec.yml`) took about 7 to 8 minutes after
docs/decisions/20261201-stage-30-spec-matrix.md. Since PR #9 added many lines to `spec/expect.txt` (55 lines then, 100
now), it takes 13 to 17 minutes. The two slowest verify jobs, `Mail -MailLeadRead -MailWorkerRead Wake` and
`MailLeadRead MailWorkerRead Handoff`, ran 12 to 17 minutes each.

The seconds of each line come from the logs of three successful `spec` runs on GitHub (`gh run view <id> --log`;
`scripts/spec-verify` prints `<module> <instance> <result> <seconds>s` per line): A = 47016518651, B = 47015467478,
C = 47015112584. C ran on a branch whose Mail model had other instances (MailLeadStop, MailStaleGone,
MailWaitWorkerOnly instead of today's MailTodayWaitWorkerOnly and MailTodayStaleGone); those lines are not in the table,
and `-` marks a line the run did not have. "max" is the largest of the three, and the split below uses it.

| line | A | B | C | max |
|---|---|---|---|---|
| Mail MailBase | 32 | 29 | 39 | 39 |
| Mail MailLeadRead | 377 | 369 | 515 | 515 |
| Mail MailLeadWait | 99 | 106 | 102 | 106 |
| Mail MailWorkerRead | 230 | 227 | 312 | 312 |
| Mail MailWorkerWait | 77 | 79 | 74 | 79 |
| Mail MailReadBeforePrint | 14 | 13 | 13 | 14 |
| Mail MailUnlockBeforeReread | 14 | 13 | 15 | 15 |
| Mail MailBgWaitDies | 13 | 14 | 13 | 14 |
| Mail MailDeliverNoReread | 13 | 12 | 13 | 13 |
| Mail MailKeptDeferred | 13 | 13 | 14 | 14 |
| Mail MailNoHandBack | 13 | 13 | 13 | 13 |
| Mail MailLateSend | 13 | 13 | 13 | 13 |
| Mail MailSlowWait | 85 | 92 | 84 | 92 |
| Mail MailWaitSkipsSent | 14 | 13 | 14 | 14 |
| Mail MailIdleInCall | 13 | 14 | 13 | 14 |
| Mail MailWaitOnSend | 12 | 13 | 13 | 13 |
| Mail MailBgWaitFound | 16 | 15 | 17 | 17 |
| Mail MailStalls | 15 | 15 | 15 | 15 |
| Mail MailTodaySendGap | 13 | 13 | 13 | 13 |
| Mail MailTodaySdkIgnoresWait | 13 | 13 | 13 | 13 |
| Mail MailTodayDeadSentSilent | 13 | 13 | 13 | 13 |
| Mail MailTodayBgWaitLost | 14 | 13 | 13 | 14 |
| Mail MailTodayNoBlockedAlarm | 13 | 13 | 13 | 13 |
| Mail MailTodayNoLimitResume | 13 | 13 | 13 | 13 |
| Mail MailTodayWaitWorkerOnly | 13 | 13 | - | 13 |
| Mail MailTodayStaleGone | 14 | 14 | - | 14 |
| Wake WakeBase | 24 | 25 | 24 | 25 |
| Wake WakeAll | 18 | 18 | 17 | 18 |
| Wake WakeNoUnreadMark | 10 | 10 | 10 | 10 |
| Wake WakeMarkBeforePost | 9 | 9 | 8 | 9 |
| Wake WakeSdkSkipsHeld | 9 | 9 | 9 | 9 |
| Wake WakeNoRewake | 8 | 9 | 9 | 9 |
| Wake WakeFreeSlot | 11 | 11 | 10 | 11 |
| Wake WakeLimited | 10 | 10 | 10 | 10 |
| Wake WakeHeld | 13 | 13 | 13 | 13 |
| Wake WakeNoStopBlock | 9 | 9 | 9 | 9 |
| Wake WakeRelayedRewake | 9 | 9 | 9 | 9 |
| Wake WakeHeldNoLiveCheck | 9 | 10 | 8 | 10 |
| Wake WakeHeldMarkDeferred | 9 | 9 | 9 | 9 |
| Wake WakeTodayNoUnrelayedAlarm | 9 | 9 | 9 | 9 |
| Wake WakeTodayMergeWakesOnly | 9 | 9 | 9 | 9 |
| Wake WakeTodayHeldReasonAgain | 9 | 10 | 9 | 10 |
| Wake WakeTodayAnswerBeforeRelay | 9 | 9 | 8 | 9 |
| Wake WakeTodayRewakeNamesDue | 9 | 9 | 9 | 9 |
| Wake WakeTodayAskWakeEachConversation | 9 | 9 | 9 | 9 |
| JobLife JobLifeBase | 30 | 16 | 18 | 30 |
| JobLife JobLifeOne | 9 | 7 | 6 | 9 |
| JobLife JobLifeReopenDone | 9 | 6 | 5 | 9 |
| JobLife JobLifeCloseNoRecount | 8 | 6 | 6 | 8 |
| JobLife JobLifeKeepWaitOk | 8 | 5 | 5 | 8 |
| JobLife JobLifeSlowClose | 9 | 7 | 6 | 9 |
| JobLife JobLifeTodayWithdrawKeepsAwaiting | 9 | 6 | 5 | 9 |
| Approval ApprovalBase | 33 | 23 | 29 | 33 |
| Approval ApprovalAll | 412 | 296 | 305 | 412 |
| Approval ApprovalQuestions | 52 | 52 | 68 | 68 |
| Approval ApprovalReadWithdrawn | 10 | 9 | 11 | 11 |
| Approval ApprovalUseUp | 9 | 10 | 12 | 12 |
| Approval ApprovalNoCarryCheck | 10 | 10 | 12 | 12 |
| Approval ApprovalToBaseByTime | 10 | 10 | 12 | 12 |
| Approval ApprovalLeadPushOpen | 11 | 10 | 13 | 13 |
| Approval ApprovalWithdrawKeepsAuto | 9 | 10 | 12 | 12 |
| Approval ApprovalInstallNoMergeCheck | 10 | 10 | 12 | 12 |
| Approval ApprovalInstallReadsWithdrawn | 10 | 9 | 12 | 12 |
| Approval ApprovalUiApproves | 9 | 10 | 11 | 11 |
| Approval ApprovalDoneNotWithdrawn | 10 | 9 | 11 | 11 |
| Approval ApprovalMergeUnseen | 10 | 10 | 12 | 12 |
| Approval ApprovalTextNoRecord | 9 | 9 | 11 | 11 |
| Approval ApprovalDelegNoRecheck | 10 | 10 | 12 | 12 |
| Approval ApprovalTodayHeadByAnswerTime | 15 | 15 | 18 | 18 |
| Approval ApprovalTodayExtraKinds | 9 | 9 | 11 | 11 |
| Approval ApprovalTodayInstallAnySha | 9 | 9 | 11 | 11 |
| Approval ApprovalTodayEnableErrorLost | 10 | 10 | 12 | 12 |
| Approval ApprovalTodayChildUngated | 9 | 9 | 11 | 11 |
| Handoff HandoffBase | 19 | 19 | 24 | 24 |
| Handoff HandoffAll | 9 | 9 | 11 | 11 |
| Handoff HandoffNoCarry | 9 | 8 | 10 | 10 |
| Handoff HandoffNoPromptFirst | 8 | 9 | 11 | 11 |
| Handoff HandoffNoCarryPrompt | 8 | 8 | 10 | 10 |
| Handoff HandoffTermBase | 19 | 19 | 23 | 23 |
| Handoff HandoffSwapBase | 20 | 20 | 24 | 24 |
| Handoff HandoffTerm | 8 | 8 | 10 | 10 |
| Handoff HandoffSwap | 9 | 9 | 10 | 10 |
| Handoff HandoffNoStartText | 9 | 9 | 11 | 11 |
| Handoff HandoffWakeKeepsMark | 7 | 7 | 10 | 10 |
| Handoff HandoffTodayClearSilent | 8 | 8 | 10 | 10 |
| Handoff HandoffTodaySwapSilent | 8 | 8 | 9 | 9 |
| Slots SlotsBase | 62 | 44 | 42 | 62 |
| Slots SlotsVerifySlot | 15 | 11 | 10 | 15 |
| Slots SlotsVerifyWorker | 14 | 9 | 8 | 14 |
| Slots SlotsTwoBase | 129 | 133 | 210 | 210 |
| Slots SlotsTwo | 18 | 13 | 11 | 18 |
| Slots SlotsNoFlock | 11 | 8 | 7 | 11 |
| Slots SlotsNoQueueCheck | 10 | 7 | 7 | 10 |
| Slots SlotsTwoNoQueueCheck | 11 | 8 | 6 | 11 |
| Slots SlotsNoExpiry | 11 | 8 | 6 | 11 |
| Slots SlotsDeadStep | 10 | 7 | 7 | 10 |
| Slots SlotsPauseIgnored | 11 | 8 | 7 | 11 |
| Slots SlotsPauseBlocksWorker | 11 | 8 | 6 | 11 |
| Slots SlotsNoGateWake | 10 | 7 | 7 | 10 |
| Slots SlotsTodayChildOutlives | 11 | 8 | 7 | 11 |

By module (the sum of max): Mail 1,418 s, Approval 729 s, Slots 415 s, Wake 206 s, Handoff 173 s, JobLife 82 s;
3,023 s together.

The set up of each verify job (the job time less the seconds of its lines) was 14 to 27 s in these runs; the start of
the runners and the `spec` job after the matrix add about 40 s more to the workflow. So "about 1.5 minutes of set up"
over the lines of the slowest job is a safe estimate of the workflow time.

## Decision

The verify matrix has ten jobs instead of five. Only how the lines are split changes: no model, no line of
`spec/expect.txt`, no step of the jobs and no cache changes.

| job (`args`) | lines | seconds (sum of max) |
|---|---|---|
| `MailLeadRead` | 1 | 515 |
| `ApprovalAll` | 1 | 412 |
| `MailWorkerRead` | 1 | 312 |
| `JobLife MailLeadWait MailWorkerWait` | 9 | 267 |
| `Approval -ApprovalAll -ApprovalBase -ApprovalTodayHeadByAnswerTime` | 18 | 266 |
| `Handoff MailSlowWait` | 14 | 265 |
| `SlotsTwoBase ApprovalBase ApprovalTodayHeadByAnswerTime` | 3 | 261 |
| `Mail -MailLeadRead -MailWorkerRead -MailLeadWait -MailSlowWait -MailWorkerWait -MailBase -MailBgWaitFound` | 19 | 258 |
| `Wake MailBase` | 20 | 245 |
| `Slots -SlotsTwoBase MailBgWaitFound` | 14 | 222 |
| together | 100 | 3,023 |

- Three lines are longer than 4.5 minutes alone: MailLeadRead (369 to 515 s), ApprovalAll (296 to 412 s) and
  MailWorkerRead (227 to 312 s). Each has a job of its own and is not split further: a line is one `quint verify`
  run, and `scripts/spec-verify` cannot split it. MailLeadRead sets the floor of the workflow: about 7.5 to 10
  minutes (369 to 515 s plus the set up), not 6.
- Every other job has at most 270 s of lines, so about 6 minutes or less with 1.5 minutes of set up.
- Each module is named whole by one job (Mail, Approval, Slots, Wake, Handoff, JobLife), so a new line of
  `spec/expect.txt` goes to that job with no change to the matrix. The heavy instances of a module are taken out with
  `-<name>` and named in a job with room.
- `scripts/check-spec-jobs.sh` passes: 10 jobs run the 100 lines, each once.
- The comments of `spec.yml` about the times now say the slowest job is MailLeadRead alone (up to about 10 minutes)
  and the others are about 6 minutes or less.

With `models` and `spec`, a run has 12 jobs, under the 20 jobs a free plan runs at once. The runner minutes grow by
five set ups (about 2 minutes per run), free while the repository is public.

## Options not chosen

- Running several lines at the same time inside one job (4 CPUs, 16 GB per runner): `scripts/spec-verify` runs one
  check at a time and gives each 2 GB of heap and 4 workers of the explicit search; running them side by side changes
  the script, and the checks would compete for the CPUs. It does not make the longest line shorter either.
- Shorter bounds or smaller instances for the heavy lines: changes the models and what they prove; out of the scope
  of this change (the models must not change). It is the only way to get MailLeadRead under 6 minutes.
- One job per line (100 jobs): more than the 20 jobs that run at once, so the jobs would queue; the longest line is
  still the floor.
- A larger runner: billed even for public repositories, and a single `quint verify` run gains little from more CPUs.
- Fewer jobs with more lines each (8 or 9): every job over 270 s of lines would pass 6 minutes.

## Unverified

- The workflow time of the new split: checked only by the CI run of the pull request.
- MailLeadRead (369 to 515 s), ApprovalAll (296 to 412 s) and MailWorkerRead (227 to 312 s) are each longer than
  4.5 minutes alone, so the workflow takes about 7.5 to 10 minutes, not 6. The 515 s of MailLeadRead comes from run C,
  whose Mail model differed from today's; on today's model it may be nearer 370 s.
- The times come from three runs; runner speed and `quint verify` vary from run to run.
