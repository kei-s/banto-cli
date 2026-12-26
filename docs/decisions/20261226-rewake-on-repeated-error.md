# The banto is woken again for each new failed turn, with a cap

Date: 2026-12-26. PR: #<n>

## Context

`20261204-wake-banto-on-alarm.md` wakes the banto once for each alarm kind and subject while the alarm stays. Its mark
names only the agent. Since `20261225-hold-only-usage-limit.md` a message ("go on") is the retry after an API error. When
the turn after it fails again before the next wake check sees the alarm gone, the old mark is still there, so nobody
tells the banto that the retry failed.

## Decision

- Only `agent-limited`: its mark also names the failed turn (`failed_at`, the time StopFailure wrote). A failure with
  another time is a new one and wakes the banto again, whether or not a wake check ran between. The same failure never
  wakes twice. This holds for every error, `rate_limit` too. What holds messages does not change.
- A cap for one agent (kind, job, task, agent): at most 3 wakes in any 30 minutes (`limits::FAILED_TURN_WAKES_MAX`,
  `limits::FAILED_TURN_WAKE_WINDOW_MS`; no config key). The first three wake at once. The numbers are a judgment, not
  measured. The window rolls, so the cap bounds the rate and never silences an agent for good.
- The entries of the meta `alarm_woken` get two optional fields, `failed_at` and `woken_at` (the time of the wake), only
  for `agent-limited`. The entries whose `woken_at` is in the window are the count, so there is no second counter. An
  entry stays while its wake is in the window, also when the alarm is gone (else a "go on" would free every place), and
  while its failure stands, also after the window (else the same failure would wake twice).
- A failure over the cap gets no mark. It is due at the first wake check after a place is free, if the agent is still
  stopped on it. The watcher's timed re-read and `bnt sdk tick` both look every minute (`hook::tick_ms`), so no timer
  was added.
- The wake that takes the last place says that the next failure of this agent is not told for up to 30 minutes. The
  texts of `status` do not change.
- An entry that an older `bnt` wrote has neither field. It is still read: the other kinds stay woken for, and a standing
  `agent-limited` wakes once more.
- `spec/Wake.qnt`: `ALARM_CAP` (0 for the other kinds), a new failure while the last one stands (`AlarmUp`) and the place
  that time frees (`AlarmFree`). `WakeFail` (cap 3, five failures) passes `AlarmWakeOncePerEpisode` (once per failure),
  `AlarmWakesWithinCap` and `AlarmWokenWithinK` with the same `K_AWAKE = 20`. The broken variants are `WakeFailNoTime`
  (the code before this change), `WakeFailNoCap`, `WakeFailDropCount` (the count goes with the mark) and
  `WakeFailDropStanding` (the mark goes with the window while its failure stands).

## Options not chosen

- `since` in the key of every kind: `ledger-check` and `space-low` have no stable start (`20261204-wake-banto-on-alarm.md`).
- Remove the mark in the hook that clears the failed turn (`hook::limited::clear`): the count for the cap would go too.
- No cap, or a cap per failure streak: a long overload fails every retry, and a streak has no clear end.
- A wait that grows with each failure: it delays the first wakes, or needs more state than the list of wakes.

## Unverified

- Whether 3 in 30 minutes fits a real overload.
- `WakeFail` has one ask with one rewake and one turn that does not relay it (`WakeAlarm` has three and two). With
  those, the wait for a wake was over 20 steps in the model: the tick gives the rewakes first, and more messages and
  failures come meanwhile.
- The model has one agent. That agents do not share a place is checked by a test only.
