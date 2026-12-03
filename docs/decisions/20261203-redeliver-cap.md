# Timed redelivery stops after 6 pushes of one message

Date: 2026-12-03. PR: #35

## Context

`deliver::next_due` pushed an undelivered message again 1, 2, 5, 10 and 20 minutes after its last attempt, and then
every 20 minutes with no end. A message is undelivered again after a push when the recipient ends its turn without
reading it (`deliver::hand_back` writes a `returned` row). A recipient that never reads it got a push every 20
minutes for as long as the job lived, and each push costs it about 2 turns. The banto heard of it once, from the
stale notice after 30 minutes, and the pushes went on after that.

## Decision

- `deliver::REDELIVER_MAX` (6) is the most pushes of one message. `deliver::undelivered` reads the number of `sent`
  rows of each message (`Pending::sent`), and `Pending::capped` says it reached the cap. `deliver::next_due` returns
  `None` (never) for a capped message, and `Pending::at_once` is false for it. Every path that pushes on its own
  already asks one of the two: the terminal watcher (`wake::redeliver`), the sender's Stop hook, the send at the end
  of every bnt call (`spawn_own_pending`) and the SDK idle (`sdk::after_idle`). `bnt sdk tick` does not push
  messages; it only gives the banto's notices.
- Only `sent` rows count: a push that gave the recipient a turn (an hc send, an SDK input, or a wait that took the
  message). Skips (`working`, `blocked`, `waiting`, `draft`, `busy`, `gone`, ...) do not count, so a recipient that is
  busy or blocked for a long time does not use up the pushes. The count is per message, so a new message to the same
  recipient is pushed as before.
- Why 6: with a hand back after each push, the 6 pushes take about 72 minutes (the intervals count every attempt row,
  so after a push and its hand back the next one comes 2, 10, 20, 20 and 20 minutes later). That covers the whole
  list of intervals and goes past the 30 minutes of the stale notice, so the banto has usually heard of the message
  once already; each push past that costs turns without a new result.
- A capped message stays unread and undelivered: `bnt inbox` of the recipient still shows it, and `bnt status` still
  counts it as undelivered. Nothing changes in the ledger schema.
- The banto is woken once for it, through the stale notice (`deliver::stale_wake`, `wake::due`, `wake::mark`), with
  its own once-per-message mark (meta `names::CAPPED_WOKEN_META`, beside `STALE_WOKEN_META`). A capped message is
  named only by this line, not by the 30-minute line: "bnt stopped redelivering after 6 pushes, still unread (it stays
  in the recipient's bnt inbox): <id> <kind> → <recipient> (<job>. Lead's step if the recipient is stuck: ... If only
  the message is not needed, bnt withdraw <id>). Read the job with bnt status and tell the lead". The lead's step is
  the same text as for a recipient that is gone (`deliver::gone_fix`: `bnt worker <task>`, `bnt reviewer <task>
  --again`, or `bnt cleanup --discard <task>`).
- With the fixes of `docs/decisions/20261203-fix-today-lines.md`: a sent message whose recipient is gone
  (`deliver::dead_sent`) is never capped (`Pending::capped` is false for it); it is never pushed, and the stale notice
  names it once as gone, under `STALE_WOKEN_META`. A message that a killed wait took
  (`deliver::hand_back_lost_waits`) is handed back as before, but its ID is not returned for the redelivery at once
  when the wait's `sent` row was the 6th push: it is capped, stays undelivered, and the banto is told once by the cap
  line.
- `spec/Mail.qnt` gets the cap (`PUSH_CAP`), the notice (`TellCapped`, `capTold`), `PushesWithinCap` (in `Safety`)
  and `CappedIsTold` (in `Bounded`), with the instances `MailPushCap` (pass), `MailNoCap` and `MailNoCapTell` (the
  broken variants: the cap off, the notice off). `spec/Wake.qnt` does not change: the notice is the stale reason with
  one more mark, and Wake models the stale reason as one time-based reason with its mark.

## Options not chosen

- No cap (as before): a recipient that does not read is pushed every 20 minutes until the job ends, at about 2 turns
  each, and nobody is told after the first stale notice.
- Count all attempts (every deliveries row): a recipient that is working or blocked for a long time would use up its
  pushes without getting any, and a message would stop before it ever reached the recipient.
- A config value for the cap: no user needs another value yet, and a value in config would have to be read on every
  path. The constant can become a config value later.

## Unverified

- That 6 is a good number in daily use: it comes from the intervals, not from counts of real hand backs.
- The model's cap counts pushes; the code counts `sent` rows, which a wait that took the message also writes, so the
  code stops no later than the model.
