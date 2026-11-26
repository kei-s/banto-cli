# Stage 20b2: the job state as one transition function

Date: 2026-11-26. PR: none (stage 20b2 of the staged build, committed to main)

## Context

The state of a job (`jobs.state`, with `epoch`, `wait_ok`, `result` and `closed_at`) was decided in each command
that changes it: `post final`, the lead's reads, `finish wait`, the two steps of `finish`, `reopen`, `close` and the
first call. Each matched on the state in its own way and wrote the columns with its own SQL. The rule names ("T1" to
"T13", "T4'") were strings. T1 and T11 wrote their transition event by hand, outside `transition_note`, so they did
not move the epoch (T1 makes the row with epoch 0; T11 stays closing). `Route::Wait` had a state after closing
(waiting) that no caller could reach. Reopen (T9, T10) clears `closed_at` but keeps `result`. `pr_head` was written by
eight copies of the same update, each followed by its automerge event.

This stage writes the transitions as one pure function without changing what `bnt` does. Stage 20c models the same
transitions; each rule below is meant to be one action there.

## Decision

1. `src/jobstate.rs` holds the machine: `enum Rule { T1, …, T13, T4Prime }` (a word enum; the words in events stay
   "T1" … "T13", "T4'"), `enum JobEvent` (what happens, with the guards a command reads as fields: unread messages,
   `wait_ok`, whether the lead's terminal is live), `struct Transition { from, to, rule, columns }`, `enum Refusal` and
   one pure function `next(from: Option<JobState>, ev: JobEvent) -> Result<Transition, Refusal>`. `from` is None only
   for T1 (the row does not exist yet). The checks keep the order the commands had: the state first, then the guards.
2. `message::transition_note(conn, job, actor, &Transition, note)` is the only writer of `jobs.state`, `epoch`,
   `result`, `closed_at` and of `wait_ok=0`. It adds one to the epoch when `Rule::moves_epoch` (every rule but T1 and
   T11), writes what `Transition::columns` says (`UseUpWaitOk` for T5, `Close(result)` for T8 and T13, `Reopen` for T9
   and T10) and the transition event. T1 goes through `transition_with`, which adds the `gate` field and writes no
   update (`bnt start` inserts the row in `Transition::to`).
3. The table of `next` (rows: event; columns: the state before; `!` is a refusal):

   | event | none | starting | active | awaiting_final | waiting | closing | held | done |
   |---|---|---|---|---|---|---|---|---|
   | Start | starting T1 | !NoJob | !NoJob | !NoJob | !NoJob | !NoJob | !NoJob | !NoJob |
   | FirstCall | !NoJob | active T2 | !NoRule | !NoRule | !NoRule | !NoRule | !NoRule | !NoRule |
   | PostFinal | !NoJob | !NoRule | awaiting_final T3 (!Unread) | !Already | !NoRule | !NoRule | !NoRule | !NoRule |
   | Read(Request) | !NoJob | !NoRule | !NoRule | active T4' | active T6 | active T12 | !NoRule | !NoRule |
   | Read(AnswerToFinal) | !NoJob | !NoRule | !NoRule | active T4 | active T6 | !NoRule | !NoRule | !NoRule |
   | Read(Answer) | !NoJob | !NoRule | !NoRule | !NoRule | active T6 | !NoRule | !NoRule | !NoRule |
   | Read(Other) | !NoJob | !NoRule | !NoRule | !NoRule | !NoRule | !NoRule | !NoRule | !NoRule |
   | FinishWait | !NoJob | !NoRule | waiting T5 (!NoWaitOk, then !Unread) | !NoRule | !Already | !NoRule | !NoRule | !NoRule |
   | FinishBegin | !NoJob | !NoRule | closing T7 (!Unread) | closing T7 (!Unread) | closing T7 (!Unread) | !Already | !Already | !Already |
   | FinishClose(end) | !NoJob | !NoRule | !NoRule | !NoRule | !NoRule | done or held T8 (!Unread) | !NoRule | !NoRule |
   | Reopen (terminal down) | !NoJob | active T10 | active T10 | active T10 | active T10 | closing T11 | active T9 | !Closed |
   | Reopen (live / hc silent) | !NoJob | !Live / !LiveUnknown | (same) | (same) | (same) | (same) | (same) | !Closed |
   | Close | !NoJob | !NoRule | !NoRule | !NoRule | !NoRule | !NoRule | done T13 | !Already |

   The commands word the refusals as before: `NoRule` is exit 4 (a read moves nothing; the first call does nothing),
   `Already` is exit 7 for `finish wait` and `close`, "go on" for `finish` while closing, "already closed" (exit 0) for
   `finish` of a held or done job and a rerun or exit 4 for `post final`; `Closed` is exit 6, `Unread` and `NoWaitOk`
   exit 5, `Live` exit 4, `LiveUnknown` exit 13. A refusal a caller's event cannot get is `Refusal::bug` (exit 1).
4. T1 and T11 go through `next` and the same writer. Their difference is kept inside it: `Rule::moves_epoch` is false
   for both, so neither moves the epoch, as before. T11 writes its event and leaves the note.
5. Reopen keeps `result` (13th finding of stage 20a). This is behavior, so it stays: `Columns::Reopen` clears only
   `closed_at`, and an active job can carry the result of its last close until it closes again. A reader that wants
   "closed" reads the state or `closed_at`, not `result`.
6. The finish route is `Route { Wait, End(End) }` with `End { Done, Hold }`. Steps (1) and (3) of finish take an
   `End`, so the unreachable "state after closing" of wait is gone, and they take the parsed `Outcome` instead of
   parsing the word again.
7. `wait_ok` is raised outside the machine: `bnt start --wait-ok` writes it with the row, and a lead reading a request
   or answer with `--wait-ok` sets it in any state, with or without a transition. Only T5 lowers it.
8. `flow::put_pr_head` is the only writer of `jobs.pr_head` and writes its automerge event with it (the eight copies
   in `src/flow.rs` and `src/sync.rs` go). The PR columns are not part of the state machine.
9. Wait times (`scripts/latency`, debug build, 20 runs each, the same machine, before and after run back to back):
   before L1 median 687 ms / p90 696 ms, L2 692 / 710; after L1 694 / 710, L2 701 / 723; a second run of the build
   before L1 699 / 727, L2 686 / 706. No change beyond the noise (load average 28 to 70 during the runs).

## Options not chosen

- `next(state: JobState, ev) -> Result<JobState, Refusal>` as first sketched: the writer also needs the rule and the
  columns, and T1 has no state before it. Returning a `Transition` keeps them decided in one place.
- Guards outside `next` (the commands check unread messages and `wait_ok` after asking for the state): the order of
  the checks would be decided in two places.
- Making T1 and T11 move the epoch like every other rule: it changes the epoch that `--json` and the reports show.
- Clearing `result` on reopen: a change of behavior (it belongs to a later stage if wanted).
- Modelling the auto-merge and serial waits (`watch_of`) as states here: they belong with the approvals (stage 20b4).

## Unverified

- The commands now count the lead's unread messages before they know the state allows the event (`finish` of a
  closing job, `post final` while awaiting final). The extra read does not change any output; its cost is inside the
  noise of the wait times measured.
