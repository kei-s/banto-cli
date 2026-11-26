# Stage 20b1: the state of messages as types and transition functions

Date: 2026-11-26. PR: none (stage 20b1 of the staged build, committed to main)

## Context

The state of a message lived in three columns (`read_at`, `done_at`, `superseded`), and each reader judged it from
the columns in its own way: some looked only at `read_at`, some at `superseded` too. Seven SQL statements in
`src/message.rs` wrote the columns, two of them the same `done_at` update and two of them the same withdrawal in
different forms. "Unread" had two readings: `read_at IS NULL AND superseded=0` (`UNREAD_WHERE`) and `read_at IS
NULL` alone (`wait::unread`, `unread_count` and a few more). They gave the same answer only because every write of
`superseded=1` also filled `read_at`. The marks of a message (events rows `wake-info`, `declare-info`,
`decided-info`), the words of a delivery attempt (`deliveries.result`) and the lock of a wait for messages were
strings and files that each place wrote and read by hand.

This stage writes them as types and functions without changing what `bnt` does. Later stages model the same
transitions; each function below is meant to be one action there.

## Decision

1. `message::MessageState { Unread, Read, Done, Withdrawn }` is made once, in `message_from_row`, from the three
   columns. Every reader in Rust judges a message by `MessageRow::state`; `read_at` and `done_at` stay on the row only
   for display (`--json`). The combinations no writer makes ((NULL, set, 0), (NULL, *, 1), (set, NULL, 1)) are read
   the way the SQL fragment `UNREAD_WHERE` reads them (superseded=1 is Withdrawn, then no `read_at` is Unread, then no
   `done_at` is Read), so that a row written by hand (tests do this) still reads and SQL and Rust agree. An error on
   read was not chosen: a ledger with such a row would stop `bnt show` and `bnt status`.
2. The transitions and the only places that write the columns (each with its events row, unchanged):

   | transition | function |
   |---|---|
   | (none) -> Unread | `insert_message` |
   | Unread -> Read, or Done for request, answer, report, rework and stop | `mark_read` (called by `inbox_mark`, which `bnt inbox` and a lead's `bnt wait` use) |
   | Unread or Read -> Done by an answer | `mark_answered` (`bnt post answer`) |
   | Read -> Done | `mark_done` with `DoneBy::Receiver` (`bnt done <ID>`) or `DoneBy::Digest` (`bnt done --digest`) |
   | Unread or Read -> Withdrawn | `withdraw_row` (`bnt withdraw`, cleanup of a task) |
   | a final not done -> Withdrawn when the lead reads a request (T4') | `supersede_final` |

   `withdraw_row` and `supersede_final` share one update (`set_withdrawn`); they differ only in their events row.
3. Unread is read with `UNREAD_WHERE` alone, in every query of unread messages (inbox, wait, the unread counts,
   status, next, the dedup of posts, the update of `mark_read`) and in Rust as `MessageState::Unread`.
4. The marks are `message::Mark { Wake, Declare, Decided { defer } }`, written only by `put_mark` (once per message),
   and read with `has_mark` and `MarkKind` (which also names the ask-delete question, written with its paths by
   `askdel`). The events words do not change.
5. The words of a delivery attempt are `deliver::Attempt` (a word enum: sent, working, blocked, gone, deferred,
   watch, busy, done, draft, waiting). `record_delivery` takes one, `Delivery::attempt` gives it, and
   `Pending::last_result` is parsed into it. The stored words do not change.
6. The lock of a wait for messages is `wait::WaitLock`: `try_wait_lock` takes it (free -> held) and dropping it lets
   it go (held -> free).
7. Fields nothing read are removed: the row in `Withdrawn::Already` and `Pending::sender`. A test fixture that
   inserted a withdrawn message with only `superseded=1` now inserts it as `bnt` writes it (with `read_at` and
   `done_at`).
8. `scripts/latency <bnt> [runs]` measures how long a message takes to reach a lead that waits in `bnt wait`: L1
   (the banto's `post request` -> the wait returns) and L2 (a bound worker's `report` -> the wait returns), in a
   throwaway HOME and state root with no terminal host, and prints the median and the 90th percentile. It is not run
   in CI. Run it before and after a change on the same machine with the same build kind (debug), 20 runs each; the
   guide is that the median should not get more than 10% worse and the 90th percentile not more than 20% worse (a
   person judges). This stage (debug build, 20 runs each, the same machine): before L1 median 728 ms / p90 763 ms,
   L2 703 / 753; after L1 689 / 699, L2 679 / 702 (a second run of the build before: L1 685 / 705, L2 688 / 710).
   No change beyond the noise. Most of each time is likely the 1 s poll of the wait (not measured apart).

## Options not chosen

- Data in the variants (`Read { at }`, `Done { read_at, done_at }`): only the display reads the times, and a
  withdrawn row written by hand may lack them.
- Making the unreachable combinations an error of the row read: see 1.
- One function per caller of the mark writers (`mark_wake`, `mark_declare`, `mark_decided`): three copies of the
  same "once per message" check.
- Leaving the old `read_at IS NULL` reads outside `src/message.rs` and `src/wait.rs`: they would keep the second
  reading of unread.

## Unverified

- A ledger with a row in one of the unreachable combinations behaves a little differently from before in places
  that used to look at one column only (for example `bnt post answer` on a row with `done_at` but no `read_at` now
  reads it as unread). No `bnt` command writes such a row.
- The races of the wait lock (a lead's wait lets the lock go before it marks read; delivery looks at the lock before
  its reread) are left as they are; they change behavior and belong to a later stage.
