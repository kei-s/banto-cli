# The load gate is off unless a threshold is set

Date: 2026-12-03. PR: (this PR)

## Context

The load gate (`src/loadgate.rs`) refused `bnt start`, `start --from-queue`, `queue next` and `bnt worker` with exit 12
while the 1-minute load average was at or above a threshold. With no setting, the threshold was the CPU count ×
`limits::LOAD_PER_CPU` (1.0), or `limits::WAKE_LOAD_MAX` (20) when the CPU count could not be read. What the load average
counts differs between operating systems and machines, so one default from the CPU count does not fit every machine:
it can refuse starts on a machine that has room. And the shared test setup had to set
`BANTO_LOAD_MAX=1000000` so the machine's load did not change test results.

## Decision

- The load gate acts only when a threshold is set: `BANTO_LOAD_MAX` > `[limits] load_max`. With neither there is no
  load gate: start, start --from-queue, queue next and worker never refuse for load, and the load average (high or
  unreadable) never holds back the watcher's "free slot" wake.
- The threshold is `Option<f64>` from `Config::load_max`, parsed once at the config boundary; `None` is "no load gate".
  `loadgate::judge` and `loadgate::load_lets_wake` (the watcher's wake, used by `queue::wake_check` and
  `loadgate::wake_open`) `match` it. `Config::wake_load_margin` is `None` with no load gate.
- `limits::LOAD_PER_CPU`, `limits::WAKE_LOAD_MAX` and the `load_max` field of the CPU and memory defaults are removed;
  `limits::derive` becomes `limits::derive_max_leads`, since the lead limit is the only default left from them.
- The Limits line of `bnt doctor` says `load gate off` when none is set. The refusal and `--force` records keep the
  `load_max` key; it is null with no load gate (only a free space refusal can happen then).
- The worktree free space gate (exit 11) does not change.
- The Quint model `spec/Slots.qnt` keeps its actions: "no load gate" is the case where `LoadUp` never happens, which
  every instance already reaches (and `LOADS = 0` instances have only it). Only its comments say so.

### Guide changes

- `share/docs/banto.md`: the line about the gates of start says the load average is checked only when a load gate is
  set (none by default). It is the banto's description of what exit 12 and 11 mean; the gate itself is already a
  check in `bnt`, and the line only had to stop naming the old default.

## Options not chosen

- Keep a default from the CPU count with a larger factor: any factor fits some machines and not others.
- An enum (`LoadGate::Off`, `LoadGate::Max(f64)`) instead of `Option<f64>`: it would carry the same two states with
  more code; `Option` already makes the callers `match`.
- A new Quint instance with the load gate off: its runs are already a subset of the instances with `LOADS = 1`, so it
  would check nothing new.

## Unverified

- How often machines that relied on the old default now start more jobs at once than they can carry; such a user sets
  `[limits] load_max`.
