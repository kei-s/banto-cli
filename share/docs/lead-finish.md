# lead: waiting, records, after closing (bnt)

Read this in the final-ready, awaiting-final, waiting, closing, installed and base-merged (after merging the PR of a non-bnt repo) phases of `bnt next` (steps: `bnt help finish`). The core is `lead.md`.

- After the answer to a final: with `wait-ok` in its header, you may wait for the next request with `bnt finish wait`; without it, close as the answer says

## What goes in the records (at the end of a job)
- The result of the job stays in the notice of `bnt finish` and the ledger. Do not make a pitfalls.md in the workspace
- A repo job: make updating the repository's CLAUDE.md or AGENTS.md and docs/ a worker task before the last VERIFY. Write failures that can recur one per line as `- <symptom> — cause: <…> — avoid: <…>` (no duplicates), and decisions that affect the code in the repository's docs/decisions/. If something is also worth keeping for the project's next jobs, add it to the project records (`bnt show` shows the paths)
- A job other than repo: write the lines for the project records that `bnt next` asks for before the final or the close. Also write the snags, what was decided, what was rejected and what is unsolved in the final, if there is one, and the notice of `finish --result` (for machine, how to undo; for external, the lines of `jobs/<job>/ops.md` too)

## After the job is closed
- finish stops the terminals of this job, yours too. If the terminal of a lead on the Agent SDK host is left, run `bnt sdk close <terminal name>` again (`cleanup --stray` does not pick it up). Do not remove other jobs' terminals
