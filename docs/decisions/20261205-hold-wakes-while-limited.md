# Hold the banto's ask and free-slot wakes while it is limited

Date: 2026-12-05. PR: #<n>

## Context

`docs/decisions/20261204-hold-delivery-while-limited.md` made delivery hold the messages to an agent with the
usage-limit mark (`alarm::is_limited`). Its Unverified named what it did not hold: the banto's ask wakes
(`deliver::wake_asks`, from `bnt ask answer` and from the idle of the SDK host, `sdk::after_idle`) and its free-slot
wake (`sdk::queue_wake`, from `sdk::after_idle` and `bnt sdk tick`). After a StopFailure the SDK host reports idle, so
these paths passed their text to a banto that is stopped on its limit. That starts a turn of the limited agent by
`bnt`, which `docs/decisions/20261204-remaining-today-lines.md` (Limit resume, option A) leaves to Claude Code's own
continue or to a person.

## Decision

- `deliver::wake_asks` and `sdk::queue_wake` read the banto's mark with `alarm::is_limited(conn, &Role::Banto, None)`
  once they know there is something to wake for, and return `Delivery::Limited { term }` without posting to the host.
  `wake_asks` is the one place for both callers of the ask wake (`deliver::wake_ask` and `sdk::after_idle`), and
  `queue_wake` for both callers of the free-slot wake. The ask stays un-woken (no `woke_at` / `woke_session`) and the
  queue pair is not marked (`wake::mark` is not called), so both are still due.
- No new path sends after the mark goes. The banto's next normal turn removes the mark (`hook::limited::clear`, from
  Stop or UserPromptSubmit), and the host reports idle at the end of that turn: `sdk::after_idle` then runs
  `wake_asks` and `queue_wake` as before, and the tick runs `queue_wake` while the host stays idle. `ask::to_wake`
  (once per conversation) and the queue pair's mark keep it to one wake.
- `bnt` still does not start a limited agent; only these wakes are held.
- The SDK host is not changed. It passes an input from its own queue as soon as a turn ends (`prompts()` in
  `sdk-host/src/host.ts` waits only for idle), also after a turn that ended on the limit. `bnt` posts only to an idle
  host (`sdk::pass_text` returns `Working` while the ledger says working), so what is in that queue at the end of the
  failed turn is an input someone else posted while the turn ran (a person in the UI) or an input that raced the start
  of the turn. Holding it would need the host to learn the limit from the result message and to wait for a sign from
  `bnt` that the limit is over: not a small change.
- `spec/Wake.qnt`: the variable `lmark` (the banto's mark), set by `BantoLimit` and cleared by `BantoStop` and
  `BantoTurn`. A limited SDK banto's host is idle (`sdkIdle`); `Answer`, `SdkAskWake` and the free slot of `SdkTick`
  are not enabled while the mark is there. New properties: `NoWakeWhileLimited` (safety, in `Ind`) and
  `HeldWakeSentAfterLimit` (the run does not stop with an ask wake or a free slot due to an idle SDK banto). New
  instance `WakeLimitedFree`; broken variants `WakeWakeWhileLimited` (the code before this record) and
  `WakeLimitMarkStays` (the mark is never cleared). No bound K changes.
- `spec/Mail.qnt` does not change: it already holds the messages to a limited recipient; this change holds only the
  banto's ask and free-slot wakes, which Wake models.

## Options not chosen

- Check in `sdk::pass_text` (every text to the host): it would also hold the tick's other reasons, the start text
  and the carried words. Those are not in the scope of this change, and the start text must pass the hold.
- Check in `sdk::pass_asks`: `deliver::wake_asks` is its only caller and already takes the deliveries lock there; one
  place either way. `wake_asks` is where the other early returns (`Gone`, `Busy`) are.
- Send the held wakes from `hook::limited::clear`: a second sending path, while the idle at the end of the same turn
  already sends them.

## Unverified

- The tick's other wakes (the rewake of an unrelayed answer, the stale notice, the held PR, the alarms; `sdk::tick_wake`)
  do not read the mark, so a limited SDK banto can still get them. The model gives them only to an idle banto and says
  so.
- The SDK host's queued input after a StopFailure (above) is passed to the limited agent by the host. Not changed here.
- Whether Claude Code's automatic continue after a usage limit runs UserPromptSubmit (as in the record of #86). If it
  does not, the mark goes at the Stop of that turn, and the idle after it sends the held wakes.
