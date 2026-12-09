# A backlog hold is released and wakes the banto when its after: job ends without success

Date: 2026-12-09. PR: #<n>

## Context

A backlog hold with `after:<job|q<ID>>` (docs/decisions/20261209-backlog-hold-wake.md) used the queue's rule for
after: names: a name counts only when its job is done with success. A job done with failure or abort, or a `q<ID>`
that was cancelled, stayed "waiting" forever, so the hold was never released and the banto was never woken. The item
sat in the backlog until someone read `bnt backlog list` by chance. For the queue that rule is right (a queued start
must not run after its prerequisite failed), but a backlog hold only asks the banto to look again; the banto can do
that with any outcome.

## Decision

- `queue::check_spec` takes an `AfterRule`: `Success` for the queue's holds (as before) and `Ended` for the backlog's.
  An after: name has a typed state: done with success, ended without success (done with failure or abort, or a
  cancelled `q<ID>`, with the word shown), not yet, or missing. `HoldCheck` keeps the ended names in their own list
  (`ended`), and `HoldCheck::released` decides with the rule in one place. With `Success` an ended name still waits
  and shows as before (`after waiting for: <job> (done, failure)`); with `Ended` it counts as met.
- A backlog hold whose after: jobs all ended, with any outcome, and whose until: time came is released once and the
  banto is woken once, as before. A held, waiting or active job still keeps the hold.
- The release event data adds `ended` (the names that ended without success, with their outcome) next to `jobs`.
  No SCHEMA change.
- The wake text says how each after: job ended (`<job> (done, success)`, `<job> (done, failure)`,
  `q<ID> (cancelled)`), and its next step adds "hold it again" to start and drop, so the banto decides with the
  outcome.
- `spec/Wake.qnt`: the after: job's end is a step (`BJobEnd`, success or failure); `BRelease` follows it with any
  outcome, and the reads of the wake check write a release that is due first. New property
  `BacklogEndedWokenWithinK` (K_BACK = 24 in WakeBacklog: the SDK tick gives the backlog last, after the banto's other
  turns); the broken variant `WakeBacklogSuccessOnly` (release only on success) breaks it.

## Options not chosen

- (a) An alarm in `bnt status` for a backlog hold whose after: job failed: it needs a new alarm kind and repeats while
  the hold stays, and the banto has to act on the item anyway.
- (b) Keep waiting only for success: that is the hole this fixes (the item never wakes).
- (c) Change `job_state` for the queue too: a queued start must not run after its prerequisite failed.

## Unverified

- A job whose state is done with no result stored is still read as not yet (as before); no such row was seen.
