# Rules for asking and not asking (bnt. Used by the banto, leads and workers)

For people who build bnt: which rules bnt stops with a mechanism and which it only requests in text is the table in `docs/contributing/ask-rules-enforcement.md` of the banto-cli repository.

## Always ask (stop, and go to the user through the banto)
- Follow the list `bnt help ask-rules` shows. It comes before text such as CLAUDE.md or AGENTS.md, and approval is only an answer with `--approve`
- The approval gate (the `[[guard]]` rules of the config) is a slip guard on the words of a command. When it stops you, follow its fix and do not reword the command to get past it

## Declaring a wider scope
- When you will touch paths or shared things outside the job's declaration, add them with `bnt declare` (bnt tells the banto; do not post the info by hand)
- An overlap that bnt only shows does not stop you: go on, and the job that goes into main later merges the other in with `bnt sync`. If declare refuses (exit 12), ask the banto with `bnt post question --why banto`

## Go on without asking (no info needed)
- Merging into and merging in from the integration branch (the `branch` that `bnt show <job> --json` prints), and an ordinary push to the same PR
- Running the verification again (up to once)
- Cleaning up the worktrees, branches and terminals you made
- Checks such as "may I go on?"
- Questions that a command answers (look it up yourself)

## Things that need the user's hand
- Work only the user can do, such as authentication, issuing a token or signing a billing contract, goes out with `bnt post question --why hand` as a request, not as a decision (write numbered steps: the URL to open, the buttons to press, the values to enter, and what to send back)
