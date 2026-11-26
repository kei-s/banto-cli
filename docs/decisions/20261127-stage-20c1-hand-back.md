# A message left unread past the Stop block goes back to delivery

Date: 2026-11-27. PR: none (stage 20c1 of the staged build, committed to main)

## Context

The Stop hook of a lead, a worker or a reviewer blocks the end of a turn while a message to it is unread
(`hook::stop`). Claude Code then runs one more turn with `stop_hook_active`, and Stop lets that turn end when no
message is newer than the ones of the block (`active && max <= last`), so that an agent that does not read is not
kept in a loop. A message that delivery had sent before (an hc send, an SDK input, or a wait that took it) was then
left unread and "delivered" for good: it has a `sent` row, so it is not in `deliver::undelivered`, the watcher does
not redeliver it, the stale notice (`watched_undelivered`) does not name it, and a delivery skips it at its reread.
Nobody brought it to the agent again.

The review of the Quint model of stage 20c1 found it: with the continued turn as a step of the model
(`AgentStopAgain`), `SentMeansSomeoneWillRead` breaks in four steps (post, delivery to an idle recipient, the turn
ending past the block). The test `stop_passing_unread_in_the_continued_turn_hands_it_back_to_redelivery`
(tests/hooks.rs) makes it happen with `bnt`: after the two Stops, `bnt hook redeliver` of the message sends nothing.

## Decision

1. When Stop lets a continued turn end with unread messages, it hands the delivered ones back
   (`deliver::hand_back`): each gets a deliveries row with the new word `returned` (`Attempt::Returned`).
2. "Delivered" is a `sent` row with no `returned` row after it (`message::delivered_sql`, by `rowid`). `was_sent`
   and `not_sent_sql` (the undelivered list, the stale notice, the banto's wakers, the wait's record) read only that
   fragment. A message handed back is undelivered again, and is redelivered by time only: `deliver::Pending::at_once`
   says that a message whose last attempt is `returned` waits for `next_due` (1, 2, 5, 10, 20 minutes, then every 20,
   counting its sent and returned attempts) on every path that does not wait for the intervals: the watcher's
   redelivery on hc's idle event (`wake::redeliver` gives `NotYet` instead of `IfIdle`), the redelivery at the end of
   a Stop and of every bound `bnt` call, and an SDK host's idle (`sdk::after_idle`). Without this, the idle event that
   follows the end of the turn sent it at once, and an agent that does not read was woken at the speed of its turns
   (the second review of stage 20c1). The watcher's timed redelivery sends it when the interval has passed.
3. The stale notice names such a message once: `mark_stale_woken` keeps the marks of the messages that are still
   unread (it kept only the undelivered ones, so a message that was delivered when another notice was written lost
   its mark and was named again after the hand back).
4. The write is best-effort like the Stop mark next to it: Stop must not wait for the ledger. If it fails, the message
   stays as before the fix.
5. The Quint model has the continued turn (`AgentStopAgain`, counted with the turns of `MISS`) in the fixed form; the
   variant `NO_HAND_BACK` (the form before the fix) breaks `SentMeansSomeoneWillRead` (`MailNoHandBack` in
   spec/expect.txt). `DeliveredOnce` is now "at most once, and once more after each hand back".

Why nothing is delivered twice and nothing is lost:

- Only Stop writes `returned`, and only for a message that is unread at that moment and delivered. A read message is
  not undelivered, whatever its rows, so a read after the hand back ends it.
- Each hand back allows one more push, after the agent ended a turn without reading the earlier one; a redelivery
  still takes the recipient's delivery lock and reads again, so two redeliveries do not both send.
- A lead's wait that took the message and has not printed it yet (the Stop of a background wait's agent can come
  in that window) may get it handed back; the wait still prints it, and a redelivery that comes before the lead marks
  it read sends one more wake for it. The model allows this (one more push per hand back) and it is the rare case.
- Messages to the banto are not handed back: the banto's Stop is another path (`banto_stop`), and its wake marks are
  the `sent` rows the watcher and the SDK host write.

Wait times of the first form (`scripts/latency`, debug build, 20 runs each, one after another on one machine):

| | before | after | before, again |
|---|---|---|---|
| L1 median / 90th percentile | 692 / 709 ms | 694 / 707 ms | 691 / 721 ms |
| L2 median / 90th percentile | 680 / 709 ms | 680 / 709 ms | 690 / 710 ms |
| L4 median / 90th percentile | 2681 / 2712 ms | 2686 / 2703 ms | 2688 / 2704 ms |
| load average (1 min, start -> end) | 7.8 -> 3.7 | 8.8 -> 8.8 | 8.8 -> 27.2 |

The medians after are within 1% of both runs before. The change adds no step to the paths L1, L2 and L4 measure; it
only adds a way back for a message that waited for nobody.

Wait times of the timed form (the same way; before is the first form):

| | before | after | before, again |
|---|---|---|---|
| L1 median / 90th percentile | 691 / 718 ms | 703 / 723 ms | 692 / 716 ms |
| L2 median / 90th percentile | 688 / 720 ms | 687 / 716 ms | 691 / 719 ms |
| L4 median / 90th percentile | 2685 / 2716 ms | 2711 / 2720 ms | 2708 / 2722 ms |
| load average (1 min, start -> end) | 4.0 -> 1.7 | 1.7 -> 1.7 | 1.7 -> 1.8 |

L1 after is 2% above both runs before and L4 within them (the guide is 10% for the median); these paths read no
handed back message, so the only new work on them is reading the minute of the watcher in Stop.

## Options not chosen

- Block again in the continued turn: Claude Code would keep the agent in a loop of blocks while it does not read.
- Delete the `sent` row: the ledger would lose that the message was delivered once.
- Spawn a redelivery from the Stop at once, or let the idle event send it at once (the first form of this fix): an
  agent that does not read would get a new wake at the speed of its turns. The intervals bound it instead.
- At most one hand back per message, then only the stale notice: a message would stay unread after a second ignored
  wake until the banto acts; the intervals keep trying, more and more rarely.
- Change the Stop's mark (`last`) instead: it would block once more, which is the loop above.

## Unverified

- A run with a real Claude Code that ignores a block: the test drives `bnt hook stop` with `stop_hook_active` as Claude
  Code sends it.
- The SDK host's own Stop path with a kept input: the model treats it like the terminal's.
