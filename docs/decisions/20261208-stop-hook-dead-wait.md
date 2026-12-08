# The lead's Stop notices a dead background wait

Date: 2026-12-08. PR: #TBD

## Context

A lead runs `bnt wait` or `bnt land` with Bash run_in_background, and that wait drives the job: verify reservations,
gate reruns, land steps and the PR state. Claude Code may kill the background shell (memory pressure, the background
time limit), and a Mac restart kills it too. After a kill, Claude Code starts one lead turn with a notice that says not
to start the task again on its own. The wait lock is a flock (`wait::waiting_for_message`), so it is free as soon as the
wait dies, and `deliver::hand_back_lost_waits` gives back the messages a dead wait had taken. But nothing noticed that
the lead should be in a background wait and was not: the job stopped silently. On 2026-12-08 a lead reopened after a
Mac restart went idle with no wait, and nobody noticed.

## Decision

- The lead's Stop hook (`hook::idle_without_wait`), when nothing is unread, blocks with one reason when all hold:
  - no wait for messages holds the wait lock (`wait::waiting_for_message`);
  - the lead's next step is the background wait or land (`guide::lead_bg_cmd`);
  - no question or final of the job waits for the banto (`message::unanswered`).
- The reason gives the command to run again with Bash run_in_background, with the absolute path of the installed `bnt`
  (`<HOME>/.local/share/banto/bin/bnt land --timeout 1800`, or `wait … --timeout 1800`; the command part is the same
  text `bnt next` gives, read back by `wait::bg_cmd_of`, the inverse of `wait::bg_form`). It says that the notice not
  to start it again does not apply to this step.
- Span: one block per wait span. A span starts each time a wait or a land takes the wait lock: `wait::hold` sets the
  modification time of the wait's mark file, and `wait::wait_span` reads it. The hook keeps the span it told in the
  meta key `hook_stop_idle:<bind>`. A Stop right after the block, with no wait run since, passes, so a lead that cannot
  run the command is not looped; once a new wait runs and dies, the next Stop blocks again.
- The Stop hook must return within 100 ms, so `guide::lead_bg_cmd` reads the ledger only: it runs the same
  `lead_step` as `bnt next` with no stopped or held workers and no PR read (no hc, gh or git). A job the ledger knows
  as merged (`approval::merged_head`) is left out, since its steps after the merge are the lead's own.
- Model: `spec/Mail.qnt` gets the step in `AgentStop` (a lead whose next step needs a wait, `owesWait`, with no wait
  lock is blocked once per span, `nudged`), the property `IdleWithoutWaitIsNoticed` and the broken variant
  `MailIdleUnseen` (`IDLE_UNSEEN`).

## Options not chosen

- A mark that a wait writes at its start and clears at its normal end (a killed wait leaves it): it finds exactly the
  killed wait, but not a lead that never started one after a restart, and it does not say which command to run.
- The full `bnt next` in the hook (`guide::lead_next_of`): it asks hc for every worker and gh for the PR, which does
  not fit in 100 ms.
- A span made of the job's last event and message: a chatty worker would change it during the block turn, and the
  lead could be blocked again and again.
- A timer or the watcher that wakes the lead: more moving parts; the Stop is the moment the lead goes idle.

## Unverified

- Without the hc and PR reads, the hook can block where the full `bnt next` would show the lead's own step: a worker
  that stopped without a report, a worker held on a permission or its usage limit, and a PR after merge-wait whose
  change is not in the ledger yet. The block is once per span, and the land the lead runs returns at once with the
  real step.
- That Claude Code's task notice turn after a killed background shell ends with a Stop the hook sees (the model
  counts that turn as an `AgentTurn`).
