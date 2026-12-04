# Close three holes in the approval gate

Date: 2026-12-04. PR: #79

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
- The install SHA: `approval::merged_head` is the head the job merged as the ledger knows it (the head `bnt merge
  --to-base` put in, else the newest head auto-merge was turned on or carried at). `gate_check` of `bnt self install`
  passes a `--sha` only when it is that head, or a commit on the job's base (`refs/heads/<base>` or
  `refs/remotes/origin/<base>`) that contains it, such as the merge commit that `bnt next` gives. Any other SHA, or a
  job with no merged head, is ng-approval (exit 1). A release install (no `--sha`) is not changed.

`bnt next` still gives the install command by the approval rule it shares with the gate (`approval(install)` and
`merge_after`); the SHA it gives is the PR's merge commit, which contains the merged head.

## Options not chosen

- Bind the merge approval to the head the final showed (store it, and let `automerge enable` refuse or carry it)
  instead of refusing the answer. It changes `Approval::head` and the carry rules of every gate, and the user would
  still have approved a head that is no longer the PR head. Refusing the answer is the model's fixed branch and the
  smaller change.
- Compare changed lines (as `sync::carry` does) instead of SHAs for the shown head. It needs git in the answer path and
  keeps more answers, but costs code that no case needs now; asking again after a sync is cheap.
- Read the merged head from GitHub (the PR's merge commit) in the install gate. The gate runs on a copy of the ledger
  without gh, and the ledger already keeps the head auto-merge was turned on at.

## Unverified

- The shown head is read from pr events. A push of the integration branch outside `bnt` (stopped by the pre-tool hook
  only while auto-merge is on) is not seen.
- The merged head is the head auto-merge was turned on at. If GitHub merged a later head (a push that the hook did not
  stop), the merge commit still contains the recorded head, so the install passes; `bnt next` already tells of such a
  moved head.
- A base ref that is not fetched yet (for example `origin/main` before `git fetch` after a merge) refuses the merge
  commit. `scripts/install.sh` fetches origin when the SHA is not in the repository, which also updates the base ref.
