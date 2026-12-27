# Close two holes of going on without asking

Date: 2026-12-27. PR: #<n>

## Context

`20261227-go-on-without-asking.md` left two limits. This record closes both.

- `bnt go off` turns off each auto-merge that no approval of the user covers. When gh fails in that sweep, or in the undo
  of a merge step that was on its way, auto-merge stays on. The lead could still put the job on hold, and GitHub could
  merge the PR while nobody was asked.
- Only `bnt next` of the lead, or the serial path, wrote the merge of a PR in the ledger. When GitHub merged the PR after
  the job was closed, or after the last `bnt next`, the change was in no digest.

## Decision

A hold after `bnt go off` (`flow::left_on`, `src/lifecycle.rs`):

- While `bnt go off` is in force, a lead cannot hold its job when auto-merge or a serial wait of its PR may still be on and
  no approval of the user covers it. A question that is already posted does not lift this, because GitHub can merge before
  the answer. The refusal names `bnt automerge disable`.
- After the turn-off, the hold waits until the lead has asked the user for the merge, as after a sweep that worked. The
  same holds when `bnt automerge enable`, `bnt sync` or `bnt withdraw` turned off what `bnt go off` had left on.
- When GitHub merged the PR meanwhile, the record of the auto-merge stays and `bnt next` goes on from the merge.

The PRs of done jobs (`src/heldpr.rs`, `src/digest.rs`):

- The child that reads the PRs of held jobs (`bnt hook held-pr`) also reads the PR of a done job, and writes its merge in
  the ledger as `bnt next` does. The next digest lists the change by the rules it has already.
- Only a PR whose merge the digest would list, and whose end the ledger does not know, is read (`digest::unasked_open`). The
  digest and the reader use the same function for "went in without an approval". It goes by the events of the merge steps,
  not by `pr_head`, which a dropped record leaves empty. With no such PR, no child is started and no gh runs.
- The reading ends at a merge, at a PR that was closed without a merge (an `automerge` event `stale`), or 7 days after the
  job closed. Each PR is read every 30 minutes, also after a read that failed.
- One run reads at most one PR of a done job, after the held ones, so a slow gh delays the next read of the held jobs by one
  gh call at most (and its lookup of unknown comment authors).
- It wakes nobody and changes no job: `pr_head` stays as it was, so a reopened job goes on as before.

When each PR was last read is one meta row. The ledger schema and the JSON version stay as they were.

## Options not chosen

- Call gh in the hook of the user's prompt: it delays the answer to the user.
- Compare the git history of the base: it misses squash merges.
- List PRs that a person merged by hand on GitHub with no merge step of bnt: the user did it, so it was not done without
  asking.
- Read all due PRs of done jobs in one run: with a gh that hangs, the held jobs would wait for every one of them.

## Unverified

- The real GitHub: the tests use a fake gh.
- A merge that comes later than the last read (7 days after the job closed) is in no digest.
- `bnt go off` that comes between the look of `bnt finish hold` at auto-merge and its write, and whose sweep then fails,
  leaves a held job with auto-merge on. `bnt go off` names that PR and exits 13.
- `bnt go off` that comes while `bnt sync` runs, whose sweep fails, and after which sync turns auto-merge off itself: the
  hold passes without the question. Auto-merge is off then, so nothing is merged.
