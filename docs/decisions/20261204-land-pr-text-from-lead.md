# bnt land stops before the PR without a title and body from the lead

Date: 2026-12-04. PR: #<n>

## Context

`bnt` works on other people's repositories. Their rules for PRs differ: language, a title form such as Conventional
Commits, the sections of the body. Only the lead reads those rules (the target repository's `AGENTS.md`, `CLAUDE.md`,
`CONTRIBUTING.md`). `bnt pr create` already requires `--title` and `--file`, but `bnt land` (`20261202-lead-land.md`)
created the PR without them: the title was the job's theme (`k-mail-minimum-values`) and the body a fixed list made
from the briefs (`reports/land-pr-body.md`). Another tool made PRs in exactly this form, against the rules of the
repository. Every other place where `bnt` names a branch or writes a commit message was read too (the report of this
change lists them); only this one makes up PR text.

## Decision

- `bnt land` takes `--title` and `--file` together (one without the other is a usage error, exit 2). When it reaches
  the PR step without them, it does not create a PR: it stops with `Stopped: pr-text` (exit 17), a line that tells the
  lead to read the target repository's rules first (`names::REPO_RULE_FILES`), and the Next
  `bnt land --title '<title>' --file <body.md>` in the background form. The steps before it (verify, merge, the
  integration verify, sync) already ran; the next land finds them done and goes on to the PR.
- The generated body (`pr_body`, `names::LAND_PR_BODY`) is deleted.
- `bnt help pr` says land stops without them and that the title and body follow the target repository's rules.
- Merge commit messages stay in git's own forms (`Merge branch '<branch>'`, `Merge origin/<base> into <branch>`), and
  the `banto/` branch prefix stays: a commit-message linter such as commitlint skips `Merge ...` messages by default,
  the squash or merge commit on GitHub takes the PR title or GitHub's own form, and `bnt` relies on the prefix to
  know its own branches (`src/pretool.rs`). A repository that needs another branch form is a later change.
- `spec/` does not change: the stop is one more `Stopped:` end of land before `flow::pr_create`, which keeps its
  approval gate; land takes no new lock, wait or approval (Mail, Slots and Approval model none of the PR text).

## Options not chosen

- Keep the theme and the generated body as a default and only warn: the PR is already made in the wrong form when the
  lead reads the warning.
- Make `--title` and `--file` required for every land: land runs many times before the PR step, when no title can be
  written yet.
- `bnt` reads the target repository's rule files itself: the rules are prose; following them is the lead's judgment.

## Unverified

- Whether leads write good titles and bodies after the stop; not measured on a real job.
