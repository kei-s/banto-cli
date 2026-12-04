# The lead's next follows the answer to its declaration info

Date: 2026-12-04. PR: #79

## Context

A declare that widens the scope posts a declaration info to the banto, and the banto answers it with
`continue` or `hold and end` (`names::DECLARE_ANSWERS`, `share/docs/banto.md`). The lead read the answer in its inbox,
but `bnt next` did not change: after "hold and end" it still showed the next worker or the final, so stopping
depended on the lead reading the answer text and remembering the step.

## Decision

- `message::DeclareAnswer { Continue, HoldAndEnd }` is the answer, and `DeclareAnswer::parse` is the one place that
  reads an answer body: the first non-empty line, trimmed, equal to one of `names::DECLARE_ANSWERS` with ASCII case
  ignored. The relay line of an SDK ask on a declaration info (`src/ask.rs`) reads its chosen option with the same
  function.
- `message::last_declare_answer` gives the banto's last answer to a declaration info of the job's lead (latest answer
  message whose ref is a declaration info by `message::is_declare`), counting only answers after the job's last
  transition to held.
- In the lead's next, after unread messages and the closing, awaiting-final and waiting states, a last answer
  `HoldAndEnd` gives the phase `declare-hold`: "stop the work and `cat notice.md | bnt finish hold --result abort`"
  (help `finish`, guide `lead-finish.md`). A `Continue` answer, or an answer that is not one of the words, changes
  nothing.
- "Not yet acted on" comes from what the ledger holds: while the job is held or done, next returns the closed step
  before this check; after a reopen, answers older than the last `transition` event to `held` are not counted. No new
  ledger column or event.

## Options not chosen

- Mark the answer as acted on with a new event: the job state and the hold transition already say it.
- A line in `share/docs/lead.md`: the step names the command, so no guide change.

## Unverified

- The reopen case (an answer before the last hold is not counted) is not covered by a test.
- An answer and the hold transition written in the same millisecond: the answer is not counted.
