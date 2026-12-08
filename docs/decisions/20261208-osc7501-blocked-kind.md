# The status OSC also writes blocked with a kind

Date: 2026-12-08. PR: #<n>

## Context

For a lead's, worker's or reviewer's agent that does not report its status to hc itself, bnt's hooks write the OSC 7501
status into the agent's pty (`src/hook/hcstatus.rs`): working on UserPromptSubmit and PreToolUse, idle on a Stop that
ends the turn. They never wrote blocked, so hc and rex showed such an agent as working while it waited on a permission
prompt or on a question to the user. The OSC 7501 Program Status Protocol has `state=blocked` ("cannot continue until
the user does something") with `kind` = `permission`, `question` or `auth`, and hc already stores `kind`.

## Decision

- `hcstatus::State` gets `Blocked(BlockKind)` with `BlockKind::{Permission, Question}`. The sequence is
  `ESC ] 7501 ; state=blocked:kind=<kind>:app=<osc_app> BEL`, written in one write, with `app` as every other write
  (each report replaces the record whole).
- The Notification hook (`bnt hook notification`) with `notification_type` `permission_prompt` writes
  `kind=permission`. Like the Stop path it reads only the meta row of the stored decision: no hc, no ps.
- A PreToolUse of the agent's ask tool (`Profile::ask_tool`; Claude Code: `AskUserQuestion`) writes `kind=question`
  instead of working. The next PreToolUse of another tool, UserPromptSubmit and a turn-ending Stop write working or
  idle as before, so the blocked record goes once the user answers.
- Nothing changes for an agent that reports itself, a session without `BANTO_ROLE` or `HC_TERMINAL_ID`, or
  `status_osc = false`.
- Effect on delivery: bnt reads hc's state. `hc::Peer::Blocked` does not take a send (delivery waits instead of typing
  into the prompt), and `src/alarm.rs` (agent-blocked) counts how long a terminal stays blocked. For an agent that
  reports itself, Claude Code's own blocked status already takes this path; this change gives the same picture for
  agents that do not report themselves. A message to such an agent now waits while it is on a permission prompt or a
  question, and a long wait raises the agent-blocked alarm.

## Options not chosen

- A separate profile field for the question tool: `Profile::ask_tool` already names the agent's ask tool, so one name
  is kept in one place. For Codex it is `request_user_input`, so a Codex agent that does not report itself also gets
  `kind=question` when it calls that tool through PreToolUse.
- `auth`, `progress` and `msg`: no caller needs them.

## Unverified

- How hc and rex show the blocked record on a real terminal (the tests write to a file in place of the pty).
- Whether Codex runs PreToolUse for `request_user_input`.
