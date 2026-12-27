# Go on without asking, with a record, a way back to asking and a digest

Date: 2026-12-27. PR: #<n>

## Context

The user approved every merge and answered questions that had one sensible answer. The user wants to take `main-merge`
and `other-decisions` off the always-ask list and be asked only for exceptions
(`20261227-content-exceptions-before-merge.md`). The gates of the merge were ready for that, but the rest was not: leads
still posted a final only to end a job, nothing said why nobody was asked, the user had no quick way back to being asked,
and nobody told the user afterwards what went in.

## Decision

Going on to the merge (`src/mergeask.rs`, `src/cli/land.rs`, `src/guide.rs`):

- When the merge needs no approval, `bnt land` goes on from the PR to the merge in the same run, with no final. It gives
  the merge only at a head whose integration verify passed and that was pushed.
- A merge step that goes on without an approval writes a `go` row in events, in the transaction of its own event: the
  head, the base commit, the commit of `bnt.toml`, the version of `bnt` and the PR. When the user approved the merge
  though nobody had to ask, the row names that answer (`by_user`).
- The decision on a new feature can be in a decided info (`bnt post info --decided`), since there may be no final.

Asking about everything again (`src/askall.rs`):

- `bnt go off [--job <job>]` makes every item of the always-ask list count as asked, for all jobs or one. The banto, the
  screen and a lead (its own job) may turn it on. Only the banto ends it, with words the user typed after it
  (`bnt go on --said`).
- It turns off every auto-merge that no approval of the user covers. A merge step reads the state again when it writes its
  `go` row, so a step that was on its way stops or is undone. A delegated approval passes nothing while it is off.

Nobody is asked for nothing (`src/cli/post.rs`, `src/lifecycle.rs`), while `other-decisions` is not asked:

- `bnt post question` needs a needed approval or `--why hand|start|banto`; `--why start` passes once per job, before the
  first worker. `bnt post final` needs a needed approval. Otherwise exit 5, and nothing is posted.
- An open question holds a merge that no approval of the user carries.
- `bnt finish done --result success` without an answered final needs finished work: every task merged or cleaned up, and
  the integration branch in the base.
- `bnt finish hold` is refused while `bnt go off` stopped the merge and the lead has not asked for it.

The digest (`src/digest.rs`):

- With the user's first message of a local day, the hook `user-prompt` gives the banto what happened since the last digest:
  the changes merged without an approval (1, 2, 3, …), the decided infos (A, B, C, …) and how many questions went to the
  user. `bnt digest` shows the last one again. At most 10 of each, then a count and the command.
- A change counts when the ledger knows its merge, and once per PR (or once per head without a PR). It is unasked when the
  step that last turned the merge on names a `go` row without `by_user`. For a merge into the base, an approval of the
  user that was given at the merged head counts too.
- When `bnt go off` stops a step that GitHub was faster than, the step has no `go` row, but nobody approved the merge. The
  event of the step says so (`stopped`), and the digest lists the change.
- A digest is an events row with its items, so the numbers do not move. The first look of a day with nothing to list
  writes a row too and says nothing; what comes later that day is in the next day's digest.
- Two hooks at once: the look and the row are one write transaction. A hook that is stopped before it printed: the hook
  writes `digest-told` after printing, and a digest without it is made again, with a later message, once 30 seconds have
  passed. When only that last write is lost, the user gets the items a second time; that is better than never.
- It is context of a message that the user sent anyway: it wakes nobody, and a ledger that is locked for more than 50 ms
  only moves it to the next message.
- The first digest of a ledger lists every merge with a `go` row, but choices and questions of the last 7 days only.

The ledger schema and the JSON version stay as they were: the new facts are events rows.

### Guide changes

- `banto.md`: run `bnt go off` when the user says to ask again, and how to end it. Only the banto reads what the user means,
  so no command, hook or check can do it.
- `banto.md`: bring every question to the user except one with `Why banto:`. The sorting moved into the command; passing
  the question on is done by the banto itself.
- `banto.md`: tell the digest in the user's language with its numbers, and make a job of "undo 2". The hook gives the text;
  the translation and the meaning of the reply are the banto's.
- `lead-merge.md`: ask again for the merge only when it needs an approval. It is a judgment before a command runs; the
  command refuses a final that nobody needs.
- `lead-decision.md`: the draft of `bnt land` comes only when an approval is needed, `post question` and `post final` refuse
  what needs nobody, and the next candidates go in the body of `finish done` without a final. It explains output, and the
  body is written before the command sees it.
- `lead-finish.md`, `lead-start.md`: "final" became "the final or the body of finish done", for the same reason.
- `lead.md`, `lead-start.md`, `lead-workers.md`, `ask-rules.md`: "ask with a question" names the command and its `--why`
  word. The command cannot choose the word for the lead.

## Options not chosen

- A final for every merge, answered by the banto: it keeps the wait and tells the user nothing.
- Edit the config to ask about everything again: slow on a phone, and it does not stop an auto-merge that is on.
- A digest by a timer or a waking message: it wakes the banto and costs a turn while the user is away.
- A new ledger table for the digest: it raises the schema for one row a day.
- Mark the digest as told before printing it: a hook that is stopped in between would lose the items.
- Start an undo from the digest by itself: which change to turn back, and how, is the user's word and a job of its own.

## Unverified

- GitHub can still merge between `bnt go off` and the end of its turn-off, because gh cannot run in the ledger transaction.
- A PR that is merged after its job was closed is in no digest: only `bnt next` of the lead (or the serial path) writes
  the merge in the ledger.
- Whether the word of `--why` fits the question, and whether the words of `--said` mean "go on", is not checked.
- The digest was not tried with a real conversation, neither in a terminal nor on the Agent SDK host.
