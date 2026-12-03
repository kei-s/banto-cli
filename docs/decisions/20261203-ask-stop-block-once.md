# The banto's Stop blocks once per unrelayed ask

Date: 2026-12-03. PR: #TBD

## Context

`askrelay::stop` (the banto's Stop check) blocked every normal Stop of the banto while any answered ask was not
relayed. Only a `stop_hook_active` continuation was limited to asks newer than the largest one in the last block
(meta `hook_stop_last:banto-ask-relay`). Each block costs the banto one more turn, and there was no upper bound: a
banto that kept working on other things met the same block at the end of every turn.

The Wake model (`spec/Wake.qnt`) already said less: its `BantoStop` blocked only for asks newer than the last block
(`stopLast`). So the code blocked more often than the model.

A largest-ID mark is also wrong when the user answers asks out of order: an ask with a smaller ID answered after a
larger one was named never makes the Stop block.

What stays as the safety net for an ask that is not relayed: the rewakes (`askrelay::rewake`: 3 minutes after the
answer, then every 10 minutes, at most 3 per ask), and `bnt inbox` and the wake notice, which name every unrelayed ask.

## Decision

- A Stop (normal or a `stop_hook_active` continuation) blocks only when an unrelayed ask was not named by an earlier
  Stop block. The block reason still lists every unrelayed ask, and every ask it lists is marked as named.
- The mark is per ask: meta `ask_stop_named:<ask ID>` (`names::ASK_STOP_NAMED_META`), replacing
  `names::ASK_RELAY_STOP_META`. So an ask answered out of order still blocks once. The mark stays best-effort: a
  ledger that cannot be opened or a busy lock lets the Stop through, and a mark that cannot be written gives the same
  asks once more.
- The rewakes and their timing do not change.
- `spec/Wake.qnt`: `stopLast` becomes the per-ask `stopNamed`, a history flag `stopAgain` records a block that named
  no new ask, and the safety property `StopBlocksOncePerAsk` (in `Safety`, so `Ind` of WakeBase checks it) says that
  never happens. The broken variant `WakeStopEveryTurn` (`STOP_EVERY_TURN`: the code before this change) breaks it.

## Options not chosen

- Make the terminal watcher skip its timed wakes (rewake, stale notice, held PR, free slot) while the banto works.
  In real logs about 85% of the watcher's asyncRewake wakes arrive in the same turn (queued after a tool result), so
  they cost little. Skipping them would make the next watcher, started after the Stop, fire at once, which adds one
  turn every time.
- Keep the largest-ID mark and use it for normal Stops too: simpler, but an ask answered out of order would never
  block.

## Unverified

- How many turns this saves in real use was not measured after the change.
- The meta rows `ask_stop_named:<ask>` are not removed when an ask is relayed; they are small (one per answered ask).
  The old meta row `hook_stop_last:banto-ask-relay` stays in existing ledgers, unused.
