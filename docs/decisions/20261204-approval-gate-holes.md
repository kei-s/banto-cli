# Close three holes in the approval gate

Date: 2026-12-04. PR: #81

## Context

`spec/Approval.qnt` had three "Today" instances (`docs/decisions/20261201-spec-gap-today.md`): properties that the
design wants and the code did not hold.

- ApprovalTodayHeadByAnswerTime (`MergeIsWhatFinalShowed`): a `--approve merge` answer was bound to the PR head at
  answer time (`Approval::head` reads the last pr event before the answer). When the head moved after the final, the
  answer approved a head the user never saw.
- ApprovalTodayExtraKinds (`GrantsWereAsked`): an answer by the user's route (button or text) could carry kinds that
  the question did not ask for. `check_answer_approvals` refused only missing kinds; `delegate::check_answer` already
  refused extra ones for delegation.
- ApprovalTodayInstallAnySha (`InstallIsMergedHead`): `bnt self install --sha` with an install approval did not look
  at the SHA, so any commit of the same repository could be installed with it.

## Decision

All three are closed in the code. The flags stay in the model as broken variants, and the instances lose `Today`:
ApprovalHeadByAnswerTime, ApprovalExtraKinds and ApprovalInstallAnySha are broken variants in `spec/expect.txt`.

- Asked kinds: `approval::not_asked` decides which `--approve` kinds the question did not ask for (the kinds in the
  "- Approval:" of its decisions and the `--approve X` in their options). `message::post_answer` refuses an answer by
  the user's route with such a kind (exit 15, nothing written), and `delegate::check_answer` uses the same function. A
  message without decisions asks for no kind, so an `--approve` answer to it is refused: the lead asks for an approval
  with a decision that names it.
- The head the final showed: `approval::shown_head_moved` compares the head of the last pr event when the question was
  posted with the head of the last pr event now. When they differ, `post_answer` refuses a `--approve merge` answer by
  the user's route (exit 15, nothing written), and the lead posts the final again. The check runs before the answer
  is written, so nothing is approved for the new head. It compares SHAs, not changed lines, so a `bnt sync` between
  the final and the answer also asks again; the model's fixed branch was changed from "same changed lines" to "same
  head" to match.
- The install SHA: when `bnt next` sees the merged PR (where it reads `MergedPr`), `approval::note_merged` keeps the
  PR's merge commit in the ledger (events `automerge` op=merged, with the merge commit and the PR head), once per
  merge commit. `approval::merged_head` is the commit the job merged as the ledger knows it: that merge commit, else
  the head `bnt merge --to-base` put in, else none. The head auto-merge was turned on at does not count: GitHub has not
  merged it yet, and it is not on the base. `gate_check` of
  `bnt self install` passes a `--sha` only when it is that commit, or a commit on the job's base (`refs/heads/<base>`
  or `refs/remotes/origin/<base>`) that contains it. Any other SHA, or a job with no merged commit, is ng-approval
  (exit 1). A release install (no `--sha`) is not changed.

So the gate and `bnt next` follow one rule: the SHA `bnt next` gives is the merge commit it keeps, for every merge
method (`flow::pick_method`: merge, squash or rebase; after a squash or a rebase the commit on the base does not
contain the PR head). The approval rule they share is unchanged (`approval(install)` and `merge_after`).

## Options not chosen

- Bind the merge approval to the head the final showed (store it, and let `automerge enable` refuse or carry it)
  instead of refusing the answer. It changes `Approval::head` and the carry rules of every gate, and the user would
  still have approved a head that is no longer the PR head. Refusing the answer is the model's fixed branch and the
  smaller change.
- Compare changed lines (as `sync::carry` does) instead of SHAs for the shown head. It needs git in the answer path and
  keeps more answers, but costs code that no case needs now; asking again after a sync is cheap.
- Read the merge commit from GitHub in the install gate. The gate runs on a copy of the ledger without gh.
- Take the PR head as the merged head and accept a commit on the base with the same patch (`git patch-id` or `git
  cherry`). A squash of several commits or a rebase with a conflict resolved changes the patch, and the rule would then
  differ from what `bnt next` gives.

## Unverified

- The shown head is read from pr events. A push of the integration branch outside `bnt` (stopped by the pre-tool hook
  only while auto-merge is on) is not seen.
- Before `bnt next` has seen the merged PR, the job has no merged commit, so every `--sha` install of it is refused
  until `bnt next` runs once. `bnt next` prints the install command only after it has seen the merge (and kept the
  merge commit in the same call), so the normal flow does not hit this.
- The merged commit itself passes without a look at the base. A later commit on the base that contains it is refused
  while the base ref is not fetched (for example `origin/main` before `git fetch`). `scripts/install.sh` fetches origin
  when the SHA is not in the repository, which also updates the base ref.
