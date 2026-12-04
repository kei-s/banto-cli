# Hold the banto's tick wakes while it is limited

Date: 2026-12-05. PR: #94

## Context

`docs/decisions/20261205-hold-wakes-while-limited.md` made the banto's ask wakes and free-slot wake wait while the
banto has the usage-limit mark (`alarm::is_limited`). Its Unverified named the wakes it did not hold: the other
reasons of `bnt sdk tick` (`sdk::tick_wake`: the rewake of an answer the banto did not relay, the stale notice, the
held jobs' PRs and the alarms; `wake::due` with `wake::Surface::Sdk`). The SDK host reports idle after a turn that
ended on the limit and runs the tick while idle, so these reasons were still passed to a limited banto. That starts a
turn of the limited agent by `bnt`, which `docs/decisions/20261204-remaining-today-lines.md` (Limit resume, option A)
leaves to Claude Code's own continue or to a person.

## Decision

- `sdk::tick_wake` reads the banto's mark with `alarm::is_limited(conn, &Role::Banto, None)` once it has a reason that
  is due (after `wake::again` inside the delivery lock), and returns `Delivery::Limited { term }` without posting to
  the host. This is the one place for every reason the tick gives. The reason is not marked (`wake::mark` is not
  called), so it is still due. An idle tick with nothing due reads no mark and still prints `No wake`.
- Because `tick_wake` returns a delivery, `bnt sdk tick` does not go on to `sdk::queue_wake` in that tick; that one
  would also return `Limited`.
- No new path sends after the mark goes. The banto's next normal turn removes the mark (`hook::limited::clear`), and
  the next tick gives the held reason through the same path; its mark after `Posted` keeps it to one wake.
- `bnt` still does not start a limited agent; only the wakes are held.
- `spec/Wake.qnt`: the tick runs while the SDK host is idle (`tickOn` is `sdkIdle`, also for a banto stopped on its
  limit), and no reason of `SdkTick` is enabled while the mark is there (`tickHolds`). Any wake the tick posts while the
  mark is there counts for `NoWakeWhileLimited`. `HeldWakeSentAfterLimit` now covers every reason the SDK path gives
  besides the unread messages (rewake, stale, held PR, alarm, free slot). The alarm mark's drop (`AlarmDrop`) may run
  at the tick of a limited banto too, as `wake::due` runs before the mark is read. New const `TICK_WHILE_LIMITED`
  (the tick before this record), new instance `WakeLimitedTick` (stale notice, rewake and alarm with a limit), broken
  variants `WakeTickWhileLimited` (breaks `NoWakeWhileLimited`) and `WakeTickLimitMarkStays` (the mark is never
  cleared; breaks `HeldWakeSentAfterLimit`). No bound K changes.

## Options not chosen

- Read the mark before `wake::due`: an idle tick with nothing due would also read the mark, and the alarm marks of
  alarms that went away would not be dropped while the banto is limited.
- Check in `sdk::pass_text` (every text to the host): it would also hold the start text and the carried words, which
  must pass.
- Have `wake::due` give nothing for `Surface::Sdk` while limited: the tick could not tell "nothing due" from "held",
  and the judgment of what is due would mix with the delivery rule.

## Unverified

- The SDK host's own queue of inputs after a StopFailure (`sdk-host/`) is still passed to the limited agent by the
  host, as the record of #93 says. Not changed here.
- The held PR reader (`heldpr::spawn_read`) still runs at the tick of a limited banto; only its wake is held.
