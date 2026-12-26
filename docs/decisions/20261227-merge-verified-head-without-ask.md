# Without the merge approval, auto-merge needs a verified PR head

Date: 2026-12-27. PR: #<n>

## Context

When main-merge is removed from the always-ask list, `bnt automerge enable` asked for no approval. The check of the head
was a part of the approval, so it went away too: auto-merge was turned on at whatever head the PR had, and nothing looked
at whether the integration verify had passed. `bnt merge --to-base` looks at it, but
it counted a run with rc 0 and uncommitted changes as a pass, and without the ask that was its only gate.

## Decision

- Without the ask, `bnt automerge enable` refuses (exit 5) unless the integration verify passed at the PR head it read
  from GitHub, the head it gives to `--match-head-commit`. The check comes before the choice of the way, so it holds for
  auto-merge and the serial path. A timeout, a run with uncommitted changes and a pass at another head do not count.
- The rule is `sync::verified_at`, which the carry of an approval already used. There is no second query.
- Without the ask, `bnt merge --to-base` goes by `sync::verified_at` too, with the refusal it had.
- A merge approval that is in the ledger anyway does not replace the check.
- The refusal names the head and the next command: `bnt verify --integration` when the PR is at the integration head,
  else `bnt sync`.
- When auto-merge is already on at the PR head, the refusal leaves it on and says so: that head was let through before.
  When it was turned on at another head (the PR head moved outside `bnt`), nothing let the new head through, so the
  refusal turns auto-merge off, as with the ask for a changed head: `gh pr merge --disable-auto`, `pr_head` cleared, and
  a disable event with the why `unverified-head`. A serial wait has nothing to turn off on GitHub.
- `bnt sync` gets no second check: it turns auto-merge on again only at the head its own VERIFY passed at.
- With the ask (the default) nothing changes.
- `spec/Approval.qnt`: `ASKS_MERGE`, the property `UnaskedMergeIsVerified`, the instance `ApprovalNoAsk` and the broken
  variant `ApprovalNoAskUnverified` (the code before this change).

## Options not chosen

- The check with the ask too: the user approves a head the final shows, and that path should not change here.
- Run the verify inside `automerge enable`: `bnt verify --integration` and `bnt sync` already do it, with the slots and
  the waits.
- Turn auto-merge off on every refusal, also at the head it was turned on at: it was turned on with an approval.

## Unverified

- The model keeps the config fixed during a job. When the ask is removed while auto-merge is on, the head on GitHub
  is the one that was approved, which may not have passed the integration verify.
- Tried with the fake gh only.
