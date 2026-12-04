# One rework past the limit after the banto's answer

Date: 2026-12-04. PR: (this PR)

## Context

`bnt post rework <task>` refuses the third rework (`REWORK_MAX`, exit 5) and tells the lead to ask the banto with
`bnt post question` whether to stop or go on. When the banto answered "go on", there was no way to send that rework:
the limit refused it again.

## Decision

- `bnt post rework <task> --answered <question ID>` sends one rework past `REWORK_MAX`. The ID must be a `question`
  message of the same job with an `answer` message that refers to it (`messages.ref`). The flag is parsed once in
  `cmd_post_rework` into `workers::QuestionId`.
- The rework is counted (`tasks.rework` goes up) and an events note `op=rework-over-limit` records the task and the
  question ID. That note makes the answer good for one rework only: a second rework with the same ID is refused (exit 5),
  and so is an ID that is not a question of this job or has no answer yet. Each refusal has a fix line.
- Without `--answered`, the rework past the limit is refused as before. Below the limit, and for answers to the worker's
  questions (`ANSWER_MAX`), `--answered` is not read.
- The Guard's fix text in `rework_tx` and the Ask step of `bnt next` name the way on. `REWORK_MAX` is defined once in
  `src/workers.rs`; `src/guide.rs` re-exports it.
- No Quint model holds the rework count or limit (JobLife, Mail and Approval do not), so no model changes.

## Options not chosen

- Reading the banto's answer text ("go on") to decide: a judgment in free text; the question ID is a typed input.
- Letting any answered question of the job pass without the ID: one answer could let many reworks through, and the lead
  could not say which decision it follows.
- Raising `REWORK_MAX` or making it a config value: the limit is there to bring the banto in; the answer is the gate.

## Unverified

- Whether the banto's answer said "go on" is not checked by `bnt`; the lead names the question it follows.
