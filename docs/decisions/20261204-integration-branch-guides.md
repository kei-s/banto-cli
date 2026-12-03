# The guides name the integration branch as jobs.branch

Date: 2026-12-04. PR: #55

## Context

Since [20261204-integration-branch-name.md](20261204-integration-branch-name.md), `bnt start --branch <name>` sets the job's integration branch (`jobs.branch`); without it the name is `banto/<theme>` as before. The shipped guides still said the integration branch is `banto/<theme>`, so a lead of a job with a given name could read the ask rule as if it did not cover its own branch.

## Decision

- The guides name the integration branch as the job's `jobs.branch`, with `banto/<theme>` as the default. Only the name is corrected; no rule is added or removed.
- Task branch mentions (`banto/<theme>--<task>`) stay as they are: worker task branches did not change.

### Guide changes

- `share/docs/ask-rules.md`, "Go on without asking", the line about merging into and merging in from the integration branch: the parenthesis with `banto/<theme>` becomes "(the job's `jobs.branch`; `banto/<theme>` unless `bnt start --branch` gave a name)".

It cannot be a command, a hook or a check: it corrects a name in existing text. The guide states which branch the ask rule covers, and the code (the push guard, merge, sync) already reads `jobs.branch`.

## Options not chosen

- Drop the branch name from the line and write only "the integration branch": a lead would not know where the name comes from or that a given name is covered too.
- Also change the task branch mentions in `share/docs/brief.md` and `share/docs/reviewer.md`: they are worker task branches, which keep the `banto/<theme>--<task>` name.

## Unverified

- Whether a lead reads the corrected line differently in practice has not been checked with a real job.
