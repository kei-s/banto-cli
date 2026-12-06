# bnt banto start starts the terminal banto

Date: 2026-12-06. PR: #<n>

## Context

`bnt` gives `CLAUDE_CODE_SILENT_TURN_REMINDER=0` to every claude it starts (role terminals, SDK hosts). The terminal
banto was the only claude the user started by hand (`claude --permission-mode auto`), so it did not get the value. The
earlier fix (`20261204-banto-home-silent-reminder.md`) had `bnt doctor` tell the user to put the value in the `env` of
`~/.claude/settings.json`, but that applies to every Claude Code session on the machine, not only to banto-cli's. The
user wants the value as banto-cli's default and only where banto-cli is used.

A project's `.claude/settings.json` (such as the banto home's) cannot set this variable (Claude Code ignores it there).

## Decision

(A) `bnt` owns the start command. `bnt banto start` without `--sdk` replaces itself (`exec`) with the banto's agent
(`agent::bin`, the same lookup as for leads and workers) in the current terminal, in the banto's folder (the same as
`--sdk`: `[banto] cwd` or the banto home), with `--permission-mode auto` and the banto's variables (`agent::role_env`:
`CLAUDE_CODE_SILENT_TURN_REMINDER`, `CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION` and the background shell variable). A
non-empty value the caller already has is kept; an empty or missing one becomes `0`. `--sdk` works as before;
`--take-over` without `--sdk` is a usage error (a terminal banto takes over with `bnt banto register --take-over`).

`bnt banto register` of a terminal banto prints one warning naming `bnt banto start` when its agent has no value; the
registration still succeeds. The `Fix:` of the doctor warning now names `bnt banto start` first, then
`CLAUDE_CODE_SILENT_TURN_REMINDER=0 claude --permission-mode auto`, and says the settings.json `env` applies to every
session. Its condition does not change.

### Guide changes

`share/docs/banto.md`: the lines on where the banto's agent starts and on auto mode now say a terminal banto is started
with `bnt banto start`. This cannot be a command, a hook or a check alone: the user starts the banto before any hook of
the banto runs, so the guide (and the README and tutorial) has to name the command; the register warning and the doctor
warning catch a banto started another way.

## Options not chosen

- A shell alias or function in the user's shell config: it is personal config that `bnt` would have to write and keep
  in step with each shell, and a claude started without it still lacks the value.
- A SessionStart hook of the `bnt` plugin: its `CLAUDE_ENV_FILE` only affects the Bash commands that run later, not the
  claude process that reads the variable, and a plugin's `settings.json` drops `env`.
- Keep the settings.json `env` fix as the main advice: it changes every session on the machine.

## Unverified

- That Claude Code reads the variable from the process environment at start in the current version was measured in
  `20261204-banto-home-silent-reminder.md` (up to 2.1.329); it was not measured again here.
- `bnt banto start` was run only against a fake claude in tests, not against a real claude in an `hc` terminal.
