# Replay the Slots traces with verify, land and two slots

Date: 2026-12-10. PR: #<n>

## Context

docs/decisions/20261209-slots-trace-replay.md added the module `SlotsTrace` of `spec/Slots.qnt` and
`tests/spec_slots.rs`, which replay traces of the model against `src/slotq.rs`. It replayed only parties of kind
`slot` with one slot. The reservations (the Slots actions `Reserved` and `LandRun`), the verify child and two slots
were not checked, so a fault in how the queue hands reservations to `bnt wait --verify` or `bnt land`, or in how two
slots are counted, did not fail any test.

## Decision

- `SlotsTrace` imports Slots with three parties whose kinds (`slot`, `verify`, `land`) are picked at init, and two
  slots (N = 2). The rest stays: no deaths, load, pause or starts, MISS = 3. Module `Slots` and the other modules do
  not change. `traceInit` picks the kinds in a `nondet kinds`; the replay reads them from that pick.
- Each step is one named action that wraps the Slots action of the same meaning and keeps `age`. The new ones and
  what the test runs for each (`SLOTS` is 2; a verify and a land use the name `slotq::verify_key`, as the code does):
  - `join(x)`: `Seat::join` with `Kind::Slot` for a bnt slot, `Kind::Verify` for a verify (`bnt wait --verify`) and
    for a land (`src/cli/land.rs` joins with `Kind::Verify`; the code has no kind `land`). A land whose verify child
    found no slot waits again with the seat it kept (`Seat::reserved`).
  - `take(x)`: a bnt slot calls `Seat::take`; a verify or a land calls `slotq::take` with the verify's name, as the
    verify child does (`src/verify.rs`). It must give a slot.
  - `unreserved(x)`: one round of the wait of `bnt wait --verify` or `bnt land`: `Seat::reserved` must give none. Like
    `refused`, Slots leaves this round out (it changes nothing that Slots checks); `refused` and `unreserved` share
    the action `round`.
  - `reserved(x)` (Reserved): `Seat::reserved` must give the reservation; then the wait returns and drops its seat (a
    reserved seat is not kept; the file stays).
  - `landRun(x)` (LandRun): `Seat::reserved` must give the reservation; the land keeps the seat while its verify runs
    and leaves it (`Seat::leave`) when the verify ends (`finish`). The child takes the slot through the reservation in
    the next `take`.
  - `verifyStart(x)` and `verifyRefused(x)` (VerifyStart, split by whether the queue admits x):
    `slotq::may_take` must give true or false, as `verify::refuse_if_busy` reads it. The steps table
    (`steps::take`) is not driven: it is not part of the view.
  - `childBusy(x)` (ChildBusy): `slotq::take` with the verify's name must give none.
- The view after each step is the same as before: the holders of the slot flocks and the queue (`Waiting`, `Reserved`,
  `Kept`) in its order. The trail of a mismatch now starts with the kinds.
- Size and seed: 60 traces (was 30) of at most 30 steps, seed `0x5107`; with three kinds a trace often ends when every
  party is done, so more traces give more rounds of the queue. The test function runs in about 2.5 s.
- Checked by putting faults back into `src/slotq.rs` (not committed); each fails `cargo test --test spec_slots`:
  - `advance` skips the entries of kind `Kind::Verify` (no reservation is handed to a verify or a land at the head):
    `Seat::reserved gave no reservation where the model has one`.
  - `advance` sets a slot aside for any live waiter instead of a reservation for a verify or a land (`if i.alive`):
    the same failure.
  - `admits` lets every entry in the queue take (`Some(_) => true`): with one slot held and one reserved, a third
    party, a bnt slot, took the second slot: `Seat::take gave a slot where the model refuses one`.
  - `admits` lets everyone outside the queue take (`None => true`): `slotq::may_take gave true where the model gives
    false`.

## Options not chosen

- (a) Add a kind `land` to `slotq::Kind`, as the brief first said. The code has none (a land joins as a verify), and
  this PR does not change `src/`.
- (b) Drive `bnt verify`, `bnt wait --verify` and `bnt land` as processes. Every step can be reached through the
  library functions they call, and the processes need the ledger, a job and fakes.
- (c) Keep one slot. N = 2 is what lets a third party take where it must not, which the faults above need.

## Unverified

- Still left out: the kind `worker` (and so `WorkerStart`, `GateWait`, the load gate), `Die` (another pid), pause and
  starts, `Abandon`, the steps table (`steps::take`, the row and owner of a step), and the rule of `bnt land` that runs
  `bnt verify` first and joins the queue only when it is busy (the model has the land join first).
- `childBusy` of a land: the model allows it, but with its reservation counted a land's child always finds a slot, so
  the traces may never take it; its replay is not seen to run.
- The remaining points of docs/decisions/20261209-slots-trace-replay.md (quint-connect's maintenance, `cargo deny`
  not checking dev-dependencies, the environment of `quint`) still hold.
