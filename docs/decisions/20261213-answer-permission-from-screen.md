# The user answers an agent's permission prompt on the screen too

Date: 2026-12-13. PR: #<n>

## Context

A lead, worker or reviewer that stops on a Claude Code permission prompt could be answered only in its terminal. The
user is often on a phone, where the terminal is hard to reach, so work stood still until they came back.

`20261204-permission-prompt-notice.md` kept `bnt` out of the permission decision and did not use the `PermissionRequest`
hook, for two reasons. The hook fires before the user could answer, and a failure of it could deny the tool. A trial
with a real Claude Code (2.1.346, 2026-12-13) showed that neither holds in the form chosen here: while the hook waits,
the terminal shows the prompt and takes an answer, and a hook that prints nothing leaves the prompt as it is.

## Decision

This replaces 20261204: **`bnt` does not decide. It carries the user's answer, and without one the prompt in the terminal
stays.** The notice of the Notification hook and the 30-minute alarm of that record go on, changed as written below.

### The answer

- `[permission] ui` (default false) turns it on. With false nothing changes. It is for the roles on Claude Code in a
  terminal; an Agent SDK conversation is answered on the screen already, and Codex shows no prompt while a hook waits.
- The hook `permission` (PermissionRequest) runs the checks of `bnt hook pre-tool`, opens a row and waits up to 23 hours
  50 minutes. `bnt perm answer`, which only the `ui` role may run, writes the answer into the row. The hook runs the
  checks again before it gives an allow, so an allow does not pass a check that denies.
- Every failure prints nothing: the prompt stays in the terminal. There is no `onFailure`.
- A permission is not an approval. No approval is read from the table `perms`, so an allowed `bnt merge --to-base` still
  needs its `--approve merge` (`Approval.qnt`, `ApprovalPermApproves`).

### The table and the private files

- One row of `perms` (ledger 1.13) for each prompt. It holds the name of the tool, a hash of the call and the times. The
  command, the description, the text of the terminal screen and the deny reason are not in the ledger, its events or its
  backups, because a command can hold a secret and backups stay.
- Those texts are in `<state root>/perms/` (folder 0700, files 0600). They are removed once the row is settled.

### When a row closes

- A row of the main conversation closes when its terminal was seen blocked and then is not, when the tool ran, when the
  turn ends, and when the hook, the agent or the job ends.
- A row with `agent_id` (a subagent) does not close by the state of the terminal or by the end of the turn. In the trial
  a subagent in the background waited while the terminal showed no prompt, hc did not say blocked, and the main
  conversation had already ended its turn. Those two would close a prompt that still waits.
- `tool-done` (PostToolUse) settles one row of the same session, `agent_id` and hash. It takes first the oldest one that no
  longer waits and has no `ran_at`, and only when there is none the oldest open one. It runs beside the agent and may come
  late, so the other order would close the prompt of the next, equal call (`PermToolDoneLiveOnly`). The cost: a refused
  row may get `ran_at` when the same call runs later.
- A row that is closed by mistake is not dangerous: the hook prints nothing, and the terminal still asks.

### The notice to the banto

- The waiting hook tells the banto once, at the first of these. The mark is `told_at` of the row, set in the write that
  posts. The numbers are in `src/limits.rs`.

  | when | `why` of `perm-tell` |
  |---|---|
  | the screen has not read status for 30 seconds, and the prompt is 6 seconds old | `unseen` |
  | no answer for 30 seconds while there is a countdown | `countdown` |
  | no answer for 5 minutes | `unanswered` |
  | the wait ends at its time limit or because the key is turned off | `ended` |

- When the hook was killed before it told, the 60-second look of the watcher (for an Agent SDK banto, its tick) tells in
  its place (`killed`), when hc says that the terminal waits for a permission. It also tells of a row that another command
  closed first, because those commands tell nobody (`PermSweepOwnOnly`). For a subagent hc cannot say it, so nobody tells.
- A prompt refused in the terminal closes like one whose hook was killed, so such rows pile up. One look therefore sends at
  most one notice per terminal, of the newest row. It sends the user to the terminal, where every prompt that still waits
  is. The other rows get `told_at` with no message and no event. The tick of an Agent SDK banto gives one input, so it tells
  of one terminal, and the next tick of the next one.
- The notice of the Notification hook gives way while a hook of that role waits. When it does tell of a prompt that has a
  row, it sets `told_at` too, in the same way (`notification`; `PermNotifyNoMark`). One function posts both notices (`permnotice::post`).
- The text names the role, the job, the terminal and the card, and nothing that an agent wrote.
- The alarm `agent-blocked` stays as the last fallback, and its text names the card.

### The wait of the lead

- `bnt wait` and `bnt land` do not return for a blocked worker or reviewer while the hook of its prompt waits, and
  `bnt next` keeps its step and adds a line. They return as before when there is no such row and the terminal is still
  blocked.
- This is no longer wait for an agent: the lead may not answer the prompt, so waking it changed nothing. The banto, who
  can ask the user, is told instead. The bounds of the models did not grow.
- hc shows blocked about 20 ms before the hook opens the row, and for a moment after an answer. So with the key on, a
  wait returns for a blocked terminal without a row only after 2 seconds (`limits::PERM_SETTLE`). With the key off it
  returns at once.

### Undo

- Set `[permission] ui = false`. The waiting hooks see it within about a second, end, and tell the banto of each prompt that
  nobody was told of. The prompts stay in the terminals, and no agent has to be started again.
- To go back to an older `bnt`, use `bnt-rollback`; it does not read the table. Nothing has to be deleted. The texts of
  prompts are only in `<state root>/perms/`.

## Options not chosen

- Send the key to the terminal from the screen: the prompt on the terminal can change before the key arrives, and then it
  answers another one.
- Let the hook decide by rules, or time out into a deny: `bnt` would decide in the user's place.
- Always tell the banto after 6 seconds, as before: it would wake for each prompt that the user is about to answer on the
  screen.
- Decide once, 6 seconds after the prompt, whether to tell: when the screen closes later, nobody notices
  (`PermTellLooksOnce`).
- Close a row at the next PreToolUse: calls in parallel would close each other's prompts.
- Find the answer given in the terminal with PostToolUse only: the card of a command that runs for 10 minutes would stay
  that long.
- Return the lead's wait at once and let it wait again: it would wake for each prompt and could do nothing.

## Unverified

Not tried:

- the whole thing with a real Claude Code and hc (the trial used its own small hooks)
- a wait of the whole 24 hours (the longest tried is 11 minutes)
- an answer in the last seconds of a countdown
- whether the terminal shows a subagent's prompt after the hook ended without an answer
- the cost of the PostToolUse hook on each tool, and the speed of `tool-done` on a large ledger
- whether PermissionRequest and PostToolUse give the same input for tools other than Bash and Read

Known limits:

- An older state from hc that comes after the next prompt opened can close the row of that prompt (`PermHcLate`). The
  model assumes that this does not happen.
- After a No in the terminal, the 60-second look may tell of a refused prompt while another one keeps the terminal blocked:
  at most one notice per terminal in a look, whatever the number of refused rows.
- When a call in parallel removes the mark of the Notification notice after the hook of a prompt ended, that notice may
  tell of the same prompt again.
- With two prompts in one terminal, the later row may show the reason and the deadline of the first one. They are only
  shown and never used to decide.
- For an agent that does not report its status to hc itself, a tool in parallel can close a waiting row as `terminal`.
- A config file that is read while it is half written counts as off and ends the waits.
- `bnt next` and the first look of `bnt land` do not wait the 2 seconds, so they may show the phase blocked for a prompt that
  is just opening.
