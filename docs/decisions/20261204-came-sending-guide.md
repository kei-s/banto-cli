# Tell what exit 16 of a wait that met a delivery means

Date: 2026-12-04. PR: (set when the PR opens)

## Context

A wait for messages (`bnt wait`, `bnt land`) that begins while a delivery shares the wait lock
(`wait::SendHold`, `wait::Begin::Sending`) returns at once with exit 16 (`Came::Sending`, `End::Sending`), so it does not
get the same messages a second time. The screen text said the messages "come as a new prompt", but a delivery that
shares the lock does not always push: `deliver::deliver_inner` takes the share before it reads the messages again and
before `hc check`, so it can still find nothing left to send (`AlreadyDone`), find hc unavailable (`Deferred`), find the
terminal working, blocked, gone, with a draft or with no input box, and then not send. The Stop hook delivery goes the
same way, so it may share the lock only for a moment. `docs/reference/machine-codes.md` and the lead guide did not name
this case, so a lead that got this exit 16 did not know the messages were safe in the inbox.

## Decision

- `workercmd::SENDING_NOW` (after `Not yet: `) says "a delivery was handling your unread messages when this began; they
  are not lost". The hand line of `bnt wait` stays `read them with bnt inbox, then bnt wait again`. The doc comments of
  `Came::Sending`, `Begin::Sending` and `End::Sending` say the delivery may push or may not.
- `docs/reference/machine-codes.md`: the row of exit `16` names this case. Its JSON reason is `later`, as for the other
  exit 16 cases, so the reason list does not change.
- No change in behavior: exit codes, JSON reasons and the flow of wait and land stay the same. The models in `spec/` do
  not change (text only).

### Guide changes

- `share/docs/lead.md` (Waiting): one line: on exit 16 with `Not yet: a delivery was handling your unread messages`,
  read them with `bnt inbox`, then run the same wait or land again in the background. The lead is the only role whose
  wait waits for messages within a job (the banto's wait has no job), and lead.md is where it reads how to read the
  return of wait and land. It cannot be a command, a hook or a check: `bnt wait` cannot return the messages itself
  without getting them twice, and what to do next (read them, then act on them) is the lead's step after the return; the
  output already carries the hand line, and the guide line says why this exit 16 is safe.

## Options not chosen

- Make wait read the messages itself on `Came::Sending` after the delivery ends: it would wait longer and could return
  the same messages that the push also brings (the reason `Came::Sending` exists).
- A new reason word for this case in `--json`: no caller needs to tell it apart from other exit 16 cases; the fix
  (`bnt inbox`) is in the output.

## Unverified

- The text was not seen on a real terminal at the moment a delivery holds the lock; the existing test
  `land_returns_at_once_while_a_delivery_pushes` covers the output.
