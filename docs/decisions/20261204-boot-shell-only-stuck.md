# A launch that shows only a shell at the limit is stuck

Date: 2026-12-04. PR: #66

## Context

`workers::wait_started` checks that a launched agent started. When it cannot confirm that within the limit and the
screen is not at a prompt, it writes a `boot-pending` row in events and returns exit 0: the terminal is live, and the
load can delay both the SessionStart hook and hc's status.

In a dry run with a real terminal, the screen showed only the shell prompt (the agent was not running), but
`wait_started` still returned `boot-pending` with exit 0. The delivery side (`hc::presence`) already tells "only the
shell is left" (`Presence::Shell`); the start check did not use that rule. Only the quit words of the trust prompt
(`quit_mark`) ended the start check with `Seen::AgentGone`.

## Decision

At the limit, in the branch that is not at a prompt, when the last hc status was none and the screen shows only a
shell, `wait_started` stops with exit 5 through its `stuck` path: an events row `boot-stuck` with seen `agent-gone`,
and no `boot-pending` row. The fix line tells the user to look at the screen with `hc read <term>` and run the command
again.

- "Only a shell" is decided in one place: `hc::shows_only_shell` (no input box of the agent, and either the quit words
  of the trust prompt or a last line that is a shell prompt with no frame of the agent). `hc::presence` calls it too.
- Before the limit nothing changes. A screen that is not only a shell, or a terminal with a hc status, still gives
  `boot-pending` and exit 0. An agent that needs the SessionStart mark keeps its own path (exit 13).

## Options not chosen

- Stop as soon as the screen shows only a shell, before the limit: the shell prompt shows right after launch, before
  the agent draws its screen, so this would stop launches that are fine.
- A new `Seen` value for this case: the meaning is the same as `agent-gone` (the agent is not running and only the
  shell is left), so a new stored word would split one meaning in two.
- Also stop when hc has a status: a status means the agent reports to hc, so the screen alone is not enough to call it
  gone.

## Unverified

- Not checked again with a real terminal; the test uses the fake hc with no status and a screen of only a shell
  prompt.
- A shell prompt that does not end with `$`, `%`, `#` or `[nyae]?` is not seen as a shell, and still gives
  `boot-pending`.
