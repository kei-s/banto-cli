Superseded by 20261225-hold-only-usage-limit.md (only which errors hold; the rest stays)

# A lead's wait tells a usage-limited worker as limited

Date: 2026-12-04. PR: #91

## Context

`docs/decisions/20261204-hold-delivery-while-limited.md` added the usage-limit mark (`alarm::limited_key`,
`alarm::is_limited`): delivery holds messages while it is there, `bnt next` shows the phase `limited`
(`guide::worker_peers`, `Held::Limited`, the mark wins over the hc state) and `bnt land` stops with
`land_why::LIMITED`. `bnt wait` did not read it. hc shows a worker or reviewer stopped on its usage limit as idle, so
after the idle threshold a lead's wait returned `Came::Stopped` ("stopped without reporting"), whose hand tells the
lead to send a rework or kill and relaunch it. That starts the agent again by `bnt`, which
`docs/decisions/20261204-remaining-today-lines.md` (Limit resume, option A) leaves to Claude Code's own continue.

## Decision

- `wait::wait` reads the marks of the awaiting workers and reviewers (`wait::limited_marks`, the key of
  `alarm::limited_key`, the same row as `alarm::is_limited`) in the same read transaction as the awaiting ones
  (`wait::unreported_workers`), each round.
- An awaiting party with the mark is never judged as stopped and does not return as a change of its terminal
  (`Came::Term`): the mark wins over the hc state, as in `bnt next`. The wait returns `Came::Limited` once per mark:
  `wait::tell_limited` writes the note `op=limit-told` (`names::OP_LIMIT_TOLD`, data `term` and `mark`, the value of
  the mark) in one write transaction that reads the mark and the note again, the same way as the stop-told note.
  After that the wait waits on (for messages, other parties, the end of the mark). A new mark (the next limit) has a
  new value and is told again. A `--worker` wait is told once per mark too.
- `bnt wait` prints `Got: terminal <key> is limited (...)` (`names::LIMITED_PHASE`) and the step of next's limited
  phase: wait; it goes on by itself; do not answer it and do not start it again. `bnt land` needs no change: it runs
  next after the wait returns, and next's limited phase stops it with `land_why::LIMITED`.
- `spec/Mail.qnt`: a party's mark (`plim`), `PartyLimit(p)` (the party stops on its limit; `PartyRun` drops the
  mark), and the property `LimitedIsNotToldStopped` (safety, in `Ind` and `Bounded`). Broken variant
  `MailWaitIgnoresLimit` (`WAIT_IGNORES_LIMIT`, the code before this record).

## Options not chosen

- Keep waiting while the mark is there and never return for it: the lead's background wait would not learn why the
  worker is quiet until it runs `bnt next`. Returning once per mark tells it once and does not loop.
- Key the told note by the stop time (`op=stop-told`): the stop time does not change when the limit ends, so a later
  real stop without a report at the same time would not be told.
- Read the mark of every watched terminal, not only the awaiting ones: a worker that already reported needs no hand,
  and a stale mark of a merged task's reviewer would wake the lead for nothing.

## Unverified

- A worker that hits its limit again before it ever runs a normal turn: `hook::limited::record` overwrites the mark
  with a new `at`, so the wait tells it again once.
