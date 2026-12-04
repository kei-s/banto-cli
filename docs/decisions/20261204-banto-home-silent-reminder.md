# Warn in doctor when a terminal banto may get the built-in nudge

Date: 2026-12-04. PR: #<n>

## Context

`bnt` gives `CLAUDE_CODE_SILENT_TURN_REMINDER=0` to every claude it starts (role terminals, SDK hosts), to stop the
Claude Code nudge after silent turns ("The user hasn't heard from you…"). The nudge pushes the agent to write narration,
which conflicts with the [output] rule. A terminal banto is different: the user starts its claude by hand in the banto
home, so it gets only the user's environment and settings.

Two ways were compared: (A) `bnt` writes the variable into the `env` of `.claude/settings.json` in the banto home;
(B) `bnt doctor` warns when nothing gives the variable.

Claude Code ignores this variable in a project's `.claude/settings.json` and `.claude/settings.local.json`. The installed
Claude Code (2.1.336) has the variable in its list of keys that project-scoped settings cannot set, and prints "… is
ignored — project-scoped settings can't set this key. Set it in ~/.claude/settings.json or managed settings instead."
(read in the binary; no model was run). The banto home is such a project folder, so (A) would write a value that has no
effect.

Measurement (read only, no model call) over the Claude Code conversation logs of one machine (`~/.claude/projects/*/*.jsonl`,
2,986 sessions from 2026-10-25 to 2026-12-04; 1,269 have at least one `silent_turn_reminder` entry). The logs do not
record the environment, so whether a session started with the variable was told by its folder and date: sessions whose
folder is under the state root of the tool that starts agents with the variable, started after that tool was installed
with the change (2026-11-20 09:30 UTC), count as "with the variable"; all others as "without".

| Claude Code | sessions | with a nudge |
|---|---|---|
| up to 2.1.329, with the variable | 22 | 0 |
| up to 2.1.329, without (same tool, before the install) | 756 | 700 |
| up to 2.1.329, without (other folders) | 677 | 499 |
| 2.1.330 and later, with the variable | 1,096 | 0 |
| 2.1.330 and later, without | 436 | 1 |

- Up to 2.1.329 the variable matches the stop: 0 of 22 sessions with it got a nudge, against 93% of the same tool's
  sessions just before. Only 22 sessions, all on one day.
- From 2.1.330 (first seen 2026-11-20) the nudge almost stopped for every session, with or without the variable (1 of
  436 without). So these sessions cannot show whether the variable stops it.
- Sessions whose variable came only from a settings.json `env`: 0. No settings file on the machine has the variable.

## Decision

(B). `bnt doctor` prints a warning (not NG; the banto still works) when neither the environment doctor runs in nor the
`env` of the personal Claude Code settings.json (`$CLAUDE_CONFIG_DIR/settings.json` or `~/.claude/settings.json`) has
`CLAUDE_CODE_SILENT_TURN_REMINDER`. The `Fix:` says to add `"CLAUDE_CODE_SILENT_TURN_REMINDER": "0"` to `env` in that
file. A value the user set, even one that keeps the nudge, gets no warning. The check sits with the other checks of the
personal settings in `src/agent/claude/settings.rs` and takes the name and value from `SILENT_TURN_REMINDER_VAR` and
`SILENT_TURN_REMINDER_OFF`.

## Options not chosen

- (A) Write the variable into the banto home's `.claude/settings.json`: Claude Code ignores it there (see Context).
- Write it into the personal `~/.claude/settings.json` from `bnt` (install or `banto home`): it changes the user's own
  settings and stops the nudge for every claude the user runs, not only the banto.
- Make the warning an NG: the banto works without it, and the nudge seems mostly gone from 2.1.330.

## Unverified

- That the variable stops the nudge from 2.1.330 on: the nudge almost never shows there, with or without it.
- The variable is not in the official documentation; a later version may rename it or drop it.
- doctor reads its own environment, which is not always the environment the user starts the banto's claude in. Managed
  settings are not read.
