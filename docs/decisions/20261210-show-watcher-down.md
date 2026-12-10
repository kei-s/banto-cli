# Show when the terminal banto's watcher is down

Date: 2026-12-10. PR: #<n>

## Context

The terminal banto's watcher (`bnt hook watch`) is started by the Stop and SessionStart hooks of the banto's own
session. It holds the lock `locks/watch` (first line: its pid). If it dies (a crash, a kill), nobody starts it again
until the banto ends a turn. Messages are not lost (the next Stop or SessionStart delivers them), but the banto is not
woken while it is idle, and nothing showed this.

## Decision

- One function, `hook::watcher_state`, reads the ledger and the lock and returns `WatcherState`: `NotApplicable` (no
  banto registered, or the SDK banto, whose wakes come from `bnt sdk tick`), `Running`, or `Down(WatcherDown)` (no lock
  file, no pid in the lock, a dead pid, or a live pid that is not a watcher; the same `is_watch_pid` check as the
  watcher uses before it stops an old one).
- `bnt status` prints one line for `Down`, starting with `Watcher down`, with the reason and the fix: end one banto
  turn (the Stop hook starts the watcher again).
- `bnt status --json` has a new top key `banto_watcher`: `{"state": "running"}`, `{"state": "not-applicable"}` or
  `{"state": "down", "why": "no-lock" | "no-pid" | "dead-pid" | "not-watcher"}`. It is a new key, so the JSON version
  stays.
- `bnt doctor` prints the same line as a `Warning:` (not NG). The watcher is also absent for a short time on purpose:
  after it wakes the banto it ends, and the Stop of that turn starts a new one. An NG would make doctor fail then.
- When the existing registration problem (`banto_watch`) is shown, the new line is not: that problem has its own fix
  (register again), and ending a turn does not help.

## Options not chosen

- An automatic restart (a supervisor process, a launchd job, or a restart from `bnt status`): the watcher is a Claude
  Code hook (async and asyncRewake) of the banto's session. Its exit 2 is what wakes that session. A process started
  from outside is not attached to the session, so its exit 2 would wake nobody. Only the session's own hooks can start
  a useful watcher, and one banto turn does that.
- An NG in `doctor`: see above; the watcher is down for a moment in a normal wake.

## Unverified

- How often a real banto sees the line during the short gap between a wake and the end of that turn.
