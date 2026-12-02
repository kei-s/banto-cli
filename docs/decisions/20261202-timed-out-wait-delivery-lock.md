# A wait at its limit does not wait for a delivery that is sending

Date: 2026-12-02. PR: #15

## Context

This is the remaining item of stage 20b5, fault 18 ([20261126-stage-20b5-term-conv-step.md](20261126-stage-20b5-term-conv-step.md)).
The fix of fault 18 made a lead's wait at its limit read the unread messages once more inside the recipient's delivery
lock (`deliver::deliver_lock`, which blocks), and let the wait lock go only after that read. It gives two guarantees:

1. A delivery that saw the wait lock held (it records `waiting` and leaves the message to the wait) is always followed
   by a read by the wait.
2. A message is never both hc sent and returned by the wait.

But a delivery that took the delivery lock before the wait took its wait lock saw no wait, so it hc sends while it
holds the delivery lock. An hc send can take long (up to about 75 seconds). A wait that reached its limit meanwhile
blocked on the delivery lock until that send ended, so a lead's `bnt wait --timeout` could end far past its limit.

## Decision

A delivery that may push (it saw no wait lock, or the recipient is an Agent SDK host) takes a send lock right after it
looks at the wait lock, inside the delivery lock, and holds it until it ends (`wait::send_lock`, the file
`locks/send-<job>-<recipient>`, named like the wait lock; dropping it removes the file, then the lock goes). A delivery
that saw the wait lock held does not take it.

At its limit the wait tries the delivery lock (`deliver::try_deliver_lock`):

- free: as before, it reads once more inside it and then lets the wait lock go;
- held, and the send lock of (job, recipient) held (`wait::sending`): it lets the wait lock go and returns with nothing
  (exit 16) at once, without the read;
- held, and no send lock: it blocks on the delivery lock as before. That holder saw the wait lock held (it records
  `waiting` and ends at once), has not looked yet (it will see the wait lock and record `waiting`), or is another short
  holder.

Why the guarantees still hold when the wait returns without the read: the holder of the send lock saw the wait lock
free. The wait has held its wait lock from its start until now, so that holder looked before the wait began, and it has
held the delivery lock since then. Any delivery that leaves a message to this wait must take the delivery lock while
the wait lock is held, so there is none: guarantee 1 holds with no read. The wait returns nothing, so it returns
nothing that the holder sends: guarantee 2 holds. Messages posted meanwhile find the delivery lock held (Busy) and stay
unread; the holder's push makes the recipient read them, as Busy means elsewhere.

There is a gap between the look at the wait lock and taking the send lock. A wait at its limit that comes in that gap
sees no send lock and blocks on the delivery lock as before this change: safe, only slow. The gap opens before the wait
took its wait lock and closes right after, while the limit is at least a poll later, so the wait meets it only when
the delivery stops in it for the whole wait.

spec/Mail.qnt: a delivery that pushes keeps the delivery lock (`sending`) until a new step `DeliverEnd`; deliveries
meanwhile do nothing (Busy). `DeliverEnd` does not count on the clocks of the bounded properties: it ends the
delivery step before it, which was one step before, so the bounds keep their meaning (counted, the extra steps broke
`K_WAIT = 14` in MailWorkerWait, before #9 lowered it to 11). `WaitTimeout` returns with nothing while `sending`
holds (`take` with "send"). That return leaves out the unread messages, which the clause of `WaitReturnsOnMail` added
in #9 (a wait never returns while it leaves out an unread message) would count: the "send" return does not count
there, because the push that holds the lock makes the recipient read them (`UnreadReadWithinK` still bounds that). A
new property 12 `NoWaitOnSend` (a wait at its limit never waits for a delivery that pushes) is part of `Safety`, and
the broken variant `WAIT_ON_SEND` (instance `MailWaitOnSend`, the code before this change: the wait goes to `blocked`
and reads in `WaitUnblock` once the lock is free) breaks it. A split send of `SEND_GAP` (the Today variant of #9) also
keeps `sending` after its `DeliverSend`. No K bound changed.

Test: tests/worker.rs `lead_wait_at_its_limit_does_not_wait_for_a_send_in_progress`, with a fake hc whose send holds
until the file `hc-send-hold` goes (tests/common/fake-hc.sh). It fails before this change (the wait does not end while
the send is held). The doors `BANTO_DEV_WAIT_TIMEOUT_HOLD` and `BANTO_DEV_WAIT_REREAD_HOLD` keep their meaning, and
their tests pass unchanged.

## Options not chosen

- A mark in the delivery lock file (one byte or the holder's pid) instead of a second lock: a holder that dies while
  sending leaves the mark, and the next holder may be one that records `waiting` before it clears it, so the wait could
  skip the read it owes (guarantee 1).
- Taking the send lock before the look at the wait lock, and letting it go when the wait lock is held: a wait that sees
  the send lock cannot tell a sending holder from one that is about to see the wait lock and record `waiting`.
- A send lock per terminal (next to the delivery lock): a delivery to another (job, recipient) on the same terminal
  would not have looked at this wait's lock, so its send lock says nothing about this wait. It would also need the
  lock cleanup of `bnt` job cleanup (src/workers.rs) to know one more file.
- At its limit, return with nothing whenever the delivery lock is held: a delivery that recorded `waiting` would be
  followed by no read of the wait (guarantee 1 breaks; the message waits for a redelivery, up to a minute).
- A delivery that waits for the wait lock instead of trying it (already rejected in stage 20b5): a post would wait as
  long as a lead's wait.

## Unverified

- The gap between the look at the wait lock and the send lock is not tested (no door opens it); the model leaves it
  out, and the code falls back to the old blocking read there.
- The SDK path (`sdk::deliver` under the delivery lock) takes the send lock too, but no test runs a lead's wait at its
  limit against a slow SDK input.
- Other holders of the delivery lock (`sdk::relaunch_if_requested`, the banto's wakes) do not take the send lock; a
  wait at its limit still blocks on them, as before.

`scripts/latency` (20 runs each, debug build), before and after:

- before: L1 median 687 ms, p90 702; L2 median 685, p90 697; L4 median 2678, p90 2685
- after: L1 median 679 ms, p90 690; L2 median 682, p90 692; L4 median 2680, p90 2691 (within 1% of before)
