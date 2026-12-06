# The job state model and the code give the same answer for every input

Date: 2026-12-06. PR: #108

## Context

`spec/JobLife.qnt` writes `jobstate::next` (src/jobstate.rs) again as `nextOf`, by hand. Nothing checked that the
two stay the same: a change to one of them could leave the model checking code that is no longer there. Both are
pure functions over a small input: 8 states (no job and the 7 of `JobState`), 16 events, and two guards (unread,
wait_ok), so 512 inputs. The survey of ways to tie Quint to the Rust code recommended, as the first step, a
differential test over every input (its method 4): deterministic, no new crate (`serde_json` is already a
dependency), and seconds in CI.

## Decision

- A module `JobLifeTable` in `spec/JobLife.qnt` imports JobLife with `REOPEN_DONE = false` (what `next` does today)
  and holds the whole table of `nextOf` in one state variable. `scripts/joblife-table` writes it with
  `quint run --max-steps=0 --out-itf` (ITF, JSON) to `spec/joblife-table.itf.json`, which is committed. The script
  keeps only the fixed fields of the ITF `#meta` (quint writes the time of the run there) and writes one entry per
  line.
- `scripts/joblife-table --check` writes the table to a temporary file and fails when it differs from the committed
  one. `scripts/spec-changed` runs it in the steps of JobLife, so `mise run spec` (and `spec.yml`, which needs only
  quint and node) and `spec-changed` fail when the fixture is stale.
- `tests/spec_joblife.rs` reads the fixture with `serde_json`, calls `jobstate::next` for each input, and compares.
  It also checks that the fixture holds every input exactly once, so a shrunk fixture does not pass.
- What is compared, and why:
  - compared: the state after, the rule, the kind of refusal (`!NoRule` against `Refusal::NoRule(_)` and so on), and
    the kind of columns (`keep`, `useUpWaitOk`, `close`, `reopen` against `Columns`). These are what the model
    decides.
  - not compared: the payload of a refusal (the state inside `NoRule` and `Already`; the model has none), the
    `Outcome` in `Columns::Close` and `closed_at` (the model has no result), and the epoch (it follows from the rule
    by `Rule::moves_epoch`). `FinishCloseDone` and `FinishCloseHold` map to `FinishClose` with `End::Done` and
    `End::Hold` and one fixed `Outcome`, since `next` only carries it along.
  - events: the four reads map to `Read(...)`; `ReopenDown`, `ReopenLive` and `ReopenUnknown` map to
    `Reopen { live }` with `Some(false)`, `Some(true)` and `None`; the state `none` maps to `None`. Events whose Rust
    form has no unread or wait_ok still get all four combinations, so the model must not depend on them either.
  - the mapping between the words of the model and the Rust values is written once, in the test.
- `jobstate::tests::every_state_and_event_gives_its_transition` stays: it is the expected values written by hand.
  The new test checks the model against the code.

## Options not chosen

- Replay of traces with quint-connect (for Slots and the other models with state over many steps): the next step,
  not taken here. JobLife's decision is one pure function, so a full table covers it without a trace driver or a new
  crate.
- `quint compile --target json`: it writes the IR of the model, not values.
- `git diff --exit-code` on the rewritten fixture: it would change the working tree in a check; a compare with a
  temporary file does not.

## Unverified

- That quint keeps the order of the entries of the map in `--out-itf` the same across versions (it sorts them today);
  a new version that changes the order shows as a stale fixture, and `scripts/joblife-table` fixes it.
