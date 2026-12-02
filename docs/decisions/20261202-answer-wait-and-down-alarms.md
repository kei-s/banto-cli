# Alarms for waits that never end: answer-wait, banto-down, agent-blocked, agent-limited

Date: 2026-12-02. PR: #<n>

## Context

An answer the owner owes can sit for days, and a banto that went down leaves messages unread with nobody told. In a
sister tool this stopped work for three days. `bnt status` already shows alarms (`sdk-lost`, `verify-stuck`, ...), but
none of them covers a wait on a person or on a stopped banto. This change shows these waits; it does not cut tokens.

## Decision

`alarm::collect` adds three kinds (`names::ALARM_*`), each one plain function that reads only ledger rows that already
exist (no schema change, no outside command; the UI runs `status --json --all --no-hc` every few seconds):

- `answer-wait`: a `question` or `final` to the banto of a job that is not done, with no `done_at` and not withdrawn,
  posted `[limits] answer_wait_min` minutes ago or more. One alarm per message, with the job; the line says
  `bnt show <ID>` and `bnt post answer <ID>`.
- `banto-down`: a message to the banto is unread, and the newest banto terminal (`terms` role banto) is missing or its
  state is `gone`, `lost` or `closed`. It rings only when both have held for 5 minutes (`BANTO_DOWN_GRACE_MS`, the same
  idea as `VERIFY_GRACE_MS`), so a banto restart does not ring. The line says `bnt banto start --sdk` or
  `bnt banto register`.
- `agent-blocked`: for a job that is not done, a lead, worker or reviewer terminal whose state is `blocked` (a
  permission prompt) since `[limits] agent_blocked_min` minutes or more, or a worker's last report whose STATUS is
  BLOCKED or NEEDS_CONTEXT with no message to or from that worker since, as old. The line names the job, the task and
  what to do.

The thresholds are `[limits]` keys with env overrides, environment > config > default, like the other `[limits]` keys:
`answer_wait_min` (`BANTO_ANSWER_WAIT_MIN`, default 240 = 4 hours) and `agent_blocked_min` (`BANTO_AGENT_BLOCKED_MIN`,
default 30). The defaults are a first choice, each in one constant in `src/config.rs`; the owner may change them.
The banto-down grace is a constant, not a key: no caller needs to tune it yet.

### The limited signal (agent-limited)

Claude Code runs the hook event `StopFailure` instead of `Stop` when a turn ends on an API error
(https://code.claude.com/docs/en/hooks#stopfailure). Its input has the common fields (`session_id`, ...) and `error`
(the error type: `rate_limit`, `authentication_failed`, `billing_error`, `server_error`, ...), with optional
`error_details` and `last_assistant_message`; its output is ignored.

- The Claude Code plugin's hooks.json registers `bnt hook stop-failure` (`names::HOOK_STOP_FAILURE`) on `StopFailure`.
- The handler (`src/hook/limited.rs`) finds the role as the other hooks do: the registered banto by its session ID,
  else the bound lead, worker or reviewer. It writes the meta row `agent_limited:<role>[:<job>]` with JSON
  `{at, role, job, error}`. No new column or table: meta already holds per-terminal hook marks (`hook_turn_end`).
- The next normal turn of the same role, its `Stop` or its `UserPromptSubmit`, deletes the row (it reads first, so most
  turns do not write).
- `agent-limited` rings for each row at once (no threshold: an agent stopped on an error does not go on by itself),
  for the banto and for a role of a job that is not done. The line names the error type and says to type to the agent
  when the limit resets (the banto: or `bnt banto start --sdk`).
- Every error type counts, not only `rate_limit`: each one ends the turn and leaves the agent waiting.

## Options not chosen

- Thresholds in hours (`answer_wait_h`): two units for two keys; minutes for both keeps one form.
- Checking the banto's agent pid (`context::banto_unreachable`) for banto-down: it reads the process table, and the
  terminal state that delivery and the watcher store already says gone. Kept to the ledger.
- A lead's own BLOCKED: a lead asks the banto with a `question`, which answer-wait covers.

## Unverified

- How often a terminal banto that ended keeps a live state in `terms.status` (when neither the watcher nor a delivery
  wrote `gone`); then banto-down does not ring.
- The defaults (4 hours, 30 minutes, 5 minutes of grace) are not tuned against real use.
- `terms.status` of workers and leads is only updated when the watcher, a delivery or a wait copies the hc state, so a
  `blocked` may stay after the permission wait ended, and agent-blocked rings falsely until the next copy.
- `StopFailure` was not seen from a real usage limit here; the test feeds the documented input. A Codex agent has no
  such event, so its limits do not ring. An agent that ends while limited (no later Stop) keeps its row: a new
  conversation of the same role clears it on its first prompt, but a role that never comes back rings until its job is
  done (the banto's row stays until a banto turn).
