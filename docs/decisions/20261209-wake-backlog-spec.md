# The pass lines of Wake check the safety properties too

Date: 2026-12-09. PR: #<n>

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
