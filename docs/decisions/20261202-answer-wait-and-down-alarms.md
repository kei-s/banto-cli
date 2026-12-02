# Alarms for waits that never end: answer-wait, banto-down, agent-blocked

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

A usage-limit wait (agent-limited) is not part of this change: bnt records no signal for it yet. It would be one more
function next to these three.

## Options not chosen

- Thresholds in hours (`answer_wait_h`): two units for two keys; minutes for both keeps one form.
- Checking the banto's agent pid (`context::banto_unreachable`) for banto-down: it reads the process table, and the
  terminal state that delivery and the watcher store already says gone. Kept to the ledger.
- A lead's own BLOCKED: a lead asks the banto with a `question`, which answer-wait covers.

## Unverified

- How often a terminal banto that ended keeps a live state in `terms.status` (when neither the watcher nor a delivery
  wrote `gone`); then banto-down does not ring.
- The defaults (4 hours, 30 minutes, 5 minutes of grace) are not tuned against real use.
