Superseded by 20261226-rewake-on-repeated-error.md (only when `agent-limited` wakes again and when its mark is dropped; the rest stays)

# Alarms wake the banto once while they stay

Date: 2026-12-04. PR: #92

## Context

The alarms of `bnt status` (`src/alarm.rs`, `alarm::collect`) were seen only by someone who read status: the UI or a
person. A lead on its usage limit, a stuck verify or low free space did not reach the banto until it happened to read
status. The banto's wakes (`src/wake.rs`) had no reason for an alarm.

## Decision

A new wake reason, `WakeReason::Alarm`, wakes the banto once for each alarm kind and subject (job, task and agent)
while the alarm stays, on both paths (the terminal watcher and `bnt sdk tick`).

- `alarm::wake` collects the alarms (`alarm::collect`, with no SDK lost scan of its own) and keeps those that wake
  (`alarm::wakes`). The ones whose kind and subject are not in the meta `alarm_woken` (`names::WOKEN_ALARMS_META`, a
  JSON list of kind, job, task and agent) are due; their lines (`Alarm: <text>`, as in the text status) are the wake
  text.
- `wake::mark` writes the kind and subject into the meta (`alarm::mark_woken`), at the same point as the other reasons:
  the watcher just before its exit 2, the tick only after the host took the input (Posted).
- The agent is the address of the agent the alarm is about (`Alarm::agent`, filled by sdk-lost, agent-blocked and
  agent-limited; not in `status --json`), so the lead and a worker of one job, or a worker and a reviewer of one task,
  are different subjects.
- Each read of `alarm::wake` first drops the marks of alarms that are gone, so the same kind and subject wakes again
  when it comes back. It drops only marks it read before it collected, so a mark another process wrote for an alarm it
  did not see yet stays. The drop is best effort: when its write fails, the next read tries again.
- The watcher gives the alarm only while the banto is not an SDK conversation (as the stale notice and the held PR).
  The tick gives it after the held PR and before the free slot.
- Which kinds wake:
  - wake: `sdk-lost` of a lead, worker or reviewer, `verify-stuck`, `space-low`, `ledger-check`, `agent-blocked`, and
    `agent-limited` of a lead, worker or reviewer. Each needs someone to act, and the banto can tell the user or act.
  - do not wake: `banto-down`, and `sdk-lost` and `agent-limited` of the banto itself (no job): a banto that is down
    or on its usage limit cannot take the wake. `ui-stale`: the screen may just be closed, which is no fault, so it
    would be noise. `answer-wait`: the banto was already woken for the question or final, and the ask rewake
    (`askrelay::rewake`) covers an answer it does not relay; it mostly waits on the user.
- spec/Wake.qnt models one alarm that may appear `ALARMS` times (`AlarmUp`, `AlarmClear`, `AlarmDrop`), with the
  properties `AlarmWakeOncePerEpisode` (inductive, in `WakeBase`) and `AlarmWokenWithinK` (`WakeAlarm`, bound
  `K_AWAKE = 20`, the same as `K_ASK`). The broken variants `WakeAlarmNoMark` (no mark) and `WakeAlarmNoTick` (the
  tick never gives the alarm) break them.

## Options not chosen

- Mark with the alarm's `since` in the key, so a new occurrence is a new key with no drop. `since` is not the start of
  every alarm (`ledger-check` gives the time of the last check, so it would wake once a day; `space-low` has none).
- Drop a mark where each alarm clears (the hook that clears agent-limited, the verify end, ...): one place per kind,
  easy to miss when a kind is added. One drop in the read of the wake check covers every kind.
- Wake for every kind: `ui-stale` and `answer-wait` would be noise, and the banto's own alarms cannot reach it.

## Unverified

- An alarm that goes away and comes back with no read of the wake check between (for example while the banto works
  and its watcher does not run) keeps its mark, so it does not wake again. The model has the same rule (`AlarmDrop`
  runs only while a wake check runs) and leaves this case as one episode.
- The cost of `alarm::collect` on every read of the watcher (it runs on each ledger change and each timed re-read)
  was measured only by `scripts/latency` (L4).
