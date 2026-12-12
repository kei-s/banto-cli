Superseded by 20261210-slots-trace-kinds.md

# Replay traces of the Slots model against the slot queue

Date: 2026-12-09. PR: #152

## Context

`spec/Slots.qnt` models the VERIFY slots and their queue, and `src/slotq.rs` is the code. Nothing checked that the
two agree. The first step of the plan to tie the models to the code was a table test of a pure function
(docs/decisions/20261206-joblife-conformance.md). The slot queue is not a pure function: it keeps its state in files
and flocks under the state root, and each step depends on the steps before. The survey recommended, as the second
step, replaying random traces of the model against the code with quint-connect (informalsystems/quint-connect).

## Decision

- A module `SlotsTrace` at the end of `spec/Slots.qnt` imports Slots with three parties of kind `slot`, one slot
  (N = 1), no deaths, load, pause or starts, and MISS = 3 (so a reservation can run out). It does not change the
  other modules. Its step picks a party and one named action: `join`, `take`, `refused`, `waitLimit`, `finish`,
  `expire`. Each wraps the Slots action of the same name and keeps `age`; quint-connect reads `mbt::actionTaken`, so
  each step must be one named action. `refused` is new: the round of `bnt slot`'s loop where `Seat::take` gets no
  slot (it moves the queue on). Slots leaves this round out, since it changes nothing that Slots checks. Without it
  the replay could not see code that gives a slot where the model refuses one. It is not an instance in
  `spec/expect.txt`, and `spec/map.txt` does not change (`src/slotq.rs` already maps to `spec/Slots.qnt`).
- `tests/spec_slots.rs` (dev-dependencies `quint-connect` and `anyhow`; quint-connect's `switch!` expands to
  `anyhow::bail!`) runs `quint run --mbt` through `#[quint_run]` and replays each trace in a fresh throwaway state
  root:
  - `join(x)`: `Seat::join` with `Kind::Slot` and the name `party-<x> (slot)`
  - `take(x)`: `Seat::take`; it must give a slot (the model takes one only when the queue admits it)
  - `refused(x)`: `Seat::take`; it must give none
  - `waitLimit(x)`: drop the `Seat` (its drop keeps the seat unless it is reserved)
  - `finish(x)`: drop the `Held`
  - `expire(x)`: the party's reservation or kept seat ends. `Times` is one hour for both, so nothing ends by itself;
    the test sets the end in the party's queue file (`reserved_until` or `keep_until`) to the past, in place, as
    slotq writes it. Only this entry ends, as in the model, and nothing sleeps. `src/slotq.rs` does not change.
- After every step the test compares one view of both sides:
  - the model: who has `slot`; the queue is the parties whose file `advance` keeps (`res`, or `wait` with `alive` or
    `keep`), in the order of `aheadOf`, each `Reserved` (`res`), `Waiting` (`alive`) or `Kept`
  - the code: the holders of the slot flocks (`slot::busy`) and `slotq::peek` (its order and its state of each entry)
  - a mismatch prints the step, the steps of the trace before it, and the two views. quint-connect prints its own
    diff only when it is built with `QUINT_VERBOSE`, so the test prints them itself.
- Left out: kinds other than `slot` (verify, land, worker, so no `Reserved`, `LandRun` or steps), `Die` (another
  pid), the load gate, pause and starts, `Abandon`, and more than one slot.
- Size and seed: 30 traces of at most 30 steps, seed `0x5107`. The test binary runs in about 2 s.
- Checked by putting faults back into `src/slotq.rs` (not committed): `advance` keeps an expired reservation, and
  `admits` lets every waiter in the queue take. Both fail the test.

## Options not chosen

- (a) Commit ITF traces as fixture files and read them with `serde_json`, like `tests/spec_joblife.rs`. No quint at
  test time, but the fixture must be kept in sync with the model, and no new traces are ever run.
- (b) Read the traces with `itf` by hand. quint-connect wraps it, and Quint marks the hand route as deprecated.
- (c) Validate traces from the logs of the e2e tests. Later, when the logs hold enough of the queue's state.

## Unverified

- quint-connect's maintenance (0.1.2), and whether it works with quint versions after 0.34.0.
- `cargo deny check` does not look at dev-dependencies here (`cargo deny list` does not show quint-connect), so
  the licenses and advisories of quint-connect and its dependencies are not checked. quint-connect itself is
  Apache-2.0.
- quint-connect starts `quint` with the environment of the test process (not `env_clear`).
