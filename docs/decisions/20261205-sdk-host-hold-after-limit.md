# The SDK host holds its queued inputs after a usage limit

Date: 2026-12-05. PR: #95

## Context

`docs/decisions/20261205-hold-wakes-while-limited.md` (#93) and `docs/decisions/20261205-tick-wakes-hold-while-limited.md`
(#94) made `bnt` hold every wake and message to an agent with the usage-limit mark (`alarm::is_limited`). Both name
one hole in Unverified: the SDK host's own queue. `prompts()` in `sdk-host/src/host.ts` passes the next input of
`outbox` as soon as the state is idle, also after a turn that ended on the usage limit. `bnt` posts only to an idle host
with an empty queue (`sdk::pass_text`), so what is in the queue at that moment is the user's words from the UI (POST
/input while the turn ran), the result of a POST /run, or a post of `bnt` that raced the start of the turn.

Passing it at once does not get an answer sooner. The account is still on its limit, so the turn fails again: one more
request, one more StopFailure, and the input is spent on a failed turn. Its UserPromptSubmit also removes the mark
(`hook::limited::clear`) until the new StopFailure writes it again.

What ends a limit today (`docs/decisions/20261204-remaining-today-lines.md`, Limit resume, option A): Claude Code goes
on by itself, or a person types. `bnt` never starts a limited agent. The mark goes only at a normal turn of the same
agent (its UserPromptSubmit or Stop), and that turn runs inside the host's own claude, so the host sees it too.

## Decision

- The host learns the limit from its own SDK stream. A top-level `assistant` message whose `error` is `rate_limit`
  (the same `SDKAssistantMessageError` the StopFailure hook gets in its `error`) marks the turn; the `result` of that
  turn sets the host's limit hold. Other API errors (overloaded, server error, ...) do not hold: the next input passes
  at once, as today, and acts as a retry.
- The hold lives in the host only, in memory. While it is on, `prompts()` passes nothing; new inputs are still
  accepted and queued.
- The host releases the hold by itself, on the same signs that end a limit and remove the mark:
  - a new POST /input is accepted (the user types, or `bnt` posts), or a POST /run finishes: someone chose to go on;
  - a turn ends with a `result` and no error in it (Claude Code went on by itself).
  Then the queue passes in order: the held inputs first, the new one after them.
- `bnt` sends no new signal to the host. The mark goes only by a turn of this same claude, which the host sees, so a
  call from `bnt` would carry nothing new and would need a second sending path (`hook::limited::clear`), which #86 and
  #93 did not take.
- GET /state gets `limit_hold` (true while held). `sdk::pass_text` treats an idle host with `limit_hold` as ready even
  when `queued` is not 0, so a post of `bnt` releases the hold. Its input then waits behind the held ones, so
  `pass_text` counts it as posted without waiting for its `input_passed` (no new wait). Without it, a host that holds a queue while the mark is
  missing (the StopFailure hook is best-effort and may not run) would look busy forever, and nothing would pass.
- A restart (a handoff relaunch, a reopen) starts a host without the hold. The old host's queue goes back as
  `unprocessed` from POST /close and is carried, as now; if the limit is still on, the first turn fails and the new host
  holds again.
- Files: `sdk-host/src/host.ts` (`readSdkMessage`, `onMessage`, `prompts`, `input`, `runCommand`, `stateJson`, a
  `limit_hold` and a `limit_released` line in /events), `src/sdk.rs` (`pass_text`). `src/hook.rs`, `src/alarm.rs` and
  `src/deliver.rs` do not change.
- `spec/Wake.qnt`: the host's queue enters the model. New variables `hq` (the host holds an input that came during a
  turn), `queues` (the inputs queued so far, bounded by `QUEUED`) and `hlim` (the host's limit hold), and history
  `passedLimited`. New actions `HostQueue` (an input arrives while the banto works, at most `QUEUED` times) and
  `HostPassQueued` (the host passes it while idle, which removes the mark like `BantoTurn`). A conversation that ends
  (`BantoDie`) takes its host's queue and hold with it. `BantoLimit` sets `hlim` on the SDK path; `BantoResume` (the user types or Claude Code goes
  on) clears it. New safety `NoHostPassWhileLimited` (in `Ind`) and bounded property `QueuedPassedAfterLimit` (the run
  does not stop with a held input and an idle SDK banto). New instance `WakeLimitedQueue`; broken variants
  `WakeHostPassWhileLimited` (const `HOST_PASS_WHILE_LIMITED`, the code before this record) and `WakeHostHoldStays`
  (const `HOST_HOLD_STAYS`, the hold is never released). No bound K changes.
- `spec/Handoff.qnt` does not change: it has no usage limit, so the new guard of `HostPass` is always true there, and
  POST /close returns a held queue as `unprocessed` like any queue.

## Options not chosen

- Release on a signal from `bnt` when the mark goes (a new POST /hold reason `limited`, or a field in the answer of
  `bnt sdk state` or `bnt sdk tick`): the mark goes only at a turn of the same agent, and a held host starts no turn,
  so the user's words would have to jump the hold (out of order) and a second path would send the release. The tick
  runs only for the banto, so leads and workers would get no release. More code and a new message in the models for
  what the host already sees.
- Hand the queue back to `bnt` at the limit (like the `unprocessed` of POST /close), so that the delivery hold of #86
  keeps it: the user's words and run results have no message row in the ledger, and the posts `bnt` already counted as
  delivered would have to be undone. It would change `spec/Mail.qnt`, `spec/Handoff.qnt` and `spec/Wake.qnt` and
  add ledger rows; the gain is only that a held input survives a host crash.
- Refuse POST /input with 409 while limited: it does not touch the inputs already queued (the hole), and it would refuse
  the user's words, which are one of the two ways a limit ends.

## Unverified

- How a real claude (Agent SDK 0.3.327) shows a subscription usage limit in the stream: an `assistant` message with
  `error: "rate_limit"` and then a `result` with `is_error: true`. The host tests use a fake query. If it shows as
  another error (for example `billing_error` on overage), the set of held errors needs that word.
- Whether Claude Code goes on by itself after a usage limit when it runs under the Agent SDK
  (`autoContinueAtUsageLimit` is a setting of the interactive mode). If it does not, the held inputs wait for the
  user's next words, as the limited agent itself does; the `agent-limited` alarm stays until then.
- An input held in a host that crashes is lost, as any queued input is today.
