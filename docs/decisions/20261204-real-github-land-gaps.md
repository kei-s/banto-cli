# Gaps between the fake gh and real GitHub seen while landing PR #56

Date: 2026-12-04. PR: #63

## Context

PR #56 was watched on real GitHub every ~8 s with `gh pr view`, `gh pr checks --required --json name,bucket` and
`gh pr checks --json name,bucket` (2026-12-03). Three moments did not match what the fake `gh` in `tests/` shows:

1. No checks reported. Right after a push, every check of the old head is gone: `gh pr checks --required` and
   `gh pr checks` print `no checks reported on the '<branch>' branch` with exit 1. A few seconds later the new run
   has checks that are not required while the required ones are not attached yet: `gh pr checks --required` prints
   `no required checks reported on the '<branch>' branch` with exit 1. Both times `gh pr view` showed OPEN,
   `mergeStateStatus` BLOCKED, auto-merge on.
2. After a rerun of a required check, GitHub showed the PR CLEAN for about 8 s before the check was attached again.
3. Auto-merge stayed on after a later push to the PR.

## Decision

- (1) No code change. `bnt` does not read `statusCheckRollup` to wait for a PR (only `bnt post rework --from-pr` reads it, for
  the failed checks it writes out), and it reads no branch protection. The waits read the required checks with
  `gh pr checks <n> --required --json name,bucket` (`gh::required_failed`), which decides by the JSON, not the exit
  code: output that is not JSON, such as both messages above, gives no failed check, and the wait goes on. Whether
  the PR can merge is GitHub's `mergeStateStatus`, which was BLOCKED. With the fake `gh` in both states (an empty
  `statusCheckRollup` and "no checks reported"; only a check that is not required and "no required checks
  reported"), `bnt land` on auto-merge stopped with `Stopped: hold` (exit 17, `Phase: merge-wait`), and on the
  serial path it merged nothing and ended with `Not yet:` (exit 16). The fake `gh` now gives the second message too
  (`gh/pr-checks-none-required`), and `land_waits_while_github_reports_no_checks` in `tests/flow.rs` keeps both
  cases on both paths.

- (2) A required check read before for the PR head and missing now means "not read yet". Every PR read that judges
  (the enable pre-read, the serial merge, `bnt wait --pr`, `bnt next` / `bnt land` and the held-PR reader) notes the
  names that `gh pr checks <n> --required --json name,bucket` lists, per PR head, in an events note
  (`op=checks-seen`, only names not noted before; `flow::note_checks`). When a name noted for the current head is
  missing from the current read (`flow::mark_missing`), `PrView::change_in` gives no `Ready` on the serial path, and
  `bnt automerge enable` does not call `gh pr merge --auto` (gh merges a CLEAN PR at once) and ends with exit 16 to be
  run again. A new head starts with no names, so it behaves as before until its first read. Why: it reads only
  GitHub's own values (no protection read), adds no waiting when all checks are present, and is the same rule as (1)
  in the same read.
- (3) After the merge, `bnt next` and `bnt land` print `Merged head <short> differs from the approved head <short>` when
  the `headRefOid` of the merged PR is not the ledger's `jobs.pr_head` (the approved head, or the head an approval
  carried to), in the merged phases (install, installed, base-merged) and in the installed draft line of the info. No
  change to auto-merge and no new gate. Why: the owner chose to be told, not a re-gate or a merge by `bnt` itself.

## Options not chosen

- (1) Compare `statusCheckRollup` with the required names of the base protection and wait while one is missing:
  `bnt` reads no protection now, and `mergeStateStatus` already says BLOCKED in that moment; it would add a rule of
  `bnt`'s own about checks.
- (1) Read the exit code of `gh pr checks` (1 as failed): exit 1 also means "no checks" and "no required checks",
  so a PR right after a push would read as failed.

- (2) B: two reads in a row, both CLEAN with the same head and checks: one more poll on every merge (adds waiting), and
  it closes the window only when the gap between reads is longer than the window.
- (2) C: auto-merge only, never merge at once (drop the serial path, call `enablePullRequestAutoMerge` directly): repos
  without auto-merge lose `bnt`'s merge, and GitHub's own auto-merge in the window is not known.
- (3) A: detect the head change while the PR is open and run the enable gate again (disable, carry or ask again): more
  code and a model change, and it still misses a merge that comes before the next read.
- (3) B: `bnt` merges itself with `--match-head-commit` (no GitHub auto-merge): the only full guarantee, but it adds a
  poll delay to every merge and needs a process that stays to merge.

## Unverified

- (1) Whether real GitHub can show the PR CLEAN (not BLOCKED) while no required check is attached. In PR #56 it
  was BLOCKED every time; a repo whose required checks are missing from the PR would then merge on GitHub's word.
- (1) The serial path was not run on real GitHub (this repository allows auto-merge).
- (2) How long the CLEAN window lasts under load (one read in it was seen, 0 to 16 s), and whether a rerun of a
  failed required check also gives it.
- (2) A first read of a head that is already inside the window notes nothing, so it behaves as before.
- (3) It does not prevent a push from outside `bnt` from being merged; it only reports it after the merge.
