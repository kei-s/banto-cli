# bnt branch-rule finds the branch rule of a repository

Date: 2026-12-04. PR: #58

## Context

Since [20261204-integration-branch-name.md](20261204-integration-branch-name.md), `bnt start --branch <name>` can give the integration branch a name that follows the target repository's rule. But nothing told the banto where that rule is: it is written in free text in the repository's docs (`AGENTS.md`, `CLAUDE.md`, `CONTRIBUTING.md`), and sometimes enforced by a GitHub ruleset (`branch_name_pattern`). Leaving "go and read the docs" to the banto means each banto reads different files, may skip the rulesets, and may forget the step.

## Decision

- A read-only command `bnt branch-rule <repo>` (`src/cli/branchrule.rs`, plain functions in `src/branchrule.rs`):
  - reads `AGENTS.md`, `CLAUDE.md` with its `@path` imports followed one level, `.github/CONTRIBUTING.md`, `CONTRIBUTING.md` and `docs/CONTRIBUTING.md`, in this order and each file once (the list is `branchrule::RULE_FILES`);
  - prints a `Rule-source: <file>:<line>` and `Rule: <text>` pair for each line whose text, or a heading it is under, holds `branch` (in any case), or one `Rule: none`;
  - reads the rulesets of the `origin` GitHub repository with GET only, through the gh of `BANTO_GH_BIN` and the gh time limit, and prints `Pattern: [not] <operator> <pattern>` for each `branch_name_pattern` rule, `Pattern: none` when there are none, or `Pattern: unknown (<reason>)` when they cannot be read (no gh, no GitHub origin, a gh error or the time limit);
  - ends with `Default: banto/<theme>`, the name `bnt start` gives without `--branch`;
  - exits 0 in all these cases, so the file results stay usable when GitHub cannot be read. A `<repo>` that is not the top of a git repository is exit 2 with a Fix line.
- Where to read and what was found is now a command. Only "rule text -> branch name" stays a banto judgment, with this one output as its input and the `--branch` value as its answer.
- `Regex` patterns are shown, not matched (no regex dependency).

### Guide changes

- `share/docs/banto.md`, "Arguments of start": one line for `--branch <name>` (kind repo and machine): run `bnt branch-rule <repo>` first; if it shows a `Rule:` or `Pattern:` line (not `none`), pass `--branch` with a name that follows them; otherwise leave `--branch` out.
- `share/docs/ask-rules.md`, "Go on without asking", the line about merging the integration branch: the parenthesis no longer names `banto/<theme>`; it says the job's `jobs.branch`, the `branch` that `bnt show <job> --json` prints. With branch names from the repository's rule, `banto/<theme>` is only one of the names.

The banto.md line cannot be a command, a hook or a check: turning a free-text rule ("name it `<type>/<short-topic>`") into a name for this job is a judgment about the job's content. The part that can be deterministic (which files and rulesets to read, which lines to pick) is now `bnt branch-rule`; the guide line only says when to run it and what to do with its output. The ask-rules.md change corrects a name in existing text.

## Options not chosen

- A: the banto reads the repository's docs itself, with only a guide line. Each banto would read different files, could miss the rulesets, and nothing would show what it read.
- C: a branch name template per repository in the user config. The rule already lives in the repository (docs, rulesets); a copy in the config gets out of date, and [20261204-integration-branch-name.md](20261204-integration-branch-name.md) already left it out because no caller needed it.

## Unverified

- Real repositories with rulesets: tested only with a fake gh. Rulesets of an organization that apply to the repository are in the list GitHub returns by default (`includes_parents`), but this was not checked against a real organization.
- Disabled rulesets are shown like active ones.
- A GitHub Enterprise origin (a host other than `github.com`) is `Pattern: unknown`.
- Lines that hold `branch` but are not a naming rule (for example about merging) are shown too; the banto reads past them.
