# lead: while waiting for workers and reviewers (bnt)

Read this in the workers and blocked phases of `~/.local/share/banto/bin/bnt next` (workers waiting for permission, questions, checks, reworks). The core is `~/.local/share/banto/lead.md`.

## A worker or reviewer waiting for permission
- You may cancel: see the screen with `hc read <terminal>`, and if it is destructive, `hc interrupt <terminal>` (same as Esc = No)
- When you cancel a worker, tell what to avoid and how to redo with `cat instructions.md | ~/.local/share/banto/bin/bnt post rework <task>`. Follow-up instructions while working use the same way. Instructions before the report and answers to the worker's questions are not counted as a rework, and together they are up to 3 times per task (the 4th is a question). Follow-up instructions after the report counts as a rework (if more than 2, a question). Do not send by hand with hc send
- When a message you sent is no longer needed (you drop the task it is for, post the question again, and so on), withdraw it with `~/.local/share/banto/bin/bnt withdraw <ID> --reason '<reason>'` (only open messages you sent in your own job. `~/.local/share/banto/bin/bnt cleanup` withdraws by itself the unread messages to the workers and reviewers of the tasks it cleaned up)
- When you cancel a reviewer, check again with `~/.local/share/banto/bin/bnt reviewer <task> --again` (rework goes to the worker. Do not send it to the reviewer)

## When a worker asks (STATUS: BLOCKED, NEEDS_CONTEXT)
- Do not verify; read the report (land stops with `Stopped: worker-asks`, and its return or wait's carries the body. If you learned it otherwise, follow "the worker is asking" in `~/.local/share/banto/bin/bnt next` and run `~/.local/share/banto/bin/bnt inbox`)
- If you can find out, answer (`cat answer.md | ~/.local/share/banto/bin/bnt post rework <task>`. Not counted as a rework. Up to 3 times together with instructions before the report)
- If you cannot decide yourself whether it hits always-ask, ask the banto with a question and pass the answer by rework. For a report with no STATUS line, ask for a rewrite by rework (this counts as a rework)

## A worker stopped without reporting (when you are told)
- Decide among letting it go on, relaunching, stopping and waiting, from the screen and the task's state. When wait's return or next's guidance shows "stopped without a report", follow the steps there: see the screen with `hc read <terminal>`; to let it go on, `~/.local/share/banto/bin/bnt post rework <task>`; to relaunch, `hc kill <terminal>` then `~/.local/share/banto/bin/bnt worker <task>`; to stop, `~/.local/share/banto/bin/bnt cleanup --discard <task>`
- If the screen is only waiting for background work such as VERIFY, wait with the background wait (`~/.local/share/banto/bin/bnt wait --timeout 1800` once with Bash run_in_background)
- Silence, a timeout, or not being able to tell whether it is alive does not alone mean it is finished, nor that you may rebuild it on your own. Decide by bnt's state (the report, the finished mark, the judgment of `bnt reopen`) (for workers and reviewers, decide by wait's return and next's "stopped without a report" guidance)

## What a rework says
- Do not trust the report; look at Out of scope and Forbidden at the end of the verify result (`bnt land` runs `~/.local/share/banto/bin/bnt verify <task>` and shows the marks when it stops with `Stopped: rework`. If the worker's report step passed at the same clean HEAD with the same VERIFY, bnt marks it passed without running. To run again, `--again`). Read the diff only when they show something (check Unchecked words by eye)
- The worker's report message is a summary when the kind is repo or machine and STATUS is DONE (the STATUS line and the sections whose heading contains STATUS, VERIFY, ASSUMED, CONCERNS or QUESTION, or the old Japanese words still read: 未確認, 前提, 懸念, 推測. If none, the first 40 lines). When you need the full text to check the diff or as grounds for a rework, read the report path on the first line of the message. For other than DONE, and for scratch and external, the full text comes
- Write a rework with which ACCEPTANCE is not met, and concrete input and result. Do not send a rework for style or naming preferences
- Someone else's text you copy into a rework (a review comment, a log, an issue body) goes in a file passed with `--external-file <path>` (bnt wraps it as external text after your words)
- Up to 2 reworks. The 3rd time, ask the banto with a question
- After you send a rework or follow-up instructions after a report, until the worker reads it with `~/.local/share/banto/bin/bnt inbox`, `~/.local/share/banto/bin/bnt next` waits with "the worker has not read the follow-up instructions", and `~/.local/share/banto/bin/bnt merge` refuses too. If the worker's terminal has ended, relaunch with `~/.local/share/banto/bin/bnt worker <task>`
- A rework to a merged task makes bnt undo the merged mark. Once it reports again, `~/.local/share/banto/bin/bnt land --timeout 1800` (as `~/.local/share/banto/bin/bnt next` says) verifies and merges it again (do not go to the integration verify until all are merged again)

## After verify
- Do not merge a task of a job with no integration branch (scratch, external). When verified (the report is DONE and verify passed; land stops there with `Stopped: phase`), close it with `~/.local/share/banto/bin/bnt cleanup <task>`
