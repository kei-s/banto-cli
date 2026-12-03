# Decide the three Today lines left in the models

Date: 2026-12-04. PR: (this PR)

## Context

`docs/decisions/20261201-spec-gap-today.md` added "Today" instances to the Quint models: each one stands for code that
does not hold a property yet. Later records fixed most of them. Three were left, because each needed a choice of the
owner, not only a fix:

- MailTodayNoLimitResume (`StuckAgentIsTold` in `spec/Mail.qnt`): nothing starts an agent again after its usage limit
  ended.
- WakeTodayHeldReasonAgain (`HeldWakeOncePerHold` in `spec/Wake.qnt`): a reason of a held PR that went away and came
  back wakes the banto again in the same hold.
- ApprovalTodayChildUngated (`NoOutsideOpWithoutApproval` in `spec/Approval.qnt`): a child process of an agent (another
  `claude` it starts) runs an always-ask tool without the pre-tool gate.

The owner chose one option for each, from two investigations of origin/main 4c4c327. This record holds all three.

## Decision

### Limit resume

Option A: the property is relaxed, and the code does not change. The start of an agent after its usage limit is the
environment's, as `BantoResume` in `spec/Wake.qnt` is for the banto: Claude Code continues the task by itself after
the usage limit resets (since v2.1.234, on by default, `autoContinueAtUsageLimit`; see
https://code.claude.com/docs/en/interactive-mode, "Wait for a usage limit to reset"), or a person types to it. If
`bnt` started it too, the agent could continue twice, or cancel the wait of the automatic continue.

What `bnt` owes is to keep the banto told. The `agent-limited` alarm (`alarm::agent_limited`) stays while the mark of
`hook::limited::record` is there, and only the next normal turn of that role (`Stop` or `UserPromptSubmit`,
`hook::limited::clear`) drops it; the end of the limit alone does not. So the relaxed property holds with no code
change.

In `spec/Mail.qnt`:

- `StuckAgentIsTold` is now: no agent in `Stalled` (which includes `"lifted"`) is left without `alarmed` when the run
  stops. A `"lifted"` agent that is alarmed is no longer a violation.
- `Resume` is an environment step with no guard; `CanStep` drops its clause for `"lifted"`.
- The flag `NO_LIMIT_RESUME` and the instance `MailTodayNoLimitResume` are removed.
- `spec/expect.txt` gets `Mail MailNoBlockedAlarm invariant:StuckAgentIsTold`, so the property keeps a broken variant
  (with no alarm, a stalled agent is never told).

### Held reason again

Option A: the property is relaxed, and the code does not change. `heldpr::refresh` wakes again on purpose: a read with
no change clears the mark ("the trouble went away: a new one wakes again"), and `limits::HELD_PR_WAKES_MAX` = 3 bounds
the wakes of one hold. A reason that came back is a new situation (a flaky check failed again, the base moved again),
and the banto should judge it again; a wake once per hold would leave such a job held with nobody told.

In `spec/Wake.qnt`:

- The behavior of the old flag `HELD_REASON_AGAIN` is the design: a read where the trouble went away clears its mark.
  The flag and the instance `WakeTodayHeldReasonAgain` are removed.
- A new history variable `hcleared` counts, per reason, how often it went away after a wake for it in this hold. `Hold`
  resets it.
- The property is renamed `HeldWakeOncePerEpisode`: `not(hdead) and hwakes <= HELD_MAX and
  HR.forall(r => hgiven.get(r) <= 1 + hcleared.get(r))`. Its old broken variant `WakeHeldNoLiveCheck` still breaks it
  (`hdead`).
- A new broken variant `WakeHeldNoMark` (flag `HELD_NO_MARK`: the held wake writes no mark) wakes the banto at every
  read while the trouble is there, and breaks the property.
- No K changes: `HELD_MAX` stays 3, as `HELD_PR_WAKES_MAX`.

### Child claude

The pre-tool hook of the lead and the banto also denies starting a child `claude` (`claude`,
`@anthropic-ai/claude-code`), the way it already does for the worker and the reviewer. Today a plain `claude -p` that a
lead starts is often gated: the `bnt` plugin is installed at user scope, and pre-tool finds the role by the pid of the
parent agent. But a child started with `--bare`, with `--setting-sources` without user, with another
`CLAUDE_CONFIG_DIR`, or detached by `nohup` runs no `bnt` hook or is not matched to the agent, and pre-tool then lets
it through (it fails open when it finds no agent). Denying the start is small and deterministic, and fits the guard's
aim (to stop slips of an agent, not an attacker). Another task of this request makes the code change and moves
ApprovalTodayChildUngated to a broken variant.

## Options not chosen

Limit resume:

- B: A, and also tell the state after the limit: take the `quota_auto_resume_stale` and `quota_auto_resume_disabled`
  notifications into `bnt hook notification`, change the alarm text to "the limit ended but it does not go on by
  itself", and add the reset time read from `last_assistant_message` when it can be read. Not now: it is not known
  whether these notifications come in the terminals `bnt` starts; it can be added when an agent really waits.
- C: `bnt` starts the agent again itself (guess the reset time, then `hc send` or an input to the SDK host). Not
  chosen: it would race the automatic continue of Claude Code, spend requests while the limit holds, and no structured
  field gives the reset time.

Held reason again:

- B: change the code to wake once per reason in one hold (keep the set of reasons woken for, do not clear it on a read
  with no change). Not chosen: a reason that came back would not be told again in that hold, and `bnt status` has no
  held PR alarm to catch it.
- C: A, and also keep the mark when GitHub answers `mergeStateStatus: UNKNOWN` (a read that cannot judge), to drop the
  wakes with no news. Not now: first count how often it happens (the `OP_HELD_PR_WAKE` events of the ledger).

Child claude:

- 1: narrow the property (a child process is outside the model) and only record the limit. Not chosen: it leaves the
  hole as it is.
- 2: make the gate follow the child (a `claude` shim on the PATH of the roles that adds `--plugin-dir` and refuses
  `--bare`, and pre-tool denies when it cannot match an agent that has `BANTO_BIND`). Not chosen: many parts, and an
  absolute path, `npx` or a script of the Agent SDK still gets past it.

## Unverified

- The `quota_auto_resume_*` notifications, and a real `StopFailure` on a usage limit, were not seen. It is also not
  seen that the turn of the automatic continue runs `Stop` (which drops the alarm).
- How often a held PR wakes the banto a second time in one hold.
- A real child `claude` was not started.
