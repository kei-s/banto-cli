# Two lead waits tell a gone worker once, also when both began before it ended

Date: 2026-12-04. PR: #<n>

## Context

A lead's wait without a name tells an awaiting worker's (or reviewer's) stop once: it writes a stop-told note
(`names::OP_STOP_TOLD`) for the terminal and the stop time inside one write transaction that reads the note again
(`wait::tell_stop`), and a wait that loses that write does not return `Came::Stopped`. The test of PR #43 set the worker
gone before the two waits began and looped 60 rounds hoping the two reads would overlap.

When both waits began while the worker was still working, and then it ended, both returned: the winner with the
stop notice ("ended or is gone ... stopped without reporting"), the loser with the terminal change notice
("Got: terminal t1 is ended or gone", `Came::Term`), because the change check (`was != Some(Peer::Gone)`) did not look
at the stop-told note. The loser did not even need the race: a second wait that read the note after the first one wrote
it also returned `Came::Term`. The ledger had one stop-told note, but the lead got two gone notices.

## Decision

- In `wait::wait`, the end of an awaiting party (in `wait::unreported_workers` with the same terminal) is told only by
  the stop judgment (`Came::Stopped`, once per stop). `Came::Term` for `Peer::Gone` without a name now needs the
  terminal to be not awaited; with `--worker` it is unchanged.
- A test-only hold `BANTO_DEV_WAIT_TELL_HOLD` (`names::DEV_WAIT_TELL_HOLD`, only with `BANTO_DEV=1`) stops a wait between
  its read of the stop and the write of the note. `tests/worker.rs` brings two waits to it and releases them one after
  the other, for a worker gone before the waits began and for one that ends after both began. The 60-round loop is gone.
- The Quint model (`spec/Mail.qnt`) keeps one lead wait; its notes say why two waits at once fit that step.

## Options not chosen

- Keep `Came::Term` and make it write or read the stop-told note too: two places would decide the same thing.
- Lock out a second lead wait (a lock per lead): a foreground and a background wait are both allowed today, and the
  message wait lock is already held by only one of them.

## Unverified

- A gone awaiting worker whose relaunch the gate holds no longer returns `Came::Term` when it ends during the wait; the
  wait waits for the gate, as the module notes of `src/wait.rs` already say. No test covered the old return.
