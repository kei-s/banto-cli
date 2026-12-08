# Every claude that bnt starts keeps its background shells under memory pressure

Date: 2026-12-06. PR: #102

## Context

A lead runs `bnt land` or `bnt wait --timeout 1800` once with Bash `run_in_background` and then stays idle until it
returns. Claude Code 2.1.193 and later stop the background shells of a session when the OS reports critical memory
pressure, if the session has been idle for at least 30 minutes and no turn or subagent runs ("Interactive mode",
https://code.claude.com/docs/en/interactive-mode). That is exactly the state of a lead that waits. Claude Code then
tells the model "Do not start it again on your own … start it again only when asked", so the lead stays idle and the
work that only the wait does (verify reservations, the gate rerun, the steps of land) stops.

The docs say the behavior is turned off with `CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP=1`. The installed 2.1.337
binary reads it as a boolean at start (`1`, `true`, `yes`, `on`, any case) and then does not register its
memory-pressure handler for background shells. Setting it from a shell command inside the session has no effect.

## Decision

- `role_env` (role terminals) and `host_env` (SDK hosts) give each claude that bnt starts
  `CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP=1`. The SDK host sets the same default for its claude in `buildEnv`.
- A value the caller already has is passed as it is, the same as `CLAUDE_CODE_SILENT_TURN_REMINDER`: the user's
  explicit choice wins.
- The name and value are constants in `src/agent/claude/mod.rs` (a Claude Code name, not a bnt name).
- Every role gets it, not only the lead: workers wait in the background too, and one rule is simpler than a per-role
  choice.

## Options not chosen

- Only the lead gets it: a worker's background wait would still be killed, for a small saving in memory.
- Leave it to the user's `settings.json` `env`: the user would have to know about it, and bnt would depend on
  `~/.claude` again.
- Restart the wait when it was killed: still needed as a fallback (see Unverified), but it would come after the wait
  was already gone, and the reap message tells the model not to restart.

## Unverified

- That a real reap stops happening with the variable set: read in the binary, not seen on a machine under real memory
  pressure.
- A background shell can also be stopped at a background deadline (30 minutes, or the timeout given, up to 2 hours) when
  a server flag turns it on. This variable does not cover that; noticing a killed wait does.
