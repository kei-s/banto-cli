# A reviewer's terminal name is as long as its worker's

Date: 2026-12-08. PR: #<n>

## Context

A reviewer's terminal was named `bnt-<short>-<task>-reviewer`: 9 characters more than its worker's `bnt-<short>-<task>`.
`hc run` takes at most 32 characters, so with `REVIEW: yes` the short and the task had to stay within 19 characters,
and `bnt worker` refused a task whose worker name fit but whose reviewer name did not
(`20261208-term-name-limit.md`). On 2026-12-08 three jobs could not start their reviewer and took detours.

## Decision

- A reviewer's terminal name is `bnt-<short>_<task>`: the worker's name with `_` (`names::REVIEWER_TERM_SEP`) in place
  of the `-` between the short and the task. `context::JobTerm::name` stays the one place that builds it.
- A short and a task are lower-case letters, digits and hyphens, so they never hold `_`. The reviewer's name has the
  same length as its worker's (it fits whenever the worker's fits), is never a lead's or a worker's name, and two
  reviewers differ (the `_` splits the short from the task in one way only).
- `bnt worker` no longer checks the reviewer's name (`workers::review_term_fits` is removed). `workers::term_fits` still
  checks the worker's name, and the reviewer's name through the same launch check (it always passes for a new name).
- A reviewer opened before this keeps its `...-reviewer` name in the ledger; `context::job_term` reads the newest terms
  row of the role, so it is still found. The keys of `wait::worker_terms` (`<task>-reviewer`) are not terminal names
  and do not change.

## Options not chosen

- A reviewer prefix of the same length as `names::TERM_PREFIX` (for example `bnr-`): it also fits, but the prefix is
  what tells bnt's terminals from those of another orchestrator on the same hc; a second prefix doubles that.
- A short suffix and a task cut with a hash: longer rule, and a cut name is hard to read and could clash.
- Keep the refusal and lower the limits: it does not let the jobs of 2026-12-08 start their reviewer.

## Unverified

- That every `hc` version accepts `_` in a name: read from the `hc run --name` help ("1-32 of a-z 0-9 - _"); the tests
  use the fake hc.
