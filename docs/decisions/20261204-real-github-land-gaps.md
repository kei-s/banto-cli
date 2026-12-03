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

<!-- (2) and (3): later tasks add here -->

## Options not chosen

- (1) Compare `statusCheckRollup` with the required names of the base protection and wait while one is missing:
  `bnt` reads no protection now, and `mergeStateStatus` already says BLOCKED in that moment; it would add a rule of
  `bnt`'s own about checks.
- (1) Read the exit code of `gh pr checks` (1 as failed): exit 1 also means "no checks" and "no required checks",
  so a PR right after a push would read as failed.

## Unverified

- (1) Whether real GitHub can show the PR CLEAN (not BLOCKED) while no required check is attached. In PR #56 it
  was BLOCKED every time; a repo whose required checks are missing from the PR would then merge on GitHub's word.
- (1) The serial path was not run on real GitHub (this repository allows auto-merge).
