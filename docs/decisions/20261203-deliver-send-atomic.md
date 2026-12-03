# A delivery shares the wait lock from its look until its push ends

Date: 2026-12-03. PR: (this PR)

## Context

Two Today variants of the Mail model ([20261201-spec-gap-today.md](20261201-spec-gap-today.md)) said what the code did
that the design does not:

- `MailTodaySendGap` (`NoSendWhileWaiting`): `deliver_inner` looked at the recipient's wait lock
  (`wait::waiting_for_message`, a try of the flock that lets it go at once), then called hc get and hc send in later
  steps. A `bnt wait` that began between the look and the send got the message too, while the send pushed it: the
  recipient was woken twice.
- `MailTodaySdkIgnoresWait` (`NoPushWhileWaiting`): a delivery to an Agent SDK host did not look at the wait lock at
  all (`waiting` needed `conv.is_none()`), so it posted the input while the recipient's wait waited.

## Decision

The look at the wait lock and the push are covered by one lock: the wait lock itself.

- A delivery looks at the wait lock of (job, recipient) by taking a shared flock on it (`wait::share_wait_lock`). When
  a wait holds the lock (an exclusive flock), the try fails and the delivery records `waiting` and leaves the messages
  to the wait, as before. Otherwise the delivery keeps the shared flock (`wait::SendHold`) inside the delivery lock
  until it ends. The look and the hold are one flock call, so there is no gap.
- The same look runs before both paths, the terminal one and the SDK one. A delivery to an SDK host whose recipient's
  wait waits now records `Delivery::Waiting` and posts nothing; the wait returns with the messages. A banto has no
  wait for messages (its `bnt wait` has no job), so a delivery to the banto does not look.
- A wait for messages begins with `wait::begin_wait`: it tries the exclusive flock. When that fails, it tries a shared
  one: if that fails too, another wait holds the lock and this wait goes on without it, as before. If the shared one
  is taken, no wait holds the lock, so a delivery shares it: the wait tries to turn its share into the lock, and if a
  delivery still shares it, the wait returns at once with `Came::Sending` (exit 16, "a delivery is sending your
  unread messages to this terminal now"). It does not wait for that push to end, and does not take the message that
  the push brings.
- `wait::waiting_for_message` (the Stop hook, tests) reads "a wait holds it" with a shared try, so a delivery's share
  is not read as a wait.
- The send lock of [20261202-timed-out-wait-delivery-lock.md](20261202-timed-out-wait-delivery-lock.md)
  (`wait::send_lock`, `wait::sending`, `locks/send-<job>-<recipient>`) is removed. While a wait holds its lock, no
  delivery to that (job, recipient) shares it, so none pushes; a wait at its limit takes the delivery lock again
  (blocking), and only short holders hold it then (a delivery that records `waiting`, and the others listed in that
  record). The test of that record (`lead_wait_at_its_limit_does_not_wait_for_a_send_in_progress`) passes unchanged:
  its wait now returns at its start.

spec/Mail.qnt: `SEND_GAP` and `SDK_IGNORES_WAIT` stay; their instances are renamed `MailSendGap` and
`MailSdkIgnoresWait` and move to the broken variants in spec/expect.txt. `WaitStart` is not enabled while a delivery
that pushes holds its locks (`sending`): the return of `Came::Sending` changes no variable, so it is left out.
`WaitTimeout` needs `not(sending)` (it takes the delivery lock) and lost its "send" return, and `take` lost the "send"
kind. `WAIT_ON_SEND` (`MailWaitOnSend`, property `NoWaitOnSend`) now puts in a wait that, at its start, waits for a
delivery that pushes (phase `blocked`, then `WaitUnblock` to `loop`), the option not chosen below; the old form (a wait
at its limit meets a push) cannot happen in the fixed model. The run `waitAtLimitDoesNotWaitOnSendTest` became
`waitStartsAfterSendTest`. No K changed.

Tests: tests/sdk.rs `sdk_lead_waiting_in_wait_gets_no_input_and_the_wait_returns_the_message` (an SDK lead in
`bnt wait`: no POST /input, deliveries result `waiting`, the wait prints the body) and tests/worker.rs
`lead_wait_begun_during_a_send_does_not_return_the_sent_message` (a wait begun while the fake hc's send is held by
the file `hc-send-hold`: exit 16 without the message, and one hc send). Both fail with the code before this change.

`scripts/latency` (20 runs each, debug build, the same machine and load), before and after:

- before: L1 median 687 ms, p90 701; L2 median 695, p90 706; L4 median 2685, p90 2698
- after: L1 median 706 ms, p90 730; L2 median 704, p90 730; L4 median 2695, p90 2739 (within 3% of before; the
  messages of L1 and L2 still go to the wait, and the look is one flock call as before)

## Options not chosen

- The wait takes the delivery lock (blocking) before it begins: a wait that begins during a push waits up to the length
  of an hc send (about 75 seconds), the waiting that 20261202 removed at the limit; and the push still lands before
  the wait begins, so the wait returns the pushed message too. This is the broken variant `WAIT_ON_SEND`.
- The delivery takes the send lock before its look: a wait at its limit that sees the send lock cannot tell a delivery
  that pushes from one that will see the wait lock and record `waiting` (rejected in 20261202 too).
- The delivery takes the wait lock exclusively: a wait that finds it held cannot tell a delivery from another wait,
  and would go on without the lock while the push runs.
- A wait that finds a delivery sharing the lock waits without looking until it ends: it adds waiting and still returns
  the pushed message.

## Unverified

- The shared try of `waiting_for_message` (the Stop hook) holds a share for an instant; a wait that begins in that
  instant returns `Came::Sending` with no delivery running. No test opens that instant.
- Turning a share into the lock (`flock` from shared to exclusive) lets the share go first on Linux and macOS; a wait
  that loses the race returns `Came::Sending`. Tested on macOS only.
- Other holders of the delivery lock (`sdk::relaunch_if_requested`, the banto's wakes) are as before.
