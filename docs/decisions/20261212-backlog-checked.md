# bnt backlog checked clears a maybe-done mark of an item that stays open

Date: 2026-12-12. PR: #<n>

## Context

`bnt backlog list` marks an open item with `maybe-done=<jobs>`: the jobs that ended with success since it was added and
name it as `B<n>` without closing it (`20261210-stale-queue-check.md`). The banto reads those jobs and closes the item if
they did it. When they did not, there was no way to say so. On a real ledger 2 of 29 open items were marked, and neither
could be closed after reading the jobs. Such marks stayed for good and made new ones easy to miss.

## Decision

### The check names the jobs

- `bnt backlog checked <B> <job>[,<job>…]` (banto only, like `backlog close`) says "I read these jobs, the item stays
  open". The names are the ones `maybe-done=` prints, so they can be pasted.
- It writes one event (ev=`backlog`, op=`backlog-checked`, data `{id, jobs}`) and nothing else: the item's state and hold
  do not change, and there is no ledger schema change. `jobs` has only the jobs that were not checked before.
- `backlog list` and `maybe_done_by` of `backlog list --json` leave out the checked jobs of that item. The same job still
  marks other items, and a job that ends later still marks this one. A done job cannot be reopened, so its name is
  enough and no time is compared.
- A name that is not a maybe-done job of the item: exit 2, and the fix gives the jobs that mark it now. All given jobs
  checked already: exit 7. An item that is closed, dropped or not there is refused as `backlog hold` refuses it. Nothing
  is written on a refusal.
- The `Next:` line of `backlog list` and the finish info give both ways on: `backlog close` or `backlog checked`.
- The checked pairs are read once per command, not per item.

### An item with no project is still checked against every project

No code change. An item added by hand has no project, so a job of any project that names `B<n>` marks it. 18 of the 29
open items have none, so leaving them out would lose the right marks too: one such item had two marks, one of them right.
The cost so far was one wrong mark, and `backlog checked` now clears it.

## Options not chosen

For the check:

- Check all current marks at once: a job that ended between the banto's read and the command would be hidden unread.
- Check by time, or a flag on the item: it hides jobs nobody read, or needs a schema change.
- Let `backlog keep` clear the marks: keep means "new to kept", and it would get a second meaning.
- Drop the marks of jobs that only mention the item: the text cannot tell "does B94" from "mentions B94".

For items with no project:

- Do not check them: see above.
- Assume one project for them: it is a guess.
- Add a project column to the backlog table: a schema change for one wrong mark.

## Unverified

- Whether the banto runs `backlog checked` each time it leaves a marked item open.
