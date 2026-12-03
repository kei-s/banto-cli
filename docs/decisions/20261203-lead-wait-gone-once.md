Superseded by 20261202-wait-reviewer-stop.md

# A lead's wait tells a gone worker once, and waits for the gate

Date: 2026-12-03. PR: #29

## Context

On 2026-11-26 (the logs of the tool before `bnt`, with the same code shape) a lead sent a rework to a worker whose
terminal had ended. Its relaunch (`bnt worker <task>`) was refused by the load gate (exit 12) three times. The lead's
background wait (`--timeout 1800`) then returned at once on the same gone worker five times, for about 35 minutes and
21 model calls. The lead believed, as `share/docs/lead.md` says, that the background wait would wait for the gate and
run the relaunch itself.

In `src/wait.rs` `wait`, an awaiting worker (`unreported_workers`) whose terminal is gone returned
`Came::Stopped(…, Gone)` on every call, also when it was gone from the start, and before the gate watch could matter:
nothing recorded that a wait had told it. The gate refusal happens before `tasks.worker` is rewritten, so the task
keeps the old, gone terminal. The Today instance `MailTodayStaleGone` of `spec/Mail.qnt`
(`docs/decisions/20261201-spec-gap-today.md`) named this gap.

## Decision

- When a lead's wait returns `Came::Stopped` for a gone worker, it writes an events note `op=gone-told`
  (`names::OP_GONE_TOLD`, data `task` and `term`) in the same ledger write that checks no wait told it yet
  (`wait::tell_gone`). A later wait does not return for that worker while the note is newer than the last launch of
  the task (`wait::gone_unseen`).
- A launch is the events note `op=worker` that `bnt worker` writes (now `names::OP_WORKER_LAUNCH`). A relaunch keeps
  the terminal name (`context::job_term`), so the terminal name alone cannot tell two launches apart; the launch row
  can. After a relaunch whose terminal ends too, the wait tells it again.
- While the gate holds the relaunch (a row of `loadgate::pending_refusals` for the task with `loadgate::CMD_WORKER`),
  the wait does not return for the gone worker either: it waits for the gate (`Came::Gate`, and the background wait
  runs the step again), as `share/docs/lead.md` already says.
- `bnt next` is not changed: it still shows the worker that is down, so the lead can find it.
- The mark is an events row, as `pr-seen` is for PR feedback: no new table or column, so no ledger migration.
- A named wait (`bnt wait --worker <task>`) still returns for the gone terminal (as `Came::Term`), because it asked
  about that worker.
- The idle (not gone) stop is not changed: it still counts `idle_since` within one call.
- `spec/Mail.qnt`: the line of `MailTodayStaleGone` moves to the broken variants as `MailStaleGone` (the code now holds
  `NoReturnForOldStop` for an old end). A new environment action `PartyGated` stands for the lead's relaunch that the
  gate refused: the end is no longer new, so the lead's wait does not see it. `spec/Slots.qnt` already has the wait
  for the gate (`GateWait`, `wait.rs gate_opened`) and does not change. No K changes.

## Options not chosen

- A counter of returns per worker: it needs a limit to choose, and it still returns more than once for the same end.
- A mark in memory (in the wait process): each `bnt wait` is a new process, and the loop of the context was many
  waits, so the mark would be lost each time.
- Returning again with a "same as before" line: the lead still gets a turn and a model call for nothing, which is the
  cost the context shows.
- A new column (for example `tasks.gone_told`): a ledger migration for one mark that an events row holds as well.

## Unverified

- Two lead waits of the same job at the same time: `tell_gone` checks again inside its write, so only one returns;
  this was not tested with two processes.
- The 2026-11-26 loop was not replayed with the real terminal host; the tests use the fake host and the load gate
  switches of `bnt` for development.
- A worker that ended and whose relaunch the lead never tries is told once; if the lead then forgets it, only
  `bnt next` shows it.
