# Auto-merge goes off when its ground ends

Date: 2027-01-02. PR: #<n>

## Context

GitHub merges a PR by itself while auto-merge is on. `bnt` turns it on for a reason: an approval, or a merge that nobody has
to be asked about. An audit showed that auto-merge can stay on after that reason is gone, while `bnt` says that all went well:

- The approval is withdrawn while `bnt automerge enable` or `bnt sync` runs. They read the approval once, and not again when
  they write the ledger.
- gh fails at `bnt withdraw` or in the sweep of `bnt go off`. The command says so once (exit 13), and nobody tries again.
- `bnt` dies, or its ledger write fails, after gh turned auto-merge on. The ledger never has it on, so a withdrawal, `bnt go off`
  and the check of the lead's push all see nothing to do.
- A job ends with `abort`. Nothing looks at auto-merge, and after that `bnt withdraw` has no worktree to work in.

Two checks of content had holes too:

- A question that showed no PR was bound to nothing. Its answer approved what the branch had when the answer came.
- `bnt cleanup --discard` of a merged task removed uncommitted work without the approval.

The Approval model did not see any of it: a withdrawal and its turn-off were one step that never fails, a merge step that needs
the approval was one step too, no job ended, and no property had a bound.

## Decision

The model has the failures as branches, and the design below. The code follows it.

### The ground

- **Ground** (`ground`): auto-merge may be on at a head only while the job did not end without success, and either the merge
  needs no approval or the newest merge approval covers the head (for that head, or carried to it). While `bnt go off` is in force
  every merge needs the user's approval, so the same rule serves the sweep.
- **Intent**: right before each gh call that turns auto-merge on, one transaction reads the ground again and writes an event
  "enabling" (head, PR, process). With no ground the step stops and gh is not called. No new column, no change of SCHEMA_MAJOR.
- **May be on**: `jobs.pr_head` is set, or an "enabling" has no end. The lead's plain push, `bnt pr create` at another head and
  `bnt sync` go by this, not by `pr_head` alone.
- **Left on** (`leftOn`): may be on, without a ground. One function answers it from the ledger. The turn-offs, `bnt next`, a hold
  and the background reader all ask that function.

### The steps

- **Record**: the ledger write after gh reads the ground again and ends the intent. When the ground is gone, the step turns
  auto-merge off again and fails, by the path `bnt go off` has (now `ground::undo`).
- **Turn-off**: withdrawal, end of the job without success, `bnt go off` and the record share one turn-off. It needs no
  integration worktree. When gh fails, the ledger keeps saying "left on". The job still closes (exit 13 names the PR).
- **Retry**: the child that reads PRs in the background (`bnt hook held-pr`) also turns off what is left on, for closed jobs too.
  After two failures in a row it wakes the banto, and goes on trying. No new timer, and nobody waits for it. With nothing left
  on it makes no gh call.
- `bnt merge --to-base` and the serial path read the ground again in the transaction that writes their go.

### Three rules for a turn-off that runs beside a merge step

The background reader makes this common, so each rule has a broken variant.

1. It does not end the intent of a process that still runs: the gh call of that process may still come
   (`ApprovalOffEndsIntent`).
2. It looks whether that process is dead **before** its own gh call, not after. The process can turn auto-merge on and die in
   between, and then the intent is the only trace (`ApprovalOffLooksLate`). The model found this one.
3. It clears the ledger only when no merge step wrote an intent or a record since its gh call. Otherwise it clears the record of
   an auto-merge that a new approval turned on (`ApprovalOffClearsNewer`). Compare the newest `automerge` event.

### How the code does it

`src/ground.rs` holds all of it: the ground (`lost`), the intent (`Step`), the question (`left_on`) and the turn-off (`turn_off`).

- **Which process is dead**: a step holds the lock of a file of its own (`locks/enabling-…`), and the intent names the file. The
  gh that turns auto-merge on inherits the lock, so an intent counts as running until both `bnt` and its gh have ended. No pid is
  compared and no time limit is waited for. A program that gh starts and leaves behind would only delay the turn-off.
- **The end of an intent** is a later `automerge` event with its seq in `ends`. A gh call that failed ends its intent only when
  GitHub then shows auto-merge off. When that read fails too, or shows auto-merge on at another head (an earlier step that died
  turned it on), the intent stays (`ApprovalOffEndsUnsure` is the broken variant). It stays on a merged PR too, or `bnt next`
  would not see the merge; the model found this one.
- **An intent with a ground is nothing to wait for**: `bnt next` and `bnt land` run the enable step again. They wait for a merge
  only when `jobs.pr_head` is set. The PR is read all the same, because GitHub may have merged it.
- **Stricter than the model**: a step whose approval was replaced by a newer one during the step stops (or undoes what it turned on)
  and says to run it again, though the newer approval may cover the head as well. `left_on` does look at the newer one.
- **A merged PR**: the turn-off writes the merge in the ledger and says "already MERGED". `bnt automerge disable` used to drop the
  record of such a PR and say that it disabled auto-merge; now the record stays, and `bnt next` goes on from the merge. The result
  of a turn-off is `#[must_use]`, so a caller that does not look at it does not compile.
- **`bnt sync`** turns auto-merge off for good before its push when it is left on, or when only the intent of a dead step says that
  it may be on. While such a step still runs, sync stops with exit 16.
- **The wake** is a reason of the held PR wake (`left-on`), for jobs in any state: once per run of failures, at most
  `HELD_PR_WAKES_MAX` times while the auto-merge stays left on. Until then there is a try in every run of the reader. After the
  wake the tries go on every 30 minutes (`DONE_PR_READ_MINUTES`), because all jobs of the machine share the gh quota and a PR
  that gh can never read would be tried without an end. So once gh works again, the turn-off can take up to 30 minutes more.
- **What a turn-off says about a step that still runs**: the step turns auto-merge off again only when it lost its ground. When
  the merge needs no approval, a withdrawal takes nothing from it, and the line says that auto-merge may go on again.

### The bound

`GroundlessAutoGoesOffWithinK`: once the ground ended, within 5 steps of `bnt` (`K_OFF`) auto-merge is off on GitHub, or the PR
is merged, or the banto was told. With 4 the check fails. Only the steps that `bnt` takes by itself count: a user can turn
`bnt go` off and on any number of times in between.

- gh may fail any number of times. The bound needs no limit on the failures, because two in a row tell the banto. A call that
  works starts the count again (`ApprovalOffToldSticks` is the broken variant), also when it did not end what is left on.
- "Told" is the wake of the background reader. The exit 13 of one command does not count: nothing repeats it.
- `NoMergeAfterGroundEnded`: after the turn-off is settled, GitHub merges nothing on a withdrawn approval or for an aborted job.
  A merge before that cannot be prevented and is exempt, but only while a live merge step or the background reader has the
  turn-off to do. With nobody to do it, the merge counts as a fault.

### The content of an approval

- A question keeps the integration head in its event. When it showed no PR, a merge approval is refused if that head changed since
  (as for a PR head that moved), and it is bound to that head. `bnt merge --to-base` goes by the head of the question, not by
  that of the answer. A delegated approval still approves the head it is given at.
- `bnt cleanup --discard` needs the approval for a task that is not merged or has uncommitted work. A clean merged task needs none.

How the code does it:

- The `post` event of a question or a final has `head`, the integration head then. A question of an older `bnt` has none, and its
  answer passes as before: it approves the head it is given at.
- The heads are compared, not the changed lines. So a `bnt sync` that only took the base in between the question and the answer
  also refuses the answer (exit 15), as for a PR head that moved.
- An answer given before the PR exists is now good for `bnt automerge enable`, at the head of its question. Before, it was always
  refused there.
- A delegated answer needs no such check: the delegation is checked on the diff of the time of the answer, and the approval is
  bound to that head. Nobody looked at the head of the question for it.
- Untracked files count as uncommitted work, whatever `status.showUntrackedFiles` says. Ignored files do not. A worktree whose
  status git cannot read counts as uncommitted work, also for `bnt cleanup` without `--discard`, which then refuses.

### The files of the model

`quint verify` hands the checker every module of a file and of the files it imports, and has room for about 256 MiB of it. A file
that imported `spec/Approval.qnt` with all its instances came to 236 MB before the design was in. So there are three files now:

| file | holds | size |
|---|---|---|
| `spec/ApprovalModel.qnt` | the behavior, the properties, the inductive check, the test runs; `spec/map.txt` points here | 13 MB |
| `spec/Approval.qnt` | the 41 instances that were there before | 217 MB |
| `spec/ApprovalOff.qnt` | the 18 new instances | about 104 MB |

Mail and Wake did it the other way around: the behavior kept the name of the file, and the instances moved. Here that would pick
all 41 instances for the local check of this change (their text changes too, because of the new constants), which takes more than
20 minutes. A new instance goes to `spec/ApprovalOff.qnt`: `spec/Approval.qnt` has little room left. The old instances explore the
same states as before (`ApprovalAllPrMerge` 2,809,028, `ApprovalAskAll` 248,924).

In `spec.yml` the job with the rest of the Approval lines became two, and `ApprovalOff` has a job of its own.

## Options not chosen

- **Only read the approval again at the record.** It closes the withdrawal during a merge step, and nothing else: not a gh that
  fails, a process that dies or an aborted job.
- **Ask GitHub about every open PR from time to time, with no intent in the ledger.** It costs gh calls when nothing is wrong, and
  until the next read nobody knows that auto-merge may be on.
- **Refuse to close a job while gh fails.** The job would hang on GitHub, and the user asked for it to end.
- **Retry inside `bnt withdraw`.** The banto would wait, and a retry that dies with its process helps nobody.
- **One more file for the old instances now.** Once their text is the same on `main`, moving some of them picks no line in the local
  check, so a later change can do it at no cost.
- **A new column for the intent.** An event is enough, and the schema stays.
- **The withdrawn approval as the only end of a ground.** An aborted job and `bnt go off` would need rules of their own.

## Unverified

- What stays open of a gh that outlives its `bnt`: a request that is already on its way to GitHub when the gh process ends (for
  example after the time limit of gh). GitHub may take it after the turn-off, and no intent is left then.
- That the wake of the background reader reaches the banto is not in this model. In `spec/Wake.qnt` it is one more reason of the
  held PR wake that is raised once (`Raise`), with no rule of its own.
- `bnt withdraw` of a merge approval also turns auto-merge off when the merge needs no approval, as before. When that gh call
  fails, nobody retries: the ground still stands, and the lead could turn auto-merge on again without asking.
- A late turn-off can meet a new approval: GitHub has auto-merge off and the ledger has it on. Nothing is merged by mistake.
  That the reader of held PRs notices it (`PrChange::AutoOff`) was read in the code, not checked.
- The seconds of the new jobs on GitHub: the first run of the PR shows them.
