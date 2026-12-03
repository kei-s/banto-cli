# A lead's wait returns once for a stopped reviewer, as for a stopped worker

Date: 2026-12-02. PR: (not opened yet)

## Context

A lead's `bnt wait` returned for a worker that stopped without reporting (its terminal ended, or stayed idle past
`BANTO_WORKER_IDLE_MS`), but not for a reviewer. The reviewer's Stop hook blocks once when there is no report; after
that the reviewer goes idle and nothing wakes the lead, whose background wait runs up to `wait::LEAD_MAX_S` (24 hours).
The Quint model `spec/Mail.qnt` showed it (`MailTodayWaitWorkerOnly` broke `WaitReturnsOnStop`).

A second gap was in the same check: a wait without a name returned for an awaiting worker whose terminal had ended
each time it ran, and for one that stayed idle once per threshold in each call, so the same stop could wake the lead
again and again (`MailTodayStaleGone` broke `NoReturnForOldStop`).

## Decision

- `wait::unreported_workers` is the one judgment of who owes the lead a report: workers (as before) and reviewers (a
  terminal with the role `reviewer:<task>`, the task not merged or cleaned up, and no report from it after the later
  of its last launch and the last rework or answer to it). It also gives when that span began. `wait::wait`,
  `wait::worker_stopped_since` and `guide::worker_peers` use its result and do not choose again.
- `wait::worker_stopped_since` takes the start of the span from that result (for a reviewer, a stop before its launch
  is not counted) and also gives a time for an ended terminal (terms.status_at), so every stop has a time.
- A wait without a name returns once for each stop: when it returns for one it writes an event (`op=stop-told`, the
  terminal and that time), and later waits do not return for the same terminal and time. A new stop (a new state, a
  new turn end, a rework or a relaunch) has a new time and returns again. A wait that names the task (`--worker`) still
  returns for the current stop.
- This one mark also does the work of `op=gone-told` from `docs/decisions/20261203-lead-wait-gone-once.md` (main
  added it while this branch was open; the merge keeps one way to record and check a told stop, not two). The rule of
  that record stays: an ended worker is told once, again after a relaunch that ends too (the relaunch gives the
  terminal a new status time, so the stop has a new time and no launch row is needed), and not while the gate holds
  the relaunch of that worker (`loadgate::pending_refusals`; the wait waits for the gate). `wait::stop_unseen` holds
  both checks, and `wait::tell_stop` checks again inside the write that records the mark, so two waits at the same
  time do not both return. The events op is `names::OP_STOP_TOLD` (data `term` and `since`).
- What this changes in `docs/decisions/20261203-lead-wait-gone-once.md` (now superseded by this record): the mark
  `op=gone-told` is merged into `op=stop-told`, and the names it gives no longer exist (`names::OP_GONE_TOLD`,
  `wait::gone_unseen` and `wait::tell_gone` are now `names::OP_STOP_TOLD`, `wait::stop_unseen` and `wait::tell_stop`).
  Its gate rule is kept as it was. Old `op=gone-told` rows in a ledger are not read any more: after the upgrade, a
  worker that ended before it is told once more (when the gate does not hold its relaunch), and then not again.
- The threshold stays `BANTO_WORKER_IDLE_MS` (5 minutes by default) for reviewers too. A reviewer that is still reading
  is working in hc and does not count as stopped.
- In the model, `WaitReturnsOnStop` gets a bound `K_STOP` (11, the smallest that passes; checked in `MailLeadStop`).
  It was 10 before the merge with main: main's `PartyGated` (the gate refuses the relaunch of an ended worker) adds one
  step of the lead, and with 10 the check finds a run of depth 16 where a reviewer stops, a worker ends, its relaunch
  is refused, and the wait returns for the reviewer 11 steps after its stop. The waiting of the code did not change.
  The two "today" instances become the broken variants `MailWaitWorkerOnly` and `MailStaleGone` (main moved
  `MailStaleGone` too; the merged model has one line for it, with main's `PartyGated` and `K_TELL`).

## Options not chosen

- A separate threshold for reviewers: no caller needs it; one threshold keeps one judgment.
- Returning for an ended worker each time (as before, to remind the lead to restart it): `bnt next` keeps showing
  the stopped worker, so the lead is not left without the step, and a background wait that returns at once each time
  only wakes the lead with the same news.
- Keeping main's `op=gone-told` (keyed to the last launch of the task) for ended workers beside `op=stop-told` for
  the rest: two marks for one question ("was this stop told"), and a launch row does not tell apart two idle stops
  of one launch.
- Remembering the told stops inside the wait process only: each `bnt wait` is a new process, so it would not stop the
  next wait from returning for the same stop.

## Unverified

- The hand for a stopped reviewer (`bnt reviewer <task> --again`) was checked only with the fake terminal host of the
  tests, not with a real reviewer.
