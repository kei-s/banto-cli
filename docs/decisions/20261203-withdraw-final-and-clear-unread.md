# A withdrawn final makes the job active; a new banto conversation is told of unread messages

Date: 2026-12-03. PR: (this PR)

## Context

Research before this change found two ways for agents to get stuck. Both cost waiting, not tokens.

1. A lead that withdrew its final (`bnt withdraw <ID>`) left the job in `awaiting_final`. `message::withdraw` wrote no
   job state change. The lead could not post a new final (refused: already awaiting it), `bnt finish wait` was refused,
   and `bnt next` told the lead to wait for an answer to a final that no longer existed. The job stayed so until a
   request came or the lead ran `bnt finish`. The JobLife model had this as `JobLifeTodayWithdrawKeepsAwaiting` under
   `# today:` in `spec/expect.txt`.
2. A new banto conversation that got no handoff note was told nothing of the messages delivered to the old
   conversation and still unread:
   - a /clear of the terminal banto without a handoff note: `handoff::wake` returned nothing without the wake mark,
     so there was no start context and no kick mark;
   - an SDK take-over (`bnt banto start --take-over`): `sdk::cmd_banto_start` put no start text.

   Nothing woke the banto for those messages later: `deliver::stale_due` looks only at undelivered messages, and the
   re-wake only at answered asks. The Handoff model had these as `HandoffTodayClearSilent` and `HandoffTodaySwapSilent`
   under `# today:`.

## Decision

### Withdrawing the live final (T14)

- `jobstate::next` has a new event `JobEvent::WithdrawFinal` and a new rule T14: `awaiting_final` → `active`. In every
  other state the event is refused with `NoRule`.
- `message::withdraw` asks `next` for T14 only when the withdrawn message is the job's live final
  (`is_live_final`: a final that is not done or withdrawn, with no newer such final in the job). It writes the change
  with `transition_note` in the same transaction as the withdrawal. Withdrawing another message, or an older final, or
  a final in a state where `next` gives `NoRule`, changes no job state.
- `bnt withdraw` prints one more line when the job state changed: the job is active again, and the lead may post a new
  final or run `bnt finish`.
- Spec: `spec/JobLife.qnt` describes `WithdrawFinal` as the code (T14 is no longer "no code yet"), and the instance is
  renamed to `JobLifeWithdrawKeepsAwaiting`. In `spec/expect.txt` its line moves from `# today:` to the broken variants:
  `JobLife JobLifeWithdrawKeepsAwaiting invariant:AwaitingFinalLeaves`. `spec/map.txt` maps `src/message.rs` to
  `spec/JobLife.qnt`.

### Unread notice for a new banto conversation

- `handoff::unread_notice` gives the unread count for the banto and the count of answered asks not yet seen, or
  nothing when no message is unread. `wake` and the two paths below share it (`unread_counts`, `unread_text`).
- /clear without a note: `handoff::wake` calls `clear_without_note` when there is no wake mark, the source is `clear`,
  the surface is not SDK and the agent is in a terminal. When the agent is the registered banto (same terminal and
  same pid) and messages are unread, it returns the notice as the start context and places the kick mark
  (`BANTO_KICK_META`), so the watcher wakes the new conversation once. Any other claude gets nothing; a claude that is
  not in a terminal is left before the ledger is opened, and an error here gives nothing (the caller's fallback stays).
- SDK take-over: `sdk::cmd_banto_start --take-over` puts a start text with the notice (the same prompt key as other
  start texts, passed at the idle after the claim). When the launch fails, the start text is removed with the lost
  conversation.
- Spec: `spec/Handoff.qnt` describes `Clear` without the mark as the code, and the instances are renamed to
  `HandoffClearSilent` and `HandoffSwapSilent`. In `spec/expect.txt` their lines move from `# today:` to the broken
  variants: `Handoff HandoffClearSilent invariant:NewBantoReadsWithinK` and
  `Handoff HandoffSwapSilent invariant:NewBantoReadsWithinK`.

No bound K of a model changes.

## Options not chosen

- (1) Keep `awaiting_final` and let the guide tell the lead to run `bnt finish` or ask the banto. This is prose
  instead of structure, against "Deterministic first".
- (1) Allow a new final while the job is `awaiting_final`. The state would then not mean that a final is waiting for
  an answer.
- (2) Make `deliver::stale_due` also re-wake delivered unread messages. It would wake the banto again and again, with
  more turns, also when the banto has seen the messages and chose to leave them.
- (2) Paste the unread message bodies into the start context or start text. More tokens; the banto reads them with
  `bnt inbox` anyway, so the counts are enough.

## Unverified

- The real terminal behavior of Claude Code on /clear with a real terminal host: whether the start context of
  SessionStart is shown to the new conversation and the watcher's wake reaches it. The tests use a fake terminal host
  and fake hook input.
- The SDK take-over with a real Agent SDK host: the test uses a fake host and checks only that one input is sent
  after the claim and idle.
