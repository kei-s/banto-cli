# bnt status --json --follow: a screen hears of changes instead of polling

Date: 2026-12-12. PR: #<n>

## Context

The screen (the `ui` role) runs `bnt status --json --all --no-hc --with-body` about every 3 seconds. That poll is most of
the delay between a change and the screen (median 1.0 s, at most 2.9 s), and it starts processes all the time. The target
is 0.25 s (95th percentile) from the change to the screen. One status takes about 45 ms on a ledger in daily use, 35-40
ms of it for the alarms, so building it every second is not an answer either.

## Decision

- `bnt status --json --follow` stays open and prints the whole status as one JSON line when it starts and each time it
  changes, with heartbeats in between. The lines, the bounds and how a reader connects again are in
  `docs/reference/machine-codes.md` ("The status stream"). `jsonout::JSON_VERSION` stays 4: only the key `stream` is new.
- The whole status goes out, not a difference: a reader that starts again has nothing to catch up on. One function
  (`status_json` in `src/cli/show.rs`) builds it for both forms.
- What wakes it (`src/follow.rs`): a kqueue watch on the WAL file, then `PRAGMA data_version` on the one connection it
  keeps. It builds the status only when another connection committed. Every commit counts, also one that writes no event
  (the state of an Agent SDK conversation).
- The WAL is written before the commit can be seen, and the commit itself gives no file event. So after a wake it looks
  at `data_version` every 5 ms for 200 ms. With one look only, every one of 40 writes was missed until the next tick (median
  568 ms).
- A tick of 1 second looks at what the WAL does not tell: a missed wake, the VERIFY slot queue, dead Agent SDK hosts,
  the installed release, the ledger file, the lines of `hc events`. A build after 25 seconds without one finds the alarms
  that begin by time alone (bound: 30 seconds) and renews the read mark of the screen.
- Two statuses are compared without the values that move with time alone. A new value of that kind must be added to
  `stable` in `src/follow.rs`, or the stream prints a line at every full build
  (`an_unchanged_ledger_gives_only_heartbeats` in `tests/follow.rs`).
- Without `--no-hc`, hc's states come from one `hc events` (`hc::EventStream`) and go over the output only. Writing them
  into the ledger stays with the watcher and the waits (`spec/Mail.qnt`). `hc ls` (ended and stray terminals) runs at
  most once a second, and only with a build.
- It ends by itself when the installed release or the ledger file changes, so that a screen never reads an old program or
  an old file for long. A signal only sets a mark, so that the follow stops its `hc events` first.
- Without kqueue (not macOS) it looks at `data_version` every 50 ms.

### Numbers

`scripts/latency` L7, a release build, 40 writes, a made-up ledger on which one status takes about 50 ms. The time is from
the end of the writing `bnt` process to the line; the CPU is of the follow in 60 s without a change.

| | median | p95 | CPU in 60 s idle |
|---|---|---|---|
| kqueue and `data_version` (chosen) | 33 ms | 35 ms | 0.13 to 0.23 s (4 runs) |
| `data_version` every 50 ms | 48 and 64 ms | 77 and 84 ms | 0.36 s |

Of the idle CPU, about 0.1 s is the two full builds, which both need.

## Options not chosen

- Polling `data_version` every 50-100 ms. Simpler (no kqueue, no second look after a wake), and fast enough. But it wakes
  10-20 times a second while nothing happens, and it used about 1.8 CPU seconds in 5 minutes where the budget is about 1.
- `bnt events --follow` as a trigger only. It misses the states of conversations and the alarms that begin by time, and
  each reader must run `bnt status` again for every event.
- A resident server on a socket. Its start, stop, upgrade and access rights need care; a child of the reader needs none.

## Unverified

- The bounds on a real ledger and under a heavy load: the numbers are from a made-up ledger on one machine.
- `hc events` of the real hc: the tests use the fake one. The numbers are with `--no-hc`, as the screen runs it.
- A ledger whose content is copied over the same file by hand (not SQLite's `.restore`, which commits like any writer).
