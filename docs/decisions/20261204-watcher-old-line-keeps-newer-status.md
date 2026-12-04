# An old watcher line keeps a newer status

Date: 2026-12-04. PR: not opened yet

## Context

`docs/decisions/20261204-two-lead-waits-tell-gone-once.md` made a copy of hc's state carry the time it was known
(`context::AskedAt`): a store (`StatusWrite::Changed`) writes it as `terms.status_at` and does not overwrite a row
with a newer time. It left one hole open: the watcher (`bnt hook watch`, `src/hook.rs`) gave each line of
`hc events --json` the time its reader thread read the line from the pipe. A line written by hc before a change, read
after another process (a lead's wait, next, a delivery) asked hc and stored the newer state, got a time newer than
that store and overwrote it. `status_at` moved, so a stop that was already told looked new again (the fault behind two
gone notices).

The new test `watch_old_event_line_does_not_overwrite_a_newer_status` (`tests/robust.rs`) showed it on main: the
watcher held after reading the first line, the worker's end was stored as `gone`, and after the release the older
`idle` line behind it overwrote `gone`.

The reader cannot know when hc wrote a line: any time it takes on its own side (before the read, after it) is either
newer than the line (the hole) or can be far older (up to the heartbeat gap), and then a real new state loses to an
older store. hc itself gives the time: an hc Terminal has `status_ms` (when the status word last changed) and
`finished_ms` (when it ended), and the data of an events line and the items of a snapshot are Terminals.

## Decision

- The watcher stores each terminal of a line with the time of its state (`hook::known_at`): `finished_ms` for an ended
  one, `status_ms` for a live one, through `context::AskedAt::of_hc`. Only when the line has no such time (a terminal
  that never reported a status, a `removed` event) does it keep the time the line was read, as before.
- Why that time is never newer than the state: hc writes the word at `status_ms` (or ends at `finished_ms`), so the
  state was hc's at that time. A reader that stored a newer state asked hc after the change, so its ask time is after
  `status_ms` of the old line, and the old line loses (`status_at < ?` in `context::set_status`), however long it
  waited in the pipe. A newer line has a newer `status_ms` and still wins over an older store. The rule is the one of
  PR #61; no ledger column is added.
- A test-only hold, `BANTO_DEV_WATCH_LINE_HOLD` (`names::DEV_WATCH_LINE_HOLD`, only with `BANTO_DEV=1`), stops the
  watcher's events reader after it read a line and before it gives the line its time. Without the variable it costs
  one `None` check per line.
- `spec/Mail.qnt` models the line (`LineWrite`, `LineStore`, sharing the slot `rd` of an answer that is out). The new
  broken variant `MailOldLineWins` (`READS = "line"`: the line gets its read time) breaks `NoReturnForOldStop`.
  `spec/map.txt` maps `src/hook.rs` to `spec/Mail.qnt` too.

## Options not chosen

- The time the reader started the read that returned the line, or the time the previous read returned: never newer
  only when the pipe was empty then, and up to a heartbeat gap (15 seconds) older than the line, so a real change
  would lose to an older store from a wait.
- Ask `hc get` again before storing a line: one hc call per line makes the watcher wait.
- A new column for the line time: not needed; hc's time already orders the line among the asks.

## Unverified

- That the data of real `hc events` lines carries `status_ms` and `finished_ms` like `hc get` does: the field
  `status_ms` is described for the Terminal in the API text of hc 0.1.23 and shows in `hc get`, but this change did not
  read a real events line.
  If a line does not carry it, the watcher keeps the read time and the hole stays for that line.
- Terminals of another machine: their `status_ms` comes from that machine's clock.
- Two lines of one terminal without hc's time that are read in the same millisecond: the second one ties and is not
  stored (as before this change).
