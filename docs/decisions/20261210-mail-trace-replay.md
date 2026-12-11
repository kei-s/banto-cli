# Replay traces of the Mail model against delivery and the wait

Date: 2026-12-10. PR: #<n>

## Context

`spec/Mail.qnt` models messages, their delivery and the waits for them, and `src/deliver.rs`, `src/wait.rs` and the
inbox of `src/message.rs` are the code. Nothing checked that the two agree step by step. The Slots model is already
replayed against `src/slotq.rs` with quint-connect (docs/decisions/20261209-slots-trace-replay.md). Mail is much larger
(term and SDK recipients, land, the push cap, alarms, deaths, the parties a lead's wait watches), so the replay takes a
small slice of it that ties delivery and the wait to the model.

## Decision

- A module `MailTrace` at the end of `spec/Mail.qnt` imports Mail with two recipients on terminals (`lead` and
  `worker`), three messages (1 and 2 to the worker, 3 to the lead), no parties (P empty), DEATHS = 0, STALLS = 0,
  MISS = 2, WAITS = 3, PUSH_CAP = 2, LAND = false, READS = "none", DROPS = 0, no clocks, and every broken flag off. It
  does not change the module `Mail` or any other module, and it is not an instance in `spec/expect.txt`
  (`spec/map.txt` already maps the code to `spec/Mail.qnt`).
- Its step picks a recipient `r` and a message `m` and takes one named action (quint-connect reads
  `mbt::actionTaken`). Each is the Mail action of the same name inside `by` (the clocks and the fixed variables):
  `post(m)`, `deliverPost(m)`, `redeliver(r)`, `deliverEnd(r)`, `waitStart(r)`, `waitTake(r)`, `waitTimeout(r)`,
  `waitPrint(r)`, `waitMark(r)`, `inbox(r)`, `agentStop(r)`, `agentTurn(r)`. No new action was needed.
- `tests/spec_mail.rs` runs `quint run --mbt` through quint-connect's runner, as `tests/spec_slots.rs` does, and
  replays each trace in a fresh throwaway HOME and state root (a `Sandbox` with the fake hc). The job, its lead, its
  worker and the banto are set up once with `bnt` (`Sandbox::seeded`, `bnt dev bind`), and the state root is copied
  into each trace's sandbox. Each action calls the code:
  - `post(m)`: `message::insert_message` (the post without its own delivery)
  - `deliverPost(m)`: `deliver::deliver_to` of the message. `deliver_posted` is the same call, but for a working
    recipient it also starts a recheck child, which is a `redeliver` here
  - `redeliver(r)`: `deliver::redeliver` of every message posted to `r` (it drops the read and delivered ones itself)
  - `deliverEnd(r)`: nothing. The code's delivery ends inside its call; the model keeps the delivery lock until this
    step, and while it does, it lets no wait start and no other delivery push, so the code has nothing to disagree with
  - `waitStart(r)`: `wait::begin_wait` (the start of `wait::wait`); the test holds the lock it gives
  - `waitTake(r)`: the test drops that lock and calls `wait::wait` (`bnt wait --message`) with a 20 s limit and the
    hold door at the limit set. It must return the messages, and the door's ready mark must be missing (a wait that
    reaches its limit instead of returning on the messages fails the step)
  - `waitTimeout(r)`: the same with a zero limit (its first look, then the reread at its limit)
  - `waitPrint(r)`: a lead's wait prints the unread bodies (`message::inbox_peek`); a worker's prints the IDs it took
  - `waitMark(r)`: `message::inbox_mark` of what the lead's wait printed
  - `inbox(r)`: `message::inbox_claim` (`bnt inbox`)
  - `agentStop(r)`, `agentTurn(r)`: the fake hc shows the terminal idle or working. A push (`Delivery::Sent`) and a
    wait's return make it working, as the model's agent becomes working
- The replay runs one step at a time, and the code's wait runs only inside the step where the model's wait returns.
  Between its start and its return, the lock that `begin_wait` gave is what deliveries see. In the code, one wait
  process holds the lock from start to return; here the lock is let go and taken again by `wait::wait` inside one step,
  with nothing in between.
- After every step the test compares one view of both sides:
  - each message: not posted, not sent, sent, read, read after a delivery. The model: `st` and `sent`. The code:
    `message::get_message` (read and done are one) and `deliver::was_sent`
  - the recipients whose wait is waiting. The model: `wph` is `loop`. The code: `wait::waiting_for_message`
  - what each wait returned. The model: `wset` while `wph` is `got` or `shown`. The code: the messages `wait::wait`
    returned, until a worker's wait printed or a lead's wait marked them; for the lead, after the print, what
    `inbox_peek` showed
  - a mismatch prints the step, the steps of the trace before it, and both views.
- Left out of Mail: the SDK surface (hosts, `Kept`, `HostPass`), land, `Withdraw`, the push cap and its tell, the
  hand back (`AgentStopAgain`, `DeadWaitFound`), deaths (`AgentDie`, `WaitDie`, `TellDead`), stalls and alarms
  (blocked, limited, `Resume`), the parties of a lead's wait (`WaitStop` and the reads of their states), the events
  stream, and the Stop hook's idle check. They need their own setup in the code (an SDK host, a gh fake, hooks, hc
  events) and are not the core of the message path. `Quiet` is left out too: a trace that has no step left ends there.
- Also not covered: a read that comes during the hc calls of a delivery (`deliver::send` reads again right before the
  hc send, Mail `ReadIsNotPushed`). The replay is sequential, and `deliver_inner` reads the messages again before
  `send`, so taking out only the reread in `send` is not seen. tests/deliver.rs holds a redelivery at
  `BANTO_DEV_DELIVER_HOLD` for that.
- Size and seed: 12 traces of at most 30 steps, seed `0x3a11`. The test binary runs in about 6 s (quint run is about
  4 s of it).
- Checked by putting faults back into the code (not committed): `deliver::unsent` keeps every message (no reread),
  delivery does not leave messages to a waiting wait, `wait::take_unread` records no `sent`, and `wait::wait` does not
  look for messages in its loop (it finds them only at its limit). Each fails the test.

## Options not chosen

- (a) Drive `bnt post`, `bnt wait` and `bnt inbox` as processes. `bnt post` delivers at once and a lead's `bnt wait`
  takes, prints and marks in one process, while the model has steps between them; and a wait that runs between steps
  takes a message at a time the trace does not say.
- (b) Run `wait::wait` in a thread from `waitStart`. It would take a new message on its own poll, before the model's
  `waitTake`, so the view after the post would differ by timing.
- (c) A wider slice (SDK, land, deaths). Each needs a fake and steps of its own; a later step.

## Unverified

- Whether quint-connect 0.1.2 works with quint versions after 0.34.0 (as in the Slots record).
- quint-connect starts `quint` with the environment of the test process (not `env_clear`), as in the Slots record.
- The run time on CI (6 s here).
