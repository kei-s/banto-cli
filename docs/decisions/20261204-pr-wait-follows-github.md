# PR waits and the serial merge follow what GitHub shows

Date: 2026-12-04. PR: (number given when the PR is opened)

## Context

The owner's rule: whether a PR may merge is decided by GitHub (branch protection, rulesets and auto-merge), not by
banto-cli. `bnt` keeps no merge rules of its own; it only looks at results: merged, closed, auto-merge turned off, and
GitHub showing that the PR cannot merge (a failed required check, a conflict, behind).

Before this change `bnt` judged with rules it read itself:

- `probe` read the required checks and `strict` from rulesets or classic protection. With no required checks it took
  the serial path even when the repo allowed auto-merge.
- The serial path waited for "the required checks passed", and with none, for every check of the PR to end, and for
  checks to be attached at all when the base had CI (`base_has_ci`).
- Any failed check in `statusCheckRollup` (required or not) made `bnt wait --pr` and `bnt next` return
  ChecksFailed. The held-PR wake filtered by the required checks recorded at enable, and woke for BEHIND only when the
  recorded `strict` was true; `automerge enable` refused a behind head when `strict` was true
  (`20261202-automerge-follow-strict.md`).
- `reviewDecision=CHANGES_REQUESTED` returned ChangesRequested, even where no rule needs a review.

What GitHub shows (from the investigation of the gh docs and source, gh 2.103.3):

- `gh pr view --json statusCheckRollup` has no `isRequired`. `gh pr checks <n> --required --json name,bucket` filters by
  GraphQL `isRequired` for this PR; `bucket` is pass, fail, pending, skipping or cancel. Its exit code is 1 on a
  failure, 8 while pending, also 1 when the PR has no checks yet, and cancel does not change it, so `bnt` reads the
  JSON, not the exit code. It leaves out a required check that has not reported yet, so it cannot tell "all required
  checks passed"; mergeStateStatus tells whether the PR can merge.
- gh takes CLEAN, HAS_HOOKS and UNSTABLE as "mergeable at once" and refuses BLOCKED, BEHIND and DIRTY before calling
  the API. With `--auto` on a PR that is mergeable at once, gh merges it at once instead of turning auto-merge on
  (cli/cli `pkg/cmd/pr/merge/merge.go`; cli/cli issues 8514 and 8792).
- A merged PR keeps its autoMergeRequest, so auto-merge off is judged after merged.

## Decision

One judgment, `PrView::change_in`, used by `bnt wait --pr`, the merge-wait of `bnt next`, the held-PR wake
(`heldpr::judge` only maps Off to Auto) and the serial merge. The first row that matches decides:

| # | GitHub shows | auto-merge (`Watch::Auto`) | serial (`Watch::Serial`) |
|---|---|---|---|
| 1 | state MERGED | Merged | Merged |
| 2 | state CLOSED | Closed | Closed |
| 3 | mergeStateStatus DIRTY | Dirty | Dirty |
| 4 | mergeStateStatus BEHIND | Behind | Behind |
| 5 | a required check with bucket fail or cancel | ChecksFailed | ChecksFailed |
| 6 | OPEN and autoMergeRequest null | AutoOff | (wait) |
| 7 | OPEN and mergeStateStatus CLEAN, HAS_HOOKS or UNSTABLE | (wait) | Ready |
| 8 | anything else (BLOCKED, UNKNOWN, a failed check that is not required) | (wait) | (wait) |

- The PR read adds `gh pr checks <n> --required --json name,bucket` (`gh::pr_watch`) where a wait judges.
- The way: auto-merge when the repo allows it, serial when not. `bnt` reads no protection or ruleset. A base without
  required checks on a repo that allows auto-merge now takes the auto-merge path; gh merges a PR that is already
  mergeable at once (the smallest form that leaves it to GitHub).
- Serial: Ready runs `gh pr merge <n> --match-head-commit <approved head> --<method>`. When it fails, `bnt` reads the
  PR again and goes by the same table (merged: done; not mergeable now: it waits; still mergeable: the error). gh's
  error text is not read.
- Removed: `required_checks` (the protection and ruleset reads), `Probe::required` and `strict`, `Precheck::checks`,
  the `required` and `strict` records of the enable event, `heldpr::recorded_required` and `recorded_strict`,
  `sync::refuse_behind` (its only caller was the strict branch), `base_has_ci`, `serial_ready`, the data of
  `Watch::Serial` (its `required` and `ci` records), `PrChange::ChangesRequested` (and its held-PR word
  `changes-requested`, its pr-seen key and the next step for it), and the `failed_checks`, `passed_checks`,
  `pending_checks` and `review_decision` of `PrView`. A new review or comment, including one requesting changes,
  still returns once as Feedback (pr-seen).
- Kept as bnt's own safety: the approved head (`--match-head-commit`, the head check of automerge enable), the
  `--approve merge` approval, and the VERIFY of sync. `allow_auto_merge` and the merge method are still read.
- Older ledgers: an enable event with `required`, `strict` or `ci` still parses; those keys are ignored.
- Supersedes `20261202-automerge-follow-strict.md` (strict is no longer read).

### Guide changes

`share/docs/banto.md`, `lead-merge.md` and `lead.md` had lines that said main's protection (strict and required
checks) keeps the order, that a base without protection goes serial and waits for the checks, and that automerge
"holds the required checks". They are replaced (no lines added) to say GitHub's branch rules decide, the serial path
is chosen by allow_auto_merge alone, and bnt merges when GitHub shows the PR mergeable. These lines tell the banto and
the lead what `bnt` does; the behavior itself is in the command (`probe`, `change_in`), so there is no rule to turn into
a command, a hook or a check.

### Spec

The models do not change. `spec/Wake.qnt` keeps the held PR as two abstract reasons, "trouble" (any change but the
merge) and "merged"; which GitHub values make trouble is not in the model. `spec/Approval.qnt` models the approval,
the head binding and `GhMerge` (GitHub merges at whatever head the PR has); it has no rule about checks, strict or
reviews, and the serial merge keeps `--match-head-commit` at the approved head. `spec/Mail.qnt` models message delivery
and waits, not the PR read of `wait --pr`.

### Latency

`scripts/latency` (debug builds, 20 runs each, the same machine; origin/main before, this change after):

| | before median / p90 (ms) | after median / p90 (ms) |
|---|---|---|
| L1 post request -> lead wait returns | 700 / 707 | 693 / 702 |
| L2 worker report -> lead wait returns | 709 / 746 | 687 / 697 |
| L4 question to the banto -> watcher exit 2 | 2695 / 2734 | 2684 / 2696 |
| L5 banto request -> land returns | 724 / 746 | 722 / 779 |

(The script has no L3.)

L1 to L5 do not read a PR (no gh), so the added `gh pr checks` does not touch them; the differences are noise. The
added call is one more gh process per PR read: once per poll of `wait --pr` (60 s by default), per held-PR read, and
per `bnt next` in merge-wait. It does not lengthen any wait for a message.

## Options not chosen

- Keep waiting for checks on a base without required checks (serial path, `base_has_ci`): a rule of bnt's own; whether
  checks gate the merge is the repo owner's choice on GitHub.
- Serial only for bases with required checks (refuse otherwise): the same rule in another form.
- Keep ChangesRequested as a notice: GitHub blocks the merge when a rule needs a review (BLOCKED), and the review
  itself already returns as Feedback.
- Keep filtering BEHIND by the recorded strict: on the serial path gh refuses a BEHIND PR anyway, and the rule is
  GitHub's. If non-strict bases wake too often, add this back as a new decision.
- Read `isRequired` with `gh api graphql`: a GraphQL query to maintain; `gh pr checks --required` gives the same value.
- Trust the exit code of `gh pr checks`: 1 means both "a check failed" and "no checks yet", and cancel is not counted.

## Unverified

- That GitHub keeps auto-merge on when a required check fails (the docs list only other cases that turn it off; one
  outside issue says it stays on). No such case was seen in this repository.
- That UNSTABLE means only checks that are not required failed and BLOCKED covers a failed or pending required check
  (the docs give only the one-line definitions).
- What mergeStateStatus is on a base without required checks while CI runs, or before checks are attached (CLEAN or
  UNSTABLE would merge on the serial path).
- The value while a required check is run again (BLOCKED is expected), and whether an old cancelled run in another
  check suite stays in `gh pr checks --required` (it would be read as a failed required check).
- Whether GitHub returns BEHIND on a base that is not strict (never seen in this repository).
- The real `gh pr checks --required --json` output when the PR has no required checks but has other checks.
- Everything was checked with the fake `gh` in `tests/`; nothing ran against a real GitHub repository.
