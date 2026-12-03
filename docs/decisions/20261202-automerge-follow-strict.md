Superseded by 20261204-pr-wait-follows-github.md

# automerge enable refuses a behind head only when the base is strict

Date: 2026-12-02. PR: #17

## Context

`bnt automerge enable` called `refuse_behind` every time: when GitHub's compare said the head was behind the base, it
refused (exit 5) and pointed to `bnt sync`. The reason in the message was "strict required checks would block it".
But many repositories do not require branches to be up to date (rulesets `strict_required_status_checks_policy` false,
or classic protection `required_status_checks.strict` false, or no required checks). There GitHub merges a behind
head without a problem, so bnt was stricter than the repository rule, and a lead had to sync for nothing. The owner
said a tool must not be stricter than the repository's rule.

`probe` already reads this rule into `strict: Option<bool>` (the held-PR wake uses it).

## Decision

- In the automerge enable path, `refuse_behind` runs only when `strict` is `Some(true)`.
- With `Some(false)` or `None` (no required checks, or the rule could not be read), behind is no reason to refuse.
  GitHub enforces its own rules on auto-merge and on the serial `gh pr merge` path.
- The help text of `bnt help` (step 4 of the lead's PR steps) says the same.

## Options not chosen

- Keep refusing always: stricter than the repository, the cause of this change.
- Refuse when `strict` is `None` too: `None` also means "no required checks", where up to date is never required.
  When the rule cannot be read at all, GitHub still refuses a merge that breaks its rule, so nothing wrong goes in.
- A config option to choose: no current caller needs it.

## Unverified

- Not run against a real GitHub repository; checked with the fake `gh` in `tests/flow.rs`.
