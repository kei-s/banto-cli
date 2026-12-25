Superseded by 20261213-answer-permission-from-screen.md

# Tell the banto once when an agent waits on a permission prompt

Date: 2026-12-04. PR: #48

## Context

A lead, worker or reviewer that stops on a Claude Code permission prompt waits for the user, and nothing wakes the
banto for it (issue #18, problem 6; issue #30). The `agent-blocked` alarm of PR #22 (`alarm::agent_blocked`) only shows
in `bnt status` and the UI: a banto that is not reading status does not learn that work stopped, so the prompt can
sit until someone looks.

## Decision

- The Claude Code plugin's hooks.json registers `bnt hook notification` (`names::HOOK_NOTIFICATION`) on `Notification`
  with the matcher `permission_prompt` (timeout 10 seconds). Claude Code runs it when its agent has waited on a
  permission prompt for a while (about 6 seconds by the docs). The hook cannot block, and `bnt` never answers the prompt.
- `hook::prompt::record`: for `notification_type` `permission_prompt` from a bound lead, worker or reviewer (the same
  role lookup as `hook::limited`), when the meta mark `<names::AGENT_PROMPT_META>:<role addr>:<job>` is absent, one write
  transaction puts the mark and posts one `info` from that role to the banto with the wake mark (`message::Mark::Wake`,
  body dedup on); then `deliver::deliver_posted` delivers it (the watcher wakes a terminal banto, as for any waking
  info). The body is fixed: which role of which job waits in which terminal, the prompt's words, "Only the user answers
  it: ask the user to answer it in that terminal", and `bnt show <job>`.
- Other notification types, the banto, ui and unbound sessions write nothing. A bad or missing input field is no error.
- `hook::prompt::clear` removes the mark on the role's next tool call (`hook::pre_tool`, when bound), Stop and
  UserPromptSubmit (read first; it writes only when the mark is there), so the next prompt is told again.
- The `agent-blocked` alarm stays as it is: it is the fallback where the hook does not run (an older Claude Code, the
  plugin turned off, Codex), and it keeps showing in `bnt status` and the UI.
- The Mail model gets `tells` and the property `OneTellPerStall` (one tell per stall); the broken variant
  `MailTellNoMark` (the hook does not look at its mark) breaks it.
- No `share/docs/` change: the hook and the fixed message body carry it.

## Options not chosen

- Turn the watcher's or hc's `blocked` status into a wake after a time: it needs a new wake reason and a timer in the
  watcher, and the hc status only says "blocked", not that it is a permission prompt or what it asks.
- Only change the `agent-blocked` alarm (for example, make it wake the banto): the alarm is computed when status is
  read, so it has no moment to wake at and no mark of having told; it would also make every stale `blocked` a wake.
- The `PermissionRequest` hook: it fires at once, before the user had a chance to answer, and it puts `bnt` in the
  permission decision path (its output, or a failure with `onFailure`, can deny the tool). `bnt` must stay out of it.

## Unverified

- Whether Notification fires more than once for one prompt (the mark and the body dedup keep it to one message either
  way).
- Whether the Claude Code of the SDK host loads the plugin hooks.
- Codex agents get no notice (no such hook); only the `agent-blocked` alarm covers them.
- The delay of about 6 seconds is from the Claude Code docs, not tried on a real terminal.
