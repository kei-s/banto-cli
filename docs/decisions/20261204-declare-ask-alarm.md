# Alarm an unrelayed ask on a declaration info

Date: 2026-12-04. PR: (pending)

## Context

`UnrelayedIsAlarmed` in `spec/Wake.qnt` says: an answered ask that waits on a banto that is gone, limited or past its
rewakes is named by an alarm of `bnt status`. The Today instance `WakeTodayNoUnrelayedAlarm` stood for the code that
did not hold it (`docs/decisions/20261203-fix-today-lines.md`). `ask::put` takes a declaration info to the banto as
the ref of an ask (`message::is_declare`). Such a message is not done when the banto reads it.
`alarm::answer_wait` read only questions and finals, and `alarm::banto_down` names only unread messages. So an
answered ask on a declaration info that the banto had read, and did not relay, had no alarm.

## Decision

`alarm::answer_wait` also names a declaration info to the banto that the banto has read, when its answered ask is not
relayed (`askrelay::unrelayed`, the rule `ask::Relayed`) for `[limits] answer_wait_min` or more after the user
answered (`asks.answered_at`). The alarm is the same kind (`answer-wait`) with the job, one per message. It tells the
banto to read the ask with `bnt show a<N>` and to relay it with `bnt post answer <message>`, the same relay as the
Stop check and the rewake. Questions and finals keep their alarm as before; a declaration info is an info, so one
message never gets two.

The time counts from the answer, not from the post: the wait this alarm is about is the relay, and the info itself
may wait for the user for a long time before the ask is answered.

In `spec/Wake.qnt` the Today instance becomes the broken variant `WakeNoUnrelayedAlarmUntimed` (the body and bounds
do not change), and its line in `spec/expect.txt` moves to the broken variants with `invariant:UnrelayedIsAlarmed`.
The comment of the flag `NO_UNRELAYED_ALARM` now describes the code before this record.

## Options not chosen

- A new alarm kind for unrelayed asks. Not chosen: the owner's action is the same (read and answer a message the job
  waits on), and one kind keeps the UI and its filters as they are.
- Name every unrelayed ask, also on questions and finals. Not chosen: a question or final that is not answered already
  has its alarm, so it would ring twice for one message.
- Count from the post of the info. Not chosen: an info the user answered just now would ring at once if it was
  posted long ago.

## Unverified

- `bnt ask --ref <declaration info>` passes the check of `ask::put` that the message can be answered, but then stops
  with exit 2 ("message N has no decisions"): the questions of a `--ref` ask come from the decisions of the message,
  and `post info` stores none. So no command makes such an ask today; the test writes the asks row by hand. Whether
  `--ref` should build an ask from a declaration info (and from what) is not decided here.
- No real banto was gone or limited for 4 hours with such an ask.
