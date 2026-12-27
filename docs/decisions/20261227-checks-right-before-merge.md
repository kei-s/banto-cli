# Every merge is checked right before it: a verified head, the readers and the reach of features

Date: 2026-12-27. PR: #<n>

## Context

Three checks could be missing at the moment of a merge:

- The head. When main-merge is removed from the always-ask list, `bnt automerge enable` asked for no approval. The check
  of the head was a part of the approval, so it went away too: auto-merge was turned on at whatever head the PR had, and
  nothing looked at whether the integration verify had passed. `bnt merge --to-base` looked at it, but it counted a run
  with rc 0 and uncommitted changes as a pass, and without the ask that was its only gate.
- The readers of the JSON version (`contract_readers`) and the reach of a new feature (reached by the config or decided
  on). Both were checked only around the final, so going on by hand, or with no final, skipped them. A raise of the JSON
  version was once merged while the screen that reads it could not, and the screen read nothing for 16 hours. The final
  is also going to be dropped for changes that need no question.

## Decision

A verified head, without the ask for the merge approval (with the ask, the default, this part changes nothing):

- `bnt automerge enable` refuses (exit 5) unless the integration verify passed at the PR head it read from GitHub, the
  head it gives to `--match-head-commit`. The check comes before the choice of the way, so it holds for auto-merge and
  the serial path. A timeout, a run with uncommitted changes and a pass at another head do not count.
- The rule is `sync::verified_at`, which the carry of an approval already used; there is no second query.
  `bnt merge --to-base` goes by it too, with the refusal it had.
- A merge approval that is in the ledger anyway does not replace the check.
- The refusal names the head and the next command: `bnt verify --integration` when the PR is at the integration head,
  else `bnt sync`.
- When auto-merge is already on at the PR head, the refusal leaves it on and says so: that head was let through before.
  When it was turned on at another head (the PR head moved outside `bnt`), nothing let the new head through, so the
  refusal turns auto-merge off, as with the ask for a changed head: `gh pr merge --disable-auto`, `pr_head` cleared, and
  a disable event with the why `unverified-head`. A serial wait has nothing to turn off on GitHub.
- `bnt sync` gets no second check of the head: it turns auto-merge on again only at the head its own VERIFY passed at.

The readers and the reach, with or without the ask:

- One function, `flow::merge_checks`, makes both checks at the head that gets merged. `bnt automerge enable` (auto-merge
  and the serial path), the turning on again in `bnt sync` and `bnt merge --to-base` call it. git and the reader files
  are read outside the ledger transaction.
- Readers: while one does not read the new version, or its file cannot be read, the merge waits: exit 16 with the reason
  `readers`. The approval stays valid, so the same command goes on once the reader is updated. A file that cannot be
  read holds too: a reader once moved its file, and passing that would skip the check without a word.
- Reach: the rule of the final, with the decision in any final or question the lead posted and did not withdraw. Without
  it, exit 5.
- When git cannot tell the versions or the diff, the merge goes on with one warning line.
- Auto-merge that is already on goes off when one of these two refuses, with a disable event (why `readers` or `reach`);
  else GitHub would merge anyway. `bnt sync` turns it off before its push as before, and leaves it off.
- `bnt post final` shows the readers and says that the merge will wait; it does not refuse for them. The "## Readers"
  section that let a final pass with a reason is gone (this changes `20261207-final-work-checks.md`). A stored final that
  has it still parses.
- `bnt land` does not stop for the readers before the final (this changes `20261202-lead-land.md`); the draft has their
  lines. After the approval, a held merge step stops it with `Stopped: readers`.
- No waiting is added: land stops at once and does not poll the reader. The lead asks the banto and waits for the answer
  as for any question.
- The JSON version is not raised: no key changes. Exit 16 still means "not done now, run it again later". The reason
  `readers` is a new word for a new case, and the stop word `readers` still says that a reader is behind.

`spec/Approval.qnt`:

- `ASKS_MERGE`, the property `UnaskedMergeIsVerified`, the instance `ApprovalNoAsk` and the broken variant
  `ApprovalNoAskUnverified` (the code before this change).
- `READERS` (a reader can fall behind and be updated), the property `ReadersReadBeforeMerge` for every way to merge, and
  the broken variant `ApprovalReadersAtFinal` (the check only at the final).

## Options not chosen

- The check of the verified head with the ask too: the user approves a head the final shows, and that path should not
  change here.
- Run the verify inside `automerge enable`: `bnt verify --integration` and `bnt sync` already do it, with the slots and
  the waits.
- Turn auto-merge off on every refusal for an unverified head, also at the head it was turned on at: it was turned on
  with an approval.
- Refuse the final for the readers too: it stops a question to the user for something the user need not decide.
- Keep a way to pass the readers with a reason: it is how a merge goes ahead of its reader.
- Let land wait for the reader: the update is a job in another repository and can take hours.

## Unverified

- The model keeps the config fixed during a job. When the ask is removed while auto-merge is on, the head on GitHub is
  the one that was approved, which may not have passed the integration verify.
- The check reads the reader's file in its local clone, not the version of a reader that runs.
- Nothing looks at the readers after auto-merge was turned on, or after the merge.
- The reach check is not in the model.
- Tried with the fake gh only.
