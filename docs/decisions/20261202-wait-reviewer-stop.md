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
- The threshold stays `BANTO_WORKER_IDLE_MS` (5 minutes by default) for reviewers too. A reviewer that is still reading
  is working in hc and does not count as stopped.
- In the model, `WaitReturnsOnStop` gets a bound `K_STOP` (10, the smallest that passes; checked in `MailLeadStop`), and
  the two "today" instances become the broken variants `MailWaitWorkerOnly` and `MailStaleGone`.

## Options not chosen

- A separate threshold for reviewers: no caller needs it; one threshold keeps one judgment.
- Returning for an ended worker each time (as before, to remind the lead to restart it): `bnt next` keeps showing
  the stopped worker, so the lead is not left without the step, and a background wait that returns at once each time
  only wakes the lead with the same news.
- Remembering the told stops inside the wait process only: each `bnt wait` is a new process, so it would not stop the
  next wait from returning for the same stop.

## Unverified

- The hand for a stopped reviewer (`bnt reviewer <task> --again`) was checked only with the fake terminal host of the
  tests, not with a real reviewer.
