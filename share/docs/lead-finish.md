# lead: waiting, records, after closing (bnt)

Read this in the final-ready, awaiting-final, waiting, closing, installed and base-merged (after merging the PR of a non-bnt repo) phases of `~/.local/share/banto/bin/bnt next` (`~/.local/share/banto/bin/bnt help finish`; for installed, also `~/.local/share/banto/bin/bnt help installed`). The core is `~/.local/share/banto/lead.md`.

## Waiting
- Wait for the banto's next request without closing the job (`~/.local/share/banto/bin/bnt finish wait`) only after receiving a start, request or answer with `--wait-ok`. The permission is used up by one wait
- Without the permission, ask with a question. The banto allows it with `bnt post answer <ID> --wait-ok` (a text answer "you may wait" is not read as the permission)
- The banto's answer to a final says by type whether you may wait: `--wait-ok` (wait with `finish wait`) or `--no-wait` (close as the answer says). With `--wait-ok`, the header of the answer in inbox has `wait-ok`
- While you wait for the banto (awaiting-final after the final, waiting after `finish wait`), do not end the turn: run `~/.local/share/banto/bin/bnt wait --message --timeout 1800` once with Bash run_in_background, as `bnt next` says. It returns on the banto's answer or request; when it returns with `Not yet: ` to keep your prompt cache, run it again

## What goes in the records (at the end of a job)
- The result of the job stays in the notice of `~/.local/share/banto/bin/bnt finish` and the ledger's events (`~/.local/share/banto/bin/bnt help finish`). The lead writes what follows. Do not make a pitfalls.md in the workspace
- The records for each project are `projects/<project>/pitfalls.md` and `memory.md` under the state root. At the start (phase start), `~/.local/share/banto/bin/bnt next` shows the absolute paths and the related lines, so summarize them into the briefs' NOTES. bnt does not create the files (`~/.local/share/banto/bin/bnt show` shows the paths too)
- A repo job: make updating the repository's CLAUDE.md or AGENTS.md and docs/ a worker task before the last VERIFY. Write failures that can recur one per line as `- <symptom> — cause: <…> — avoid: <…>` (no duplicates of what is already there). Write decisions that affect the code in the repository's docs/decisions/. If there is something to add to the project records, add it in the same form as below (finish warns if you forget. If there is nothing, leave it)
- A job other than repo (machine, scratch, external): before posting final, write one line of a failure that can recur in `pitfalls.md` as `- <symptom> — cause: <…> — avoid: <…>`, and one line of what was decided in `memory.md` (no duplicates of what is already there. Create them if missing. `~/.local/share/banto/bin/bnt next` shows the paths). next (final-ready, awaiting-final) and finish warn if you forget. Also write the snags, what was decided, what was rejected and what is unsolved in final and the notice of `finish --result` (for machine, how to undo; for external, the lines of `jobs/<job>/ops.md` too)
- Write next candidates in the `## Next candidates` section of final (`bnt post final` checks the format, and when it passes, they go into the backlog as new). Keep the user's own ideas in their exact words

## Workers after the job is closed
- finish stops and removes the terminals of this job's workers and reviewers. Only when some are still left, the banto's `bnt cleanup --stray` (the lead does not remove other jobs' terminals)
- finish closes the lead's terminal too. For a lead on the Agent SDK host, finish closes the host, checks that the agent ended, then removes the terminal (`cleanup --stray` does not pick up the lead's terminal. If it is left, run `bnt sdk close <terminal name>` again)
