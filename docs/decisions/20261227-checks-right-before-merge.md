# The readers and the reach of features are checked right before every merge

Date: 2026-12-27. PR: #<n>

## Context

Two checks ran only around the final: whether the readers of the JSON version (`contract_readers`) read the new version,
and whether a new feature is reached by the config or decided on. Going on by hand, or with no final, skipped them. A
raise of the JSON version was once merged while the screen that reads it could not, and the screen read nothing for 16
hours. The final is also going to be dropped for changes that need no question.

## Decision

- One function, `flow::merge_checks`, makes both checks at the head that gets merged. `bnt automerge enable` (auto-merge
  and the serial path), the turning on again in `bnt sync` and `bnt merge --to-base` call it, with or without the ask for
  the merge approval. git and the reader files are read outside the ledger transaction.
- Readers: while one does not read the new version, or its file cannot be read, the merge waits: exit 16 with the reason
  `readers`. The approval stays valid, so the same command goes on once the reader is updated. A file that cannot be
  read holds too: a reader once moved its file, and passing that would skip the check without a word.
- Reach: the rule of the final, with the decision in any final or question the lead posted and did not withdraw. Without
  it, exit 5.
- When git cannot tell the versions or the diff, the merge goes on with one warning line.
- Auto-merge that is already on goes off when a check refuses, with a disable event (why `readers` or `reach`); else
  GitHub would merge anyway. `bnt sync` turns it off before its push as before, and leaves it off.
- `bnt post final` shows the readers and says that the merge will wait; it does not refuse for them. The "## Readers"
  section that let a final pass with a reason is gone. A stored final that has it still parses.
- `bnt land` does not stop for the readers before the final (this changes `20261202-lead-land.md`); the draft has their
  lines. After the approval, a held merge step stops it with `Stopped: readers`.
- No waiting is added: land stops at once and does not poll the reader. The lead asks the banto and waits for the answer
  as for any question.
- The JSON version is not raised: no key changes. Exit 16 still means "not done now, run it again later". The reason
  `readers` is a new word for a new case, and the stop word `readers` still says that a reader is behind.
- `spec/Approval.qnt`: a reader can fall behind and be updated (`READERS`), the property `ReadersReadBeforeMerge` for
  every way to merge, and the broken variant `ApprovalReadersAtFinal` (the check only at the final).

## Options not chosen

- Refuse the final too: it stops a question to the user for something the user need not decide.
- Keep a way to pass with a reason: it is how a merge goes ahead of its reader.
- Let land wait for the reader: the update is a job in another repository and can take hours.

## Unverified

- The check reads the reader's file in its local clone, not the version of a reader that runs.
- Nothing looks at the readers after auto-merge was turned on, or after the merge.
- Tried with the fake gh only. The reach check is not in the model.
