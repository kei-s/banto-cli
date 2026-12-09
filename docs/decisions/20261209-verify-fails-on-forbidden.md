# A task's verify fails when its diff touches a FORBIDDEN path

Date: 2026-12-09. PR: #<n>

## Context

`bnt verify <task>` lists the paths of the task's diff that match the Paths: of FORBIDDEN in its brief, but the exit
code came only from the VERIFY command. A worker could change a forbidden path, pass VERIFY, and `bnt merge` and
`bnt land` took the task. The rule "do not change paths in FORBIDDEN" was a request only
(docs/contributing/ask-rules-enforcement.md).

## Decision

- When the diff of a task touches a path that matches the Paths: of FORBIDDEN and the VERIFY command exited 0, the run
  records exit 5 (`verify::RC_FORBIDDEN`, the same number as a failed guard) in `verify_rc` of tasks, in the verify-done
  event and in the end of the step. The merge guard already refuses a task whose `verify_rc` is not 0, so `bnt merge`
  and `bnt land` refuse it like any failed verify. One function (`verify::recorded_rc`) decides it from the result of
  the FORBIDDEN check in `summary_marks`.
- The summary keeps `Exit code: <the command's exit>` and adds a line that says the failure came from Forbidden. The
  log keeps the command's `# End exit` line.
- These do not change the exit code: paths out of SCOPE, "Forbidden: cannot check (...)" (no diff, the brief cannot be
  read, no Paths: on the first FORBIDDEN line), "Forbidden: none", and Unchecked words. A command that failed or timed
  out keeps its own exit code. The integration verify and the sync verify are not checked, as before.
- `NONZERO: artifact` in the brief does not change this: a forbidden hit still fails.
- The brief is read again at each verify, so a lead can fix a wrong FORBIDDEN line and verify again; there is no
  override flag.
- `bnt slot` of a worker runs the same `verify::run_in`, so a worker's own VERIFY run fails too, and a pass that the
  lead's verify carries over without running was already checked at the same HEAD.

### Guide changes

- `share/docs/brief.md`: the line on what `bnt verify <task>` shows now says that a Forbidden path fails verify and
  merge refuses the task, while out-of-scope paths do not change the exit code. The rule itself is now a check in
  `bnt verify`; the guide line only tells the lead and the worker what the check does, so that they read a failed
  verify with exit 0 in the summary correctly.

## Options not chosen

- Fail on paths out of SCOPE too: formatters, Cargo.lock and generated files often land outside SCOPE; the lead reads
  those by eye.
- A separate exit code only for `bnt verify`, without touching the merge guard: `bnt land` and `bnt merge` would still
  take the task.
- A new column for the forbidden result: the ledger schema would change, and `verify_rc` already reaches the guard.

## Unverified

- How often real briefs have a FORBIDDEN line with Paths: that a legitimate change has to touch (such a job now needs
  the lead to fix the brief and verify again).
