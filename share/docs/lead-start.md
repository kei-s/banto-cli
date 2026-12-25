# lead: start, task split, briefs (bnt)

Read this in the start phase of `bnt next` (no tasks yet). The core is `lead.md`.

## Task split and waves
- One task is complete on one branch and small enough to check with one VERIFY
- Put tasks that touch the same files or depend on results in a later wave. Do not move a task to an earlier wave only because `bnt worker` refuses it
- Hand an investigation to a worker when it needs a worktree or runs commands that change something, takes long, or can run beside other work. Do a small read-only lookup yourself (a few files, one document, one command) when you need it for the split, a brief, an answer or a decision, because a brief, a session and a report cost more than the lookup
- Code changes always go to a worker, however small, because verify and merge check the head of a worker's branch. Checking a task's diff in depth is the reviewer's work (`REVIEW: yes`)
- If the plan raises the major of the ledger SCHEMA or changes the ledger's shape or location, raise it to the banto with a question before starting the work (the banto sets the order with other jobs)
- machine and external: run the tasks in series
  - machine: keep the commit and how to undo on a dedicated branch or a copy before the change, and write how to undo in final. If the repo is outside git, there is no worktree, integration branch, sync, PR or install (`bnt merge` only records); the worker changes the repo in place, and `bnt worker` backs up only the files that match the SCOPE `Paths:`, so name there every file that will change
  - external: after each operation, write one line in the workspace's `jobs/<job>/ops.md` at once, with the job name, the operation, how to undo it and the result
- scratch: does not touch code; the output goes in reports/. The Bash of its workers and reviewers is a read-only allowlist (no python3, awk, loops or commands that write). If the research must count, measure or try commands, ask the banto with a question for a job of kind machine or repo
- If you decide not to use a brief you wrote, drop it with `bnt task drop <task> --why '<reason>'`; until then `bnt next` counts it as a task to launch

## Briefs
- Write in the form of `~/.local/share/banto/brief.md`. The worker does not read records outside the repository and briefs/, so summarize into NOTES the project's goals and conventions and the related record lines that `bnt next` shows in this phase
- Someone else's text you would copy into NOTES (an issue body, a log, a message) goes in a file passed with `bnt worker <task> --external-file <path>` (bnt wraps it as external text)
