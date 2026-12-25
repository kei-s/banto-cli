# lead: while waiting for workers and reviewers (bnt)

Read this in the workers and blocked phases of `bnt next` (workers waiting for permission, questions, checks, reworks). The core is `lead.md`.

- Never answer a permission prompt of a worker or reviewer; `bnt next` shows how to look at it and cancel it
- Follow-up instructions to a working worker go with `cat instructions.md | bnt post rework <task>` too
- When a message you sent is no longer needed (you post the question again, and so on), withdraw it with `bnt withdraw <ID> --reason '<reason>'`

## When a worker asks (STATUS: BLOCKED, NEEDS_CONTEXT)
- If you can find out, answer. If it hits always-ask, or you cannot decide whether it does, ask the banto with a question and pass the answer on with `bnt post rework <task>`

## A worker stopped without reporting
- Choose among the steps `bnt next` shows from the worker's screen and the task's state. If the screen is only waiting for background work such as VERIFY, wait
- Silence, a timeout, or not being able to tell whether it is alive does not alone mean that it is finished, nor that you may rebuild it. Decide by bnt's state (the report, wait's return, next's "stopped without a report")

## What a rework says
- Do not trust the report: `bnt land` runs VERIFY again unless bnt recorded a pass at the same clean HEAD. Look at Out of scope, Forbidden and Unchecked words in the verify result (they also show in the `Tasks:` lines of the final draft). Read the diff only when Out of scope or Forbidden lists paths, and check Unchecked words by eye
- Write which ACCEPTANCE is not met, with concrete input and result. Do not send a rework for style or naming preferences
- Someone else's text you copy into a rework (a review comment, a log, an issue body) goes in a file passed with `--external-file <path>` (bnt wraps it as external text after your words)

## After verify
- A task of a job with no integration branch (scratch, external) is not merged. When it is verified, close it with `bnt cleanup <task>`
