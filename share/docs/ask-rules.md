# Rules for asking and not asking (bnt. Used by the banto, leads and workers)

For people who build bnt: which rules bnt stops with a mechanism and which it only requests in text is the table in `docs/contributing/ask-rules-enforcement.md` of the banto-cli repository.

## Always ask (stop, and go to the user through the banto)
- Follow the list `~/.local/share/banto/bin/bnt help ask-rules` shows (it also says how an item is removed in the user's config, what to do for a removed item, that the list wins over CLAUDE.md or AGENTS.md, and that only an answer with `--approve` is approval). Leads, workers and reviewers get the same list at the start of a session (also after compact); the banto gets it at the end of `bnt inbox`
- Workers also ask the lead about changing SCOPE (report BLOCKED)
- Write user-facing text (questions and decisions for the banto, final, the QUESTION of a report) in the language of the `User language:` line bnt puts in (SessionStart, the start text, the banto's inbox)
- For an operation that hits an approval gate (the `[[guard]]` rules of the config; the kinds are the names under "Always ask" above), the PreToolUse hook stops it. For leads, workers and reviewers, it denies unless the job has an answer with `--approve <kind>` (workers and reviewers raise BLOCKED, leads ask for `--approve <kind>` with a question); for the banto, it asks every time. It is a slip guard on the words, so when it stops you, do not reword the command to get past it

## Declaring a wider scope
- Declare with `~/.local/share/banto/bin/bnt declare`. From the second time on, it adds to the current declaration (paths and shared you did not give stay. Only to replace them, `--replace`). For a declare that widens the scope, bnt posts a declaration info to the banto (do not post the info by hand). bnt only tells about overlapping declarations and does not stop them (overlapping paths and shared between kind repo jobs go through, and the one that goes into main later merges in with `bnt sync`)
- It stops only for overlaps that involve a kind other than repo: declare refuses with exit 12. Then ask the banto with a question (the source of truth for which overlaps stop is the output of `bnt declare` and `bnt help`)

## Go on without asking (no info needed)
- Merging into and merging in from the integration branch (the job's `jobs.branch`: the `branch` that `bnt show <job> --json` prints), and an ordinary push to the same PR
- Running the verification again (up to once)
- Cleaning up the worktrees, branches and terminals you made
- Checks such as "may I go on?"
- Questions that a command answers (look it up yourself)

## Things that need the user's hand
- Work only the user can do, such as authentication, issuing a token or signing a billing contract, goes out with a question as a request, not as a decision (write numbered steps: the URL to open, the buttons to press, the values to enter, and what to send back)
