# A new workflow without permissions and a removed hook ask the user

Date: 2026-12-27. PR: #<n>

## Context

`docs/decisions/20261227-content-exceptions-before-merge.md` lists forms that are merged without a question. This record
closes two of them: a new workflow without `permissions`, and a removed Claude Code hook. The user wants them asked about
before main-merge leaves the always-ask list.

- A job without `permissions` gets the default rights of the repository. The change does not show them, and they may
  include writes.
- A hook can stop the agent or make it ask. Without the hook, more runs without a question.

## Decision

Both are hits of the kind permission.

- New workflow: when the file is not there at the merge base (or is empty there), each job without `permissions`, on the
  job or at the top, is a hit, in a private repository of the user too. `permissions: {}` and `read-all` count as set.
  The rule for a file that was there stays. A rename is "removed plus added", so a renamed workflow without `permissions`
  is a hit.
- Removed hook: a hook that is in the settings at the merge base and not at the head is a hit. The same hooks count as
  for an added one: every hook in the home settings, only `PreToolUse` and `PermissionRequest` in any other repository. A
  deleted settings file removes its hooks. The order of the hooks does not matter. An edited hook gives two reasons, one
  for the new form and one for the old.

Measured on 542 past changes of four repositories, before and after this change:

| | changes that are asked about |
|---|---|
| before | 8 |
| after | 8 |
| added by the workflow rule | 0 |
| added by the hook rule | 0 |
| added if every removed hook counted in an ordinary repository | 0 |

The changes added six workflows, all with `permissions` at the top. Two changed Claude Code settings, and both only added
a file. So the numbers say that the workflow rule costs little with the habits of today; they say little about the hook
rule. The home settings repository is not among the four.

## Options not chosen

- Read the default rights of the repository from GitHub: another gh call at each merge, and the setting can change later.
- Count every removed hook in an ordinary repository: a hook of another event cannot answer for a person, and the rule
  for added hooks does not count it either.

## Unverified

Still not seen, so merged without a question:

- `disableAllHooks`.
- A removed hook of another event (such as `PostToolUse` or `Stop`) in an ordinary repository.

How often the home settings repository would be asked about a removed hook was not measured.
