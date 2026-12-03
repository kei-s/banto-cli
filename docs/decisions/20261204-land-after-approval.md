# bnt land runs the steps after the merge approval too

Date: 2026-12-04. PR: #45

## Context

`20261202-lead-land.md` built `bnt land` for the steps before the merge approval and left the rest for later: "After
the approval (auto-merge enable, the PR wait, the sync of a PR that is behind, the hand-over to `finish hold`) is not
built: those Next stop with `phase`." After the approval the lead typed `bnt automerge enable`, then
`bnt finish hold` or a background `bnt wait --pr --message`, then `bnt next` and `bnt sync` for a behind PR, each in a
turn of its own. None of these needs a judgment. `20261204-pr-wait-follows-github.md` made the PR wait follow
GitHub's values only (`PrView::change_in`), so the step for each PR state is now one typed value.

## Decision

- `bnt land` (`src/cli/land.rs`) runs the Next of the phases after the approval, read again each round from the
  ledger as before (`guide::Act`, `guide::lead_next_of`):
  - approved (`Act::Enable`): `flow::automerge_enable`, the same function as the command. Its gates (the merge
    approval, the approved head and the carry) are not built again; a refusal is the command's failure as it is.
  - merge-base (`Act::ToBase`, a repo without a remote): `flow::merge_to_base`, the same function as the command.
  - merge-wait (`Act::PrWait(change)`): `Act::PrWait` now carries the change `merge_wait_next` chose (GitHub's change
    from `PrView::change_in`, then a new review or comment; None while nothing changed or the PR cannot be read).
    - None (and a review or comment): land reads the PR and the messages as `bnt wait --pr --message` does
      (`wait::wait` with the same `PrWatch` as `wait --pr`; the reports passed as before). On the serial path (bnt
      merges) it waits up to its limit and returns on a change of the PR or a message. With auto-merge on (GitHub
      merges) it reads once and does not wait (timeout zero): nothing new is the hand-over to hold below.
      A review or comment it tells is recorded told (pr-seen) by the wait, and the PR wait of the next land acks
      it at its start (`wait::wait`, `flow::ack_pr_seen`), as the next `wait --pr` did: running land again is "nothing to do, go back to waiting".
    - Merged: the next round reads `Act::Merged` and land ends with the Next of next (install, base-merged).
    - Behind: `Land::sync` (`sync::sync_in`, its VERIFY in a child, the queue seat as before; it turns auto-merge
      off and on again when the approval carries). The Ran: line has the carried commits for the lead's info.
    - Ready (the serial path: GitHub shows CLEAN, HAS_HOOKS or UNSTABLE): `flow::automerge_enable`, which merges.
    - Dirty, ChecksFailed, Closed, AutoOff and a new review or comment are the lead's to decide: `Stopped: <why>`
      with the new words `pr-conflict`, `checks-failed`, `pr-closed`, `auto-off` and `pr-feedback`
      (`names::land_why`), exit 17, and the Next of next (the step for that change).
- The hand-over to hold: land does not run `bnt finish hold`. With auto-merge on and nothing for land to do on that
  one read (right after automerge enable, after a sync, or after a reopen), land stops at once with `Stopped: hold`;
  its first option is the Next `cat notice.md | bnt finish hold --result success`, as the enable output said before.
  No new limit was made. Why it stops:
  `finish hold` closes the job and the lead's own terminal (the land that runs it would be killed with it, and its
  output never read), the notice to the banto is the lead's text, and finish warns on records not written, which the
  lead writes. On the serial path there is no hold (nothing on GitHub merges the PR), so the limit is `Not yet:` and
  exit 16 as before. A land without `--timeout` (100 s) also ends with `Not yet:`.
- The lead's slot: land holds no lead slot for an auto-merge PR. The running count of leads is the live lead
  terminals (`src/lifecycle.rs` LeadProbe), so a lead that waits keeps a queued job from starting; `finish hold` closes
  the terminal at once and the held-PR wake watches the PR, as before this change.
- Not changed: `bnt automerge enable`, `bnt sync`, `bnt wait --pr` and `bnt finish hold` as commands, the
  `--approve merge` gate, the approved head and `--match-head-commit`. The Next of a job with no merge approval is
  final-ready, so land stops before the approval as before (it ends with the final draft).

### Guide changes

- `bnt next` (`src/guide.rs`): the Next of approved, merge-base, merge-wait with nothing changed or the PR
  unreadable, behind and mergeable (serial) points to `bnt land --timeout 1800` once in the background
  (`land_next`, which names the one command of the step for after `Stopped: phase`). The step for a review or comment
  says "land again" in place of "wait --pr again". `bnt help pr` (steps 4 and 5) and `bnt help merge-wait` (steps 1,
  2, 7 and 8) say land runs the steps and stops with `Stopped: <why>` and `Stopped: hold`; both got shorter. The
  merge-wait step 1 now says what the serial path returns on (CLEAN, HAS_HOOKS or UNSTABLE) and that it waits on
  BLOCKED and UNKNOWN, in place of "Does not return on BLOCKED, CLEAN or UNKNOWN".
- `share/docs/lead.md` (Waiting): land before and after the approval in place of the background `bnt wait --pr`
  after it. `lead-merge.md`: after the approval the same land runs automerge enable, the PR wait and the sync, and
  stops where the lead decides. `banto.md`: the lead's land runs automerge enable. Each line was replaced; no line
  was added.
- Why not a command, a hook or a check: the steps are the command (`bnt land`) and `bnt next` names it; what the guides
  keep is how the lead reads a stop and picks an option, which is the lead's judgment.

### Spec

- `spec/Mail.qnt`: the new action `LandPr` (the const `LAND_AFTER`): after the approval a change of the PR starts a
  step of the land (automerge enable, merge --to-base, the sync of a behind PR whose VERIFY runs in a child, as
  `LandAct`'s long step). It is enabled only when no message the land does not pass is unread (the wait reads the
  messages each poll), and `LandDone`, `LandTake` and `LandEnd` are as before (a stop for a PR change or hold is
  `LandEnd`). The PR itself is not modeled: a change may come at any step. The instance `MailLandAfter` checks
  `WaitReturnsOnMail` (K_WAIT = 11, as `MailLandWait`) and `ReadIsDelivered` with it; `MailBase` turns it on for the
  inductive check; the broken variant `MailLandPrBlocks` (`LAND_PR_BLOCKS`: a land that waits for the PR and runs its
  steps without looking at messages, a `wait --pr` without `--message`) breaks `WaitReturnsOnMail`. The run
  `landReturnsInItsPrStepTest` shows a request during that sync returning the land, printed before it is marked.
- `spec/Approval.qnt`: land adds no approval step; after the approval it runs `AutomergeEnable`, `Sync` and
  `MergeToBase` (the same functions). The run `landAfterApprovalTest` goes through enable, the sync of a behind PR
  with the carry, and GitHub's merge. The broken variant `ApprovalLandSkipsGate` (`LAND_SKIPS_GATE`: a land that turns
  auto-merge on itself with no approval check, the action `LandEnable`) breaks `NoOutsideOpWithoutApproval`.
- `spec/Slots.qnt` does not change. The sync of a behind PR takes its VERIFY slot through the same `Land::sync` and
  `Land::reserve` as before the approval, which `LandRun` already stands for (a land in the queue with a reservation
  runs its verify step at once); `SlotsLandSlot` and the broken variant `SlotsLandHandsBack` show `ReservedRuns` for
  it. The PR body says so on its `Spec-unchanged:` line for Slots.
- No K was raised.

### Latency

`scripts/latency` (debug builds, 20 runs each, the same machine; the integration branch before, this change after):

| | before median / p90 (ms) | after median / p90 (ms) |
|---|---|---|
| L1 post request -> lead wait returns | 687 / 699 | 681 / 695 |
| L2 worker report -> lead wait returns | 697 / 725 | 682 / 690 |
| L4 question to the banto -> watcher exit 2 | 2684 / 2695 | 2682 / 2696 |
| L5 banto request -> land returns | 718 / 762 | 713 / 757 |

(The script has no L3.) The differences are noise: the steps before the approval did not change. No line was added
for the PR wait: a message during it returns land through the same `wait::wait` as L1, and a change of the PR is seen
at the next read of the PR (`BANTO_WAIT_PR_POLL_MS`, 60 s, as `wait --pr`), so a line would measure that poll.

## Options not chosen

- land runs `bnt finish hold` itself: it closes the lead's terminal and the job, and the notice and the records are
  the lead's; a land that killed its own caller would leave no output to read.
- Wait inside land for the auto-merge PR up to the limit of the background form, then hold (the first version of
  this change): a PR whose checks end in minutes would merge without the reopen, but the background limit is
  `wait::LONG_MAX_S` (24 hours), and for that long the lead's terminal stays live and takes a lead slot, so the jobs of
  the queue do not start and no free-slot wake comes. It also adds waiting (AGENTS.md "Do not add waiting"). A
  shorter limit of its own would be a new constant to tune; the held-PR wake already watches the PR.
- land runs `bnt wait --pr --message` as a child: the reports land passes and the wait lock it already holds would
  need one more way through; `wait::wait` is called in the process as the workers' wait is.
- Stop on auto-merge off and run `automerge enable` again by itself: the brief keeps AutoOff the lead's (someone turned
  it off on GitHub; enabling it again may undo a person's choice).

## Unverified

- Real GitHub: whether mergeStateStatus stays BEHIND for some seconds after sync pushed (land would stop with
  `Stopped: phase` when the next read still shows BEHIND and sync finds nothing to merge in). Checked only with the
  fake `gh` in `tests/`.
- The effect on the lead's turns and tokens after the approval (not measured in banto).
- A lead on the Codex CLI: whether its background land and the end notice work the same.
