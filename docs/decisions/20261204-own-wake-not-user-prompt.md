# bnt's own wake texts are not the user's words

Date: 2026-12-04. PR: not opened yet

## Context

`bnt post answer --approve <kind> --via text --said '<words>'` passes when the words are part of a user-prompt event
in the banto's session (`apprledger::since`, `message::decide_via`) and name the job. The banto's UserPromptSubmit hook
(`bnt hook user-prompt`, `apprledger::user_prompt`) recorded every prompt except Claude Code's system notices
(`apprledger::is_system_notice`).

The texts bnt passes to an SDK banto as input (the delivery wake, the answered-ask wake, the rewake, the stale notice,
the held-PR wake, the free-slot wake) reach that same hook, so they were recorded as the user's words. The held-PR wake
names the job and its PR (`bnt held job <job> PR #7: …`), so `--said 'held job <job> PR #7'` was accepted as the
user's approval of a merge. Only the delivery wake (`deliver::wake_text`) carried the mark `[bnt:wake N]` that
`deliver::is_own_wake` recognizes.

## Decision

- One function, `deliver::marked`, adds the mark to a wake text (and puts `bnt: ` in front when the text does not
  start with `bnt`, because `is_own_wake` needs it). Every wake builder uses it: `deliver::wake_text`,
  `ask::wake_text`, the held-PR lines (`heldpr::wake`), the stale notice (`deliver::stale_wake`), and in the terminal
  watcher (`src/hook.rs`) and `bnt sdk tick` / `queue_wake` (`src/sdk.rs`) the rewake, the free-slot wake, the
  unread wake and the kick. The terminal watcher and the SDK tick give the same marked lines for the same reasons.
- `apprledger::user_prompt` does not record a prompt for which `deliver::is_own_wake` is true, and
  `apprledger::since` skips such prompts already in the ledger (records written before this change).
- The Quint model `spec/Approval.qnt` is unchanged: its `said` is already "the user said words that name the job", and
  `UserApprovalHasRecord` with the broken variant `ApprovalTextNoRecord` covers an approval without them. A wake text
  is a record the model does not have; adding it means a new action and a new constant in every instance for the same
  property.

## Options not chosen

- Mark only the texts named first (delivery, ask, held-PR, kick): the rewake, stale and free-slot wakes are passed to
  the SDK banto the same way, and a stale notice names the job too.
- Mark the text once at the SDK input (`sdk::pass_text`): it also passes the launch prompt, which may carry the user's
  words, and the terminal watcher's lines would differ from the SDK tick's.
- Filter by the words of each wake text: the words change and are not checked by any test; the mark is checked by
  its count.

## Unverified

- Whether Claude Code ever fires UserPromptSubmit for the Stop hook's exit 2 text in a terminal banto. The marks are
  added there as well, so it does not matter for the approval.
- The model reads the marked wake texts on a real banto as before (the mark is a short suffix, already on the
  delivery wake).
