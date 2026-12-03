# One live (job, role) per terminal name

Date: 2026-12-04. PR: #52

## Context

The investigation of B471 (an old `bnt wait` that ran out of time went past its bound) found how two live roles can share
one terminal name. The wait lock (`wait::wait_lock_path`) is keyed by (job, role), but the delivery lock
(`deliver::deliver_lock_path`) is keyed by the terminal name. `context::JobTerm::name` joins `bnt-<short>`,
`bnt-<short>-<task>` and `bnt-<short>-<task>-reviewer` with `-`, and shorts and task names may hold `-` too, so two
different (job, role) pairs can get the same name:

- the worker `cursor` of a job with short `conv` and the lead of a job with short `conv-cursor` are both
  `bnt-conv-cursor`;
- in one job, the worker `x-reviewer` and the reviewer `x` are both `bnt-<short>-x-reviewer`.

`context::register_term` wrote the row with `ON CONFLICT(name) DO UPDATE` and did not look at the owner, so the second
role took the row from the first. Then a wait of one role could stand behind a delivery to the other on the delivery
lock past its bound, a delivery could find the terminal gone, and the two roles fought over the row. Re-registering the
same (job, role) is safe: its wait lock is the same.

## Decision

- `context::register_term` refuses (exit 2, `Code::Usage`) when the `terms` row of the name belongs to another
  (job, role) and that job is not `done` in `jobs.state`. The message names the terminal, the job and the role that
  hold it. The check is in that one function (`refuse_held_name`), so start, reopen, worker, reviewer and `bnt dev bind`
  all get it.
- The same (job, role) registers again as before (reopen, a relaunched worker or reviewer), and the row of a done job
  is overwritten as before (start lets a done job's short be used again).
- Every caller registers inside its ledger write transaction before it starts a terminal, so a refusal rolls the
  transaction back and no terminal is started.
- `bnt worker` and `bnt reviewer` also run the same check (`context::refuse_held_name`, public) right after their
  precheck, before they ask hc about the terminal. Without it, `bnt reviewer --again` (or a reviewer of an earlier
  round) would stop and remove the other role's live terminal before the refusal, and `bnt worker` would report the
  other role's live terminal as "Already awake". The check in `register_term` stays as the last check inside the
  transaction.
- `bnt start` and `bnt reopen` need no early check: start only asks hc whether the name is live (and refuses when it
  is), and reopen stops a terminal only after its transaction, where `register_term` already refused.
- The form of the terminal names does not change.

## Options not chosen

- Make the name form unique (for example a separator that shorts and task names cannot hold). It changes the names of
  running jobs and every place that reads them, for a clash that a refusal already stops.
- Make the delivery lock of a bounded wait a try-lock. It hides the shared lock instead of removing it, and the row
  would still move between the two roles.
- Key the delivery lock by (job, role). Deliveries to one terminal must be one at a time, and two roles in one terminal
  would still fight over the `terms` row.

## Unverified

- No race was reproduced in a test (there is no hook to order the two sides); the tests check that the clashing name
  is refused, starts no terminal, stops no terminal (reviewer) and leaves the row with its owner.
- The early check of `bnt worker` has no test of its own (it only stops a wrong "Already awake"); the reviewer test
  covers the shared function.
- Ledgers that already hold a shared name from before this change are not repaired; the next registration of the
  other role is refused until the holder's job is done.
- A `terms` row whose job is missing from `jobs` is treated as free.
