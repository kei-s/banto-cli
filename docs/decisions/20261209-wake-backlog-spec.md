# The pass lines of Wake check the safety properties too

Date: 2026-12-09. PR: #154

## Context

`scripts/spec-verify` checked a `*Base` instance with the inductive invariant (`Safety` through `Ind`) and every
other `pass` line with `--invariant=Bounded` only. The two backlog properties, `BacklogWakeOncePerHold` and
`BacklogWakeOnlyReleased`, are in `Safety`, so the line `Wake WakeBacklog pass` did not check them: they were checked
only in `WakeBase`, where the backlog part is small. A model review found this, and a second hole: an unheld hold
(`bstate` "off") had no path to a wake at all, so the "never after an unhold" half of `BacklogWakeOnlyReleased` held
only by the shape of the model, and no broken variant showed that the property catches it.

Not every module can simply check `Safety` on every `pass` line: many instances of Mail and Approval are wrappers that
define only `Bounded` (`val Bounded = L::Bounded`), and `MailBgWaitFound` breaks `Safety` on purpose (it shows a state
that the bounded properties must still reach).

## Decision

- A result of `spec/expect.txt` may be `pass:<names>` (names separated by commas): `scripts/spec-verify` checks the
  instance in every reachable state with `Bounded` and `<names>` together (`--invariant=Bounded,<names>`). `pass`
  still means `Bounded` only, so the lines of the other modules do not change.
- Every non-Base `pass` line of Wake is `pass:Safety`. So `WakeBacklog` checks `BacklogWakeOncePerHold` and
  `BacklogWakeOnlyReleased` in every reachable state, and the other Wake instances check the rest of `Safety` in
  their part of the model too.
- `spec/Wake.qnt`: new broken const `BACKLOG_AFTER_UNHOLD` (an unheld hold is still due) and the broken variant
  `WakeBacklogAfterUnhold`, whose line is `invariant:BacklogWakeOnlyReleased`. Every other instance sets the const to
  false. The code does not change.

## Options not chosen

- (a) Check `Safety` and `Bounded` on every non-Base `pass` line of every module: it needs a `Safety` in each wrapper
  instance of Mail and Approval, and `MailBgWaitFound` would need its own form anyway; it also makes the long Mail
  jobs of `spec.yml` longer. A module can move to `pass:Safety` line by line later.
- (b) Add the backlog properties to `Bounded`: they are safety properties, and the same hole would stay for the
  other parts of `Safety`.
- (c) A separate `invariant:` line that checks a property on a pass instance: one more search of the same states for
  each property.

## Unverified

- The time of the Wake job of `spec.yml` on GitHub with the new checks (by hand, on a developer machine, see the PR).

## The backlog wake in steps, and the re-read inside the mark

### Context

`spec/Wake.qnt` took "read what is due, write the mark, wake the banto" as one step for the backlog hold (WatchWake,
SdkTick). The code takes them apart: the watcher reads `wake::due`, then writes each reason's mark in its own write,
then exits with 2; the SDK tick reads `wake::again` inside the banto's delivery lock, posts, and writes the mark after
Posted. The watcher's write marked what its read had found, with no read again inside the write. So when the banto
moved from the terminal to the Agent SDK between the watcher's read and its mark, the watcher and the tick could both
wake it for one hold (model review, 1-1), and a hold the user held again in between could get the mark of the old one.

### Decision

- `backlog::mark_woken` reads the holds again inside the write: it marks only a hold that is still the item's hold
  (the same seq), released and not woken for, and returns the wake of the holds it marked. The watcher reads, in the
  same write, that the banto is still not an SDK conversation (`ask::banto_is_sdk`, as `ask_rewake` does), and gives
  the backlog lines only of the holds it marked. Writes are `BEGIN IMMEDIATE`, so this read is serialized with the
  tick's `wake::again` and its mark. `wake::mark` gives false for the backlog when it marked nothing. The tick posts
  before it marks, so it cannot wake only for what it marked; its re-read only keeps it from writing a second mark.
- `spec/Wake.qnt`: the backlog hold's wake is in steps. The watcher: WatchWake reads it (`bw` "read", or "readw" when
  other reasons share the exit 2, which then waits for the backlog's write as in the code), WatchBMark is the write
  with the re-read, WatchBExit is the exit 2, WatchBDie (and a new watcher at BantoStop, the end of the
  conversation at BantoDie, the limit at BantoLimit) is a death between the mark and the exit 2. A death between the
  read and the mark is left out: it loses nothing (the next watcher reads the hold again) and only adds steps. The tick: SdkTick posts (`bt`
  "posted", no other tick while it holds the lock), TickBMark is the mark, TickBDie is a death between them. `bwin`
  records a death in a window of the hold. BMove (only with MOVE_TO_SDK) moves the banto from the terminal to the
  SDK once, so the watcher and the tick both work on one hold.
- The properties: `BacklogWakeOncePerHold` is `bgiven <= 1` unless `bwin` is "dup" (a tick ended after its post and
  before its mark). The new `BacklogWakeNotLost`: a marked hold has woken the banto, unless the watcher is between
  its mark and its exit 2 or a death fell there (`bwin` "lost"); the backlog part of `WokenIsReceived` moved there.
  `BacklogEndedWokenWithinK` does not count a lost hold, and
  a run is not finished while a path is in flight. K_BACK stays 24. All are in `Safety`, so the `pass:Safety` lines check them.
- New instance `WakeBacklogMove` (one hold, MOVE_TO_SDK, the clock off; `pass:Safety`) and three broken variants:
  `WakeBacklogNoReread` (the watcher marks what it read: two wakes), `WakeBacklogRereadWokenOnly` (the watcher reads
  again only the woken mark: it marks after the tick posted and before the tick marked, two wakes; so the surface
  read is needed too) and `WakeBacklogMarkAtSee` (the mark at the first read, before the settle: a lost wake with no
  death). The new consts are false in every other instance.
- `.github/workflows/spec.yml`: the one `Wake` job of the verify matrix hit its 40-minute timeout on GitHub (cancelled
  after `WakeBacklogMove`; every line it ran matched). On ubuntu-24.04 most Wake lines take about 45 s, the heavy ones
  60-200 s (WakeBase, WakeAll, WakeAlarm, WakeBacklog, WakeHeld, WakeLimitedTick, WakeLimitedQueue, WakeBacklogMove).
  It is now three jobs, 14-15 lines each with two or three heavy lines: about 15-20 minutes each. The first two name
  their instances; the third is `Wake` without them, so a new Wake line goes there.

### The windows that stay

- The tick posts, then ends (killed, or its write busy for 10 s) before its mark: the next tick wakes the banto
  again for the same hold. The model allows the second wake only on that path (`bwin` "dup").
- The watcher marks, then ends before its exit 2 (a new watcher stops it, the conversation ends or stops on its
  limit, the banto moves to the SDK): the wake is lost. The model allows it only on that path (`bwin` "lost").
- Left out of the model: the move back from the SDK to the terminal while a tick has posted and not marked; a new
  watcher can then wake the banto again (the tick's re-read keeps the mark single). And a new hold while a path is
  in flight: the model's BHold waits for it; in the code the re-read compares the seq, so the old path never marks
  the new hold (the tick may still post the old hold's text).

### Options not chosen

- Mark before the post on the tick: a host that closes after the mark loses the wake (`WakeMarkBeforePost` breaks
  the same rule for messages).
- Hold the banto's delivery lock in the watcher's mark: the watcher would wait for the lock, and the surface read
  inside the write already closes the move to the SDK.
- Re-read only the woken mark, as the brief first asked: `WakeBacklogRereadWokenOnly` shows it leaves a double wake
  when the watcher's write falls between the tick's post and its mark.
