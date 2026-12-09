# The placed report does not say DONE, and a lead's verify before the report says so

Date: 2026-12-09. PR: #139

## Context

In one job the lead started `bnt wait` in the background, and 5 seconds later, with no new input, its model assumed the
worker had reported. No tool sent a notice: the ledger had no report yet. Two outputs of `bnt` fed the wrong belief:

- The report file that `bnt worker` places at launch (`reportdoc::template`) started with `STATUS: DONE`, followed by
  BRANCH and HEAD. Read before the worker wrote anything, it looked like a finished report.
- The lead then ran `bnt verify <task>`. It failed (the worker's output did not exist yet) and said "Next: read the log
  and fix it". The lead sent a rework that said the report claimed VERIFY passed.

## Decision

- The template's STATUS line holds the placeholder (`STATUS: (unfilled)`). `bnt report` already refuses a report whose
  STATUS is not DONE, BLOCKED or NEEDS_CONTEXT, so a worker that leaves it as placed is refused with the fix that names
  the three words. Workers that fill the template as before still pass.
- When the lead (any actor that is not the worker) runs `bnt verify <task>` and the worker owes a report in the current
  round, the output says that the worker has not reported yet and that the run checked work in progress, and the Next
  line (and the fix of a failure) says to wait for the report with `bnt wait`. The exit code does not change. "Owes a
  report" is `workers::report_due` (no report since the launch or the last rework or answer), the same judgment the Stop
  hook uses for "stopped without reporting". This also covers a verify that is skipped because the same HEAD already
  passed.

## Options not chosen

- Refuse a lead's verify before the report: a lead may want to look at work in progress, and the exit code would change
  for callers such as `bnt land`.
- Leave `STATUS:` empty in the template: the refusal is the same, but `(unfilled)` is the mark the worker already
  replaces in the other fields.
- A retry, a sleep or a new timer before verify: the problem was a wrong belief, not timing.

## Unverified

- Whether a lead model reads the new line and waits in a real job (only the output was tested).
