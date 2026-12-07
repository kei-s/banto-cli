# bnt wait hears terminal states from hc events

Date: 2026-12-06. PR: not opened yet

## Context

A lead's `bnt wait` (`src/wait.rs`) watches the terminals of its workers and reviewers. It asked `hc get` for each
watched terminal once a poll (`BANTO_WAIT_POLL_MS`, 1000 ms by default), so a lead noticed a worker's state change up
to one second late, about half a second on average. A survey measured hc at 5-6 ms per command (almost all of it the
spawn of the CLI) and an `hc events` push of a state change in 0.4 ms (n=1): the delay was the poll of the wait, not
the host.

hc already has `hc events --json`: the first line is a snapshot of every terminal, then one line per change, and a
heartbeat about every 15 seconds. The banto's watcher (`bnt hook watch`, `src/hook.rs`) already read it, with its own
connect, reconnect and heartbeat code.

## Decision

- The events reader moves from `src/hook.rs` to `src/hc.rs`, where both the watcher and the wait use it:
  `hc::EventStream` connects to `hc events --json`, reconnects after `hc::RECONNECT_WAIT` when the stream drops, and
  counts a heartbeat gap over `hc::HEARTBEAT_GAP` as a drop (`hc::Heard::Lost`). `hc::parse_event_line` parses each
  line once into an `hc::EventLine` (heartbeat, snapshot, change, unreadable) of `hc::TermState`s, each with the time
  of its state (`known_at`, as before). Dropping the stream stops the `hc events` process (kill, then wait), so no
  process is left after its owner returns. The watcher's connect, reconnect and heartbeat rules do not change (its
  names do: below).
- A wait that watches terminals (and has hc) subscribes (`wait::Pushed`). Between its rounds it waits on the stream
  instead of sleeping: a line about a watched terminal (a change or a snapshot) or a drop ends the wait at once, and
  the round runs again. The state a line gives is copied into terms.status with hc's time, as the watcher does.
- Where a state comes from (`peer_now`): an Agent SDK conversation first (as before); then the state the live stream
  gave for the terminal; else, as before, `hc get`, or terms.status when hc does not answer. A snapshot replaces the
  states it holds; a drop or a stopped heartbeat clears them, so the wait asks hc again until the stream comes back.
  A terminal the stream never named is asked with `hc get` each round, as before.
- The real hc (0.1.23, checked by the lead with `hc kill` and `hc rm` of a throwaway terminal) names a terminal only
  in the snapshot and in a `created` line (`data.name`); every event line gives the address in `params.terminal`.
  The data of other types has no name, or another one (`foreground`: the program in front, such as `bash`). A
  `finished` line has no `state` in its data (`exit_code`, `finished_ms`, `reason`, `signal`), and `removed` has
  empty data. So `hc::parse_event_line` decides the state by the type (`finished` and `removed`: ended; other types:
  `data.state` and `data.status` only when present) and takes the name only from `created` and the snapshot.
  `hc::EventStream` keeps the address → name pairs of those lines and names every later line by its address, for the
  wait and the watcher alike. A state the stream still cannot name clears the states the wait holds and wakes the
  round, so it falls back to `hc get`: a pushed state never keeps the wait from asking hc about a change the stream
  did not name (found in review).
- The watcher (`src/hook.rs`) gets the same names: before, it stored a line's state only when the line had `data.name`
  (or an address that is also a terminal name), so it stored nothing for the real hc's change lines; now it stores
  them under the name the stream ties to the address (an ended worker is `gone` in terms.status as soon as its
  `finished` line comes).
- Messages, verify, the gate, the PR and the stop judgment are read as before (level-triggered, every round). A wait
  with no terminal to watch (`--message`, `--verify`, `--pr`, `bnt land` without workers) starts no `hc events`.
- `spec/Mail.qnt`: the wait's stream may drop and come back (`EvDrop`, `EvBack`, steps of the environment that no
  clock counts). The model counts steps, not time, so the wait's sight of a stop stays the one step `WaitStop`; the
  push only makes it come sooner in time. The new broken variant `MailPushNoFallback` (`PUSH_NO_FALLBACK`: a wait that
  trusts the stream alone and does not ask hc while it is down) breaks `WaitReturnsOnStop`. No bound changes.
- `scripts/latency` gets L6: a worker's terminal state change in a fake hc -> the lead's `bnt wait --worker` returns.
  The numbers before and after are in the PR body.

## Options not chosen

- One `hc events --terminal <t>` per watched terminal: a process per terminal, and a wait without a name watches
  every worker and reviewer of the job. One stream filtered to the watched terminals is simpler.
- A shorter poll: more `hc get` spawns (5-6 ms each, per terminal per round) for a delay that is still the poll.
- A second events reader in `src/wait.rs`: two copies of the connect, reconnect and heartbeat rules to keep alike.
- Trusting the stream alone (no `hc get` while it is down): an hc without `events`, or a dropped stream, would hide a
  stop until the wait's limit (`MailPushNoFallback`).

## Unverified

- The workers' tests use only the fake hc, whose `kill` and `rm` give the line forms the lead saw from the real hc
  0.1.23 (`created`, `foreground`, `finished`, `removed`). The form of the real `status` line (a change of the status
  word) was not seen: the parser takes `data.status` (and `data.state`) when present. If the real one carries its
  status elsewhere, the wait does not wake on it and falls back to its poll; the lead's real hc check covers `hc kill`
  only.
- A drop while a line is in the pipe: the wait asks hc again at once (the stream's states are cleared), but the time
  from the drop to the reconnect (`RECONNECT_WAIT`) was not measured.
- An hc whose `events` exits at once: the wait then spawns it again every `RECONNECT_WAIT` (2 s) and asks hc each
  round, as before; the cost of those spawns was not measured.
