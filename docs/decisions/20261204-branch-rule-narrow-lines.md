# bnt branch-rule shows only the branch naming lines

Date: 2026-12-04. PR: #59

## Context

`bnt branch-rule <repo>` ([20261204-branch-rule-command.md](20261204-branch-rule-command.md)) printed every line that holds `branch`, and every line under a heading that holds it. Run on banto-cli itself it printed 7 `Rule:` lines from `AGENTS.md`: all of "Branches, commits and pull requests", with the rules for commit messages, the noreply address, PRs and the actions lockfile. The banto turns the `Rule:` lines into a branch name, so the lines about commits and PRs only cost it reading time.

## Decision

- The candidate lines do not change (a line that holds `branch`, or a line under a heading that holds it; no headings, no fenced code).
- `branchrule::naming_lines` keeps, in order, the first of these sets that is not empty:
  1. the lines with a branch-shaped example: a code span that is one word with a `/` right after a letter, a digit or the `>` of a placeholder, and no file extension (`<type>/<short-topic>`, `feat/login`, `banto/`; not `src/names.rs` or `.github/workflows/actions.lock`);
  2. the lines that hold `name`, `names`, `named`, `naming`, `prefix` or `prefixes` as a whole word (any case; not `rename` or `username`);
  3. all candidates, so a repository whose only rule is "work on a feature branch" still shows it.
- The output form (`Rule-source:` / `Rule:`) does not change.
- On banto-cli the output is now 2 `Rule:` lines: the "Work on a branch ... Name it `<type>/<short-topic>`" line of `AGENTS.md` and the "named `<type>/<short-topic>`" line of `CONTRIBUTING.md`.

Examples come before words because a word alone also matches lines about other names: the `AGENTS.md` line "Names (the binary, ..., branch prefix) live as constants in `src/names.rs`" holds `branch`, `names` and `prefix` but says nothing about how to name a branch.

## Options not chosen

- A fixed maximum count of lines: it cuts by position, not by meaning, and can drop the naming line itself.
- Only `<type>/` examples: misses rules written with a fixed prefix (`feat/...`, `banto/<theme>`) or in words only.
- Words and examples in one set (either one is enough): on banto-cli it kept the "Names ... live as constants" line and, with paths counted as examples, the actions lockfile line.
- Scoring and ranking the lines: more rules to tune and explain, for no caller that needs an order other than the files' order.

## Unverified

- Only banto-cli's own docs and the test repositories were tried; other repositories may write their rule in ways that none of the three sets picks well.
- A naming rule written only in words (no example) is hidden when another candidate line holds a branch-shaped example.
- An example with a dot in it (`release/1.2`) is not counted as an example.
