# Token use per role and job in bnt-stats

Date: 2026-12-09. PR: #<n>

## Context

Changes such as shorter guides or more delegation should lower the tokens the agents use. There was no number to
check this: `bnt-stats --cache` counts only prompt cache misses, and the output tokens were not read at all.

## Decision

- A flag on `bnt-stats`, not a new command: `--tokens` reuses the session walk of `--cache` (the sessions in
  term_sessions and convs, now with their job column) and the turns read by `agent::usage_turns`.
- `UsageTurn` gets `output` from `usage.output_tokens`. Claude Code writes several lines for one message id and the
  output grows over them, so the largest of the lines is taken. Input and cache counts stay those of the first line.
- The unit to compare is the total per job (total / jobs with turns). Raw totals depend on how many jobs ran in each
  side, so they do not show the effect of a change.
- `--split <when>` divides the period by a local time or by an installed version. The version's time is its first
  `install` line with result `ok` in the release history that `bnt self install` writes, so no new record is needed.

## Options not chosen

- A `bnt` version stored per job in the ledger: a SCHEMA change, and a job can run across an install.
- Reading ccusage or another tool: a new dependency, and it does not know the roles and jobs of `bnt`.
- Cost in dollars: prices change; token counts stay comparable.

## Unverified

- The output of a turn assumes the largest `output_tokens` among the lines of one message id is the final one; this
  was read from real records, not from a written format.
- Codex sessions are counted as not found (their usage is not read yet).
