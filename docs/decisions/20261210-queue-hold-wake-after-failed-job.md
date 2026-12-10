# A queue hold whose after: job ends without success stays held and wakes the banto once

Date: 2026-12-10. PR: #<n>

## Context

A queue item held with `bnt queue hold <ID> --reason 'after:<job|q<ID>>'` (or queued with `bnt queue add --after`) is
released only when every after: job is done with success (`queue::AfterRule::Success`,
docs/decisions/20261209-backlog-wake-after-failed-job.md). That rule is right: a queued start must not run after its
prerequisite failed. But when the after: job ended without success (done with failure or abort, or a cancelled `q<ID>`),
the item waited forever and nobody was told; it happened for real. The backlog hold already wakes the banto once when
its after: job ends with any outcome (docs/decisions/20261209-backlog-hold-wake.md).

## Decision

- The queue keeps `AfterRule::Success`: such an item stays held, is not started and is not offered as startable.
- `HoldCheck::after_failed`: every after: name ended, at least one without success, none pending or missing, and the
  after: list is readable. The until: time and another condition after `／` are not read: the hold can never be
  released by itself, whatever they say.
- A new wake reason `WakeReason::QueueEnded` (`queue::end_wake`) for such held items not woken for yet. The text names
  each item (`q<ID>` and its title), its hold reason and how each after: job ended (`<job> (done, success)`,
  `<job> (done, failure)`, `q<ID> (cancelled)`), and the next step: release it with `bnt queue unhold`, hold it again
  with `bnt queue unhold` and `bnt queue hold --reason`, or cancel it with `bnt queue cancel`.
- The mark is one event per hold, ev=`queue-hold-ended-woken` (`names::QUEUE_HOLD_ENDED_WOKEN_EVENT`), data
  `{id, hold}`, where hold is the seq of the item's last op=hold event. The key is the hold's seq, as in the backlog:
  the queue row has no hold column, the hold is an event, and its seq is stable and new for each hold, so holding the
  item again (unhold, then hold) re-arms the wake. `queue::mark_end_woken` reads the holds again inside its write
  transaction (as `backlog::mark_woken`), so the watcher and the SDK tick never mark one hold twice; the watcher also
  checks again inside the write that the banto is still a terminal one. No release event: nothing is released. No
  SCHEMA change.
- The triggers are the ones the backlog hold uses: the terminal watcher (`wake::due` with `Surface::Terminal`, only while
  the banto is not an SDK conversation) and the SDK tick (`Surface::Sdk`, right after the backlog hold in the tick's
  order). No new timer.
- `spec/Wake.qnt`: the queued item and its one after: job (`QHold`, `QUnhold`, `QJobEnd`, `QStart`) and the reason
  `qend`. New properties `QueueEndWakeOncePerHold`, `QueueEndNeverStarts` (in `Safety`) and `QueueEndWokenWithinK`
  (in `Bounded`). The new bound `K_QEND` is 24 in `WakeQueueEnd`, the same as `K_BACK` (the tick gives this reason after
  every other reason but the free slot; 12 was too small in the explicit search). No existing K changed. Broken
  variants: `WakeQueueEndNoWake` (the code before this record), `WakeQueueEndNoMark` and `WakeQueueEndStartAny`.

## Options not chosen

- (a) Release the queue hold on any end (`AfterRule::Ended`, as the backlog): a queued start would run after its
  prerequisite failed.
- (b) An alarm in `bnt status`: it needs a new alarm kind and repeats while the hold stays; the banto must act on the
  item anyway, and a wake tells it once.
- (c) Key the mark by the queue ID only (as `queue-after-released`): a new hold of the same item would never wake again.

## Unverified

- The watcher's death between its mark and its exit 2 is modeled only for the backlog hold; for the queue hold the
  model writes the mark and gives the wake in one step, as for the alarm.
- Several items woken for at once are given in one text; tested with one item.
