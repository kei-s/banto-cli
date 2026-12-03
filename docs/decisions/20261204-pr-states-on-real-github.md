# What real GitHub shows for the PR states that bnt reads

Date: 2026-12-04. PR: (this PR)

## Context

`20261204-pr-wait-follows-github.md` and `20261204-land-after-approval.md` left these Unverified lines, among others:

- "Whether GitHub returns BEHIND on a base that is not strict (never seen in this repository)."
- "The real `gh pr checks --required --json` output when the PR has no required checks but has other checks."
- "Real GitHub: whether mergeStateStatus stays BEHIND for some seconds after sync pushed".
- "Everything was checked with the fake `gh` in `tests/`; nothing ran against a real GitHub repository."

Until now `PrView::change_in` and `bnt land` after the approval were checked only with the fake `gh`. Some of the
lines can be read on real GitHub before this PR exists; the others need a PR that `bnt land` runs on.

## Decision

- No code change to `PrView::change_in` or `bnt land`. What real GitHub showed matches the table of
  `20261204-pr-wait-follows-github.md`.
- Observed on 2026-12-04 in `<owner>/<repo>` (this repository). Main protection: required checks `ci` and `spec`,
  `strict: false`; `allow_auto_merge: true`.
  - BEHIND on a base that is not strict: open PR #46 was behind main by 60 commits and PR #54 by 20
    (`gh api repos/<owner>/<repo>/compare/main...<head>`, the `behind_by` value). Both showed `mergeStateStatus`
    CLEAN and `mergeable` MERGEABLE, not BEHIND (`gh pr view <n> --json mergeStateStatus,mergeable`). On this base
    that is not strict, GitHub did not return BEHIND, so `bnt` would not wake or sync for these PRs.
  - Checks that are not required: `gh pr checks 54 --required --json name,bucket` printed
    `[{"bucket":"pass","name":"spec"},{"bucket":"pass","name":"ci"}]` while PR #54 also had checks that are not
    required (`models`, `verify` and the `verify ...` matrix of `spec.yml`). So `--required` leaves them out, as
    row 5 of the table expects.
- From reading the code: `bnt pr create` takes an open PR of the integration branch
  (`gh pr view <branch> --json url,state`, `src/flow.rs`) instead of making a new one. So `bnt land` can run on a PR
  that `bnt` did not create.
- The rest of the Unverified lines are checked on this PR's own run, with `bnt land` after the approval: a throwaway
  `bnt` ledger is bound to this PR by real `bnt` commands (`bnt start --branch <the PR branch>`, a worker with no
  commit, `bnt merge`, `bnt pr create` taking the open PR, final and the merge approval). The results go into a
  later record; this record writes none of them.

## Options not chosen

- Edit the Unverified lines of the two records: AGENTS.md says old records are not rewritten.
- Wait for this PR's run and write everything in one record: the facts above are known now, and the run may take
  long; a later record adds the rest.
- Make a test repository with a strict base to see BEHIND: it is not this repository's setting, and the serial
  path already refuses a BEHIND PR through gh.

## Unverified

- BEHIND on a strict base (this repository is not strict), and whether mergeStateStatus stays BEHIND for some
  seconds after sync pushed.
- That GitHub keeps auto-merge on when a required check fails; what UNSTABLE and BLOCKED cover; the value while a
  required check runs again, and whether an old cancelled run stays in `gh pr checks --required`.
- `gh pr checks --required --json` on a PR with no required checks at all (#54 had two required checks).
- `bnt land` after the approval on a real PR: checked on this PR's run, written in a later record.
