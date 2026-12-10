# Show when the terminal banto's watcher is down

Date: 2026-12-10. PR: #<n>

## Context

The terminal banto's watcher (`bnt hook watch`) is started by the Stop and SessionStart hooks of the banto's own
session. It holds the lock `locks/watch` (first line: its pid). If it dies (a crash, a kill), nobody starts it again
until the banto ends a turn. Messages are not lost (the next Stop or SessionStart delivers them), but the banto is not
woken while it is idle, and nothing showed this.

## Decision

- One function, `hook::watcher_state`, reads the ledger and the lock and returns `WatcherState`: `NotApplicable` (no
  banto registered, or the SDK banto, whose wakes come from `bnt sdk tick`), `Running`, `InTurn`, or `Down(WatcherDown)` (no lock
  file, no pid in the lock, a dead pid, or a live pid that is not a watcher; the same `is_watch_pid` check as the
  watcher uses before it stops an old one).
- When no live watcher holds the lock, one `hc get` of the banto's terminal decides: working or blocked is `InTurn`
  (the watcher ended when it woke the banto, and the Stop of that turn starts it again), which shows nothing. Idle, done,
  no status, gone, or no answer from hc (and `status --no-hc`, which does not call hc) is `Down`.
- `bnt status` prints one line for `Down`, starting with `Watcher down`, with the reason and the fix: end one banto
  turn (the Stop hook starts the watcher again).
- `bnt status --json` has a new top key `banto_watcher`: `{"state": "running"}`, `{"state": "in-turn"}`,
  `{"state": "not-applicable"}` or `{"state": "down", "why": "no-lock" | "no-pid" | "dead-pid" | "not-watcher"}`. It
  is a new key, so the JSON version stays.
- `bnt doctor` prints the same line as a `Warning:` (not NG): an idle banto with no watcher still gets its messages
  at its next turn.
- When the existing registration problem (`banto_watch`) is shown, the new line is not: that problem has its own fix
  (register again), and ending a turn does not help.

## Options not chosen

- An automatic restart (a supervisor process, a launchd job, or a restart from `bnt status`): the watcher is a Claude
  Code hook (async and asyncRewake) of the banto's session. Its exit 2 is what wakes that session. A process started
  from outside is not attached to the session, so its exit 2 would wake nobody. Only the session's own hooks can start
  a useful watcher, and one banto turn does that.
- An NG in `doctor`: nothing is lost, and doctor would fail on a state one banto turn fixes.

## Unverified

- The short gap between the watcher's exit 2 and the moment hc reports the banto as working: a status read in that gap
  may still show the line once.
