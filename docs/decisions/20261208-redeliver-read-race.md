# A delivery reads the messages again right before its hc send

Date: 2026-12-08. PR: #121

## Context

In a trace, the lead read message 2 with `bnt inbox`, and after that a redelivery child (`bnt hook redeliver`) sent
the same message. `deliver_inner` read the messages again (unread and not delivered) once, right after it took the
recipient's delivery lock. After that read it ran `hc --version`/`schema` (the start check), `hc get`, wrote the
status, loaded the config, ran `hc read` (and `hc keys` for a leftover signal), and only then `hc send`. `bnt inbox`
and a wait do not take the delivery lock, so a read during those calls was not seen, and the wake text named a
message the recipient had already read. When `hc send --if idle` found the turn ended, the retry ran one more `hc get`
before `hc send` without `--if`, with the same gap.

## Decision

`deliver::send` reads the messages again (`deliver::unsent`: `MessageState::Unread` and not `was_sent`) right before
each hc send: after `hc read` and the clear of a leftover signal, and again before the retry without `--if`. The wake
text names only the messages still unread and not delivered, and only those get the deliveries row. When none is
left, the result is `Delivery::AlreadyDone` (no send, no row), as the read right after the lock already does. The
first read stays: it decides `waiting` and `limited` before any hc call.

The read is one SQLite read; it adds no waiting (`scripts/latency`, 10 runs each, debug build, the same machine:
before L1 median 685 ms p90 694, L2 680/686, L4 2690/2694, L5 703/731, L6 58/63; after L1 683/693, L2 686/692, L4
2685/2697, L5 724/744, L6 32/36).

A test door `BANTO_DEV_DELIVER_HOLD` (only with `BANTO_DEV=1`, `sys::dev_hold`) holds the delivery after its hc
calls and before this read. tests/deliver.rs `a_message_read_before_the_send_is_not_sent_by_a_redelivery` runs
`bnt inbox` as the lead while a redelivery is held there: no hc send and no `sent` row. It fails without the read.

spec/Mail.qnt: a new property `ReadIsNotPushed` (no push of a message that was read before it; in `Safety`, checked by
`MailBase`), and the broken variant `REREAD_EARLY` (instance `MailRereadEarly`): the delivery reads the messages
before its hc calls, holds its locks, and sends in a step of its own (`DeliverSend`), so `AgentTurn` and `Inbox` can
come before the send. `DeliverEnd` needs no split send open.

## Options not chosen

- `bnt inbox` and a wait take the delivery lock before they mark read: the read would wait while a delivery runs its
  hc calls and its send (hc send waits up to 60 seconds while a person types), which adds waiting; and every reader
  (`cli/inbox.rs`, `messageview.rs`, `workercmd.rs`) would change.
- Hold the ledger's write lock (`BEGIN IMMEDIATE`) from the read to the end of the hc send: every other writer of the
  ledger would wait for an hc send.
- Move the first read to the end only (one read): `waiting` and `limited` would be recorded for messages already read.

## Unverified

- The time from the new read to hc typing the text is not closed: a read that commits in it is still sent. It is one
  ledger read and the start of the `hc send` process, with no other call between; the model treats them as one step.
- Whether an extra wake for a read message did any real harm is unknown.
