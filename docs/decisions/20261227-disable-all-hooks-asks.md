# Turning all hooks off asks the user

Date: 2026-12-27. PR: #<n>

## Context

`docs/decisions/20261227-default-rights-and-removed-hooks.md` made a removed hook ask the user, and lists
`disableAllHooks` as still not seen. This record closes that limit: one line that turns off every hook was merged
without a question, while removing one deciding hook was not.

From the official docs (https://code.claude.com/docs/en/settings-reference and https://code.claude.com/docs/en/hooks,
read on 2026-12-27):

- `true` turns off the hooks, a custom status line and a custom file suggestion command. Without the key, hooks run.
- The key is read from any settings file, and the value left after settings precedence counts. So `true` in a repository
  also turns off the user's own hooks there.
- Only managed settings can turn off managed hooks.

## Decision

A settings file where `disableAllHooks` is `true` at the head and was not `true` at the merge base (`false`, no key or no
file) is a hit of the kind permission. The reason says that all hooks are turned off.

- It counts in the home settings and in any other repository, also when the file has no hooks: the hooks that it turns
  off may be in the user's other settings.
- `true` on both sides, `true` that goes away, and an added `false` are not hits.
- A value that is not a boolean is "cannot read", like the other known keys.

Measured on 542 past changes of four repositories:

| | changes that are asked about |
|---|---|
| before | 8 |
| after | 8 |

No past change in these repositories has the key. So the numbers say only that the rule costs nothing with the habits of
today. They do not show how often it would be right to ask. The home settings repository is not among the four.

## Options not chosen

- Count it only when the settings of the repository have a deciding hook (`PreToolUse` or `PermissionRequest`): this
  misses the user's own hooks, which are turned off too.

## Unverified

Still not seen, so merged without a question:

- A removed `"disableAllHooks": false`. In a repository it overrides a `true` in the user settings, so removing it can
  turn the hooks off. The change does not show the user settings.
- A removed hook of another event (such as `PostToolUse` or `Stop`) in an ordinary repository.

The effect of the key was read in the docs, not tried in Claude Code.
