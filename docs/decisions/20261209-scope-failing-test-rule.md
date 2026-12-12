# Show the new-test rule only to tasks that ask for a test

Date: 2026-12-09. PR: #146

## Context

The worker's `bnt next` showed "Make sure a new test fails before the change" for every task. Research, survey and
docs tasks got it too, although they add no test. The article "Unhobbling agent harnesses"
(claude.dev/blog/unhobbling-agent-harnesses) says to drop check rituals that do not fit the task: a rule that does
not apply costs attention and makes the rules that do apply easier to skip.

`share/docs/brief.md` already tells the lead to ask for tests in ACCEPTANCE, so ACCEPTANCE is where a brief says
whether the task adds a test.

## Decision

- `worker_rules` in `src/guide.rs` reads the task's brief (`jobs/<job>/briefs/<task>.md`, parsed with
  `crate::brief::parse`) and shows the new-test sentence only when ACCEPTANCE has the word "test" or "tests" (any
  case, as a word). One plain function, `asks_for_test`, makes the choice.
- When the brief is missing or does not parse, the sentence is shown as before.
- "Run the VERIFY target tests first" and the NEEDS_CONTEXT rule for already broken tests stay for every task.
- The static `bnt help worker` text says the new-test rule is for tasks whose ACCEPTANCE asks for a test.
- No new brief field, option or SCHEMA change.

## Options not chosen

- A new brief field such as `TESTS: yes`: one more field for every lead to fill and the parser to check, while
  ACCEPTANCE already carries the same request.
- Asking the lead to mark the task in another way (a flag on `bnt worker`): a step a lead can forget, against
  "Deterministic first".
- Keep the rule for every task: research tasks keep getting a rule that does not fit them.

## Unverified

- How often an ACCEPTANCE that needs a test does not use the word "test" (for example "a check that fails when
  ..."); such a task loses the sentence. The worker guide (`share/docs/worker.md`) still has the rule under "Add only
  one that ...".
- A word match can also fire on ACCEPTANCE lines that only mention tests (for example "existing tests pass"); then
  the sentence shows as before.
