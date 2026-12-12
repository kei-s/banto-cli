# Wake the banto when a ready held PR is not merged

Date: 2026-12-12. PR: #<n>

## Context

A held job waits for GitHub to merge its PR with auto-merge, and `bnt` watches the PR (`src/heldpr.rs`).
`20261204-pr-wait-follows-github.md` chose "(wait)" for an OPEN PR that GitHub shows mergeable on the auto-merge path
(row 7 of its table), because GitHub then merges it. Once it did not: PR #150 was ready with auto-merge on and stayed
open for about 59 hours, and nobody was told. Why GitHub did not merge it is unknown (its API keeps no reason). 22 other
PRs with auto-merge merged 3 to 7 seconds after their last required check.

## Decision

This changes row 7 of that table for the PR of a held job only: "(wait)" becomes "(wait), and wake the banto after 10
minutes". The rest of that record stays.

- Ready is one function on one read, `PrView::ready_on_auto`: the job waits on auto-merge (not serial), auto-merge is on,
  the PR is OPEN, mergeStateStatus is in `flow::MERGEABLE_NOW`, no required check failed and none is missing. The part
  "mergeable now" (`PrView::mergeable_now`) is shared with `PrChange::Ready` of the serial wait.
- The held-PR row in meta keeps the current run of ready reads (`Seen::ready`: its first read, its hold, and whether the
  banto was told). A read that works and is not ready ends the run. A failed read does not end it and does not count.
- When the run lasted `limits::HELD_PR_STALLED_MINUTES` (10) up to the last read, `heldpr::wake` gives the new reason
  `stalled`, on the same path as the other reasons (the terminal watcher and `bnt sdk tick`, the hold round, at most
  `HELD_PR_WAKES_MAX` wakes in a hold). The time is measured between reads, so a machine that slept after one ready read
  does not give a false wake.
- It wakes once per run. The mark is in the run, not in `Seen::woken`: a read with no change clears `woken`, and a stalled
  PR gives no change, so the banto would be woken again up to the limit.
- A run belongs to one hold. The row can outlive a reopen when no other job is held (nothing reads then), and the lead may
  have pushed in between.
- After `bnt reopen`, `bnt next` gives a step instead of the wait when the last held-PR wake of the job was `stalled`, no
  automerge enable or carry came after it, and the PR is still ready: `bnt sync`, then `bnt automerge enable` if sync was
  up to date or did not turn auto-merge on again, then a question to the banto if the PR still does not merge. A new
  review or comment still comes first.
- `bnt` only tells. It does not retry the merge.
- No change of the ledger schema or the JSON version, no more gh calls and no new timer.

### Guide changes

`share/docs/banto.md`: the line about the wake for a held job's PR lists the reasons; "ready but not merged by GitHub" is
added to the list (no new line). It only explains the text of a wake that the command already writes with its next step,
so there is nothing to turn into a command, a hook or a check.

### Spec

The models do not change. In `spec/Wake.qnt` a stall is one more case of the abstract "trouble" of a held PR: it
appears and goes away (`PrChange`), wakes once while it is there (`heldMark`), and may wake again when it comes back,
within `HELD_MAX`. Which reads make trouble is not in the model. `spec/Approval.qnt` is about which operations an approval
lets through; the new step of `bnt next` names two existing ones, with their checks unchanged.

### Latency

No wait for a message gets longer (nothing in delivery or in a wait changed), so `scripts/latency` was not run.

## Options not chosen

- `bnt` retries the merge, or turns auto-merge off and on by itself: whether a PR merges is GitHub's decision, and the
  lead can do it with the approval checks of `bnt sync` and `bnt automerge enable`.
- A new `PrChange` for it: one read cannot tell a stall, and `bnt wait --pr` and `bnt land` would change too.
- Keep the mark in `Seen::woken` and not clear it while the PR is ready: an `unreadable` wake in the middle of a stall
  replaces it, and the same stall would wake again.

## Unverified

- Whether `bnt sync` or `bnt automerge enable` makes GitHub merge a PR it left open (seen only with the fake `gh`).
- Whether GitHub can take longer than 10 minutes to merge a ready PR in normal use. Then the banto gets one early wake.
