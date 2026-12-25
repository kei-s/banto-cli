Superseded by 20261225-hold-only-usage-limit.md (only which errors hold; the rest stays)

# Hold delivery to an agent stopped on its usage limit

Date: 2026-12-04. PR: #86

## Context

When a turn of an agent ends on a usage limit or an API error, `bnt hook stop-failure` (`hook::limited::record`)
writes the mark meta `agent_limited:<role addr>[:<job>]`, and the next normal turn of that role
(`hook::limited::clear`, from Stop or UserPromptSubmit) removes it. Until now only `alarm::agent_limited` read the
mark. Delivery did not: hc shows such a terminal as waiting for input, so a post, the watcher's redelivery, the
sender's Stop and the send at the end of a bnt call typed the wake text into it (or posted it to an SDK host). That
starts a new turn of the agent by `bnt`, which `docs/decisions/20261204-remaining-today-lines.md` (Limit resume,
option A) leaves to Claude Code's own continue or to a person: the turn hits the limit again, or races the automatic
continue.

## Decision

- `deliver::deliver_inner` reads the mark of the recipient with `alarm::is_limited(conn, role, job)`. The key is
  made in one place, `alarm::limited_key`, which `hook::limited::record` and `clear` use too, and
  `alarm::agent_limited` lists the marks by the same head. It lives in `src/alarm.rs`, not in `src/hook/limited.rs`,
  because delivery is in the lower layer and must not use `crate::hook` (`scripts/check-layers.sh`). With the mark
  there it sends nothing and returns `Delivery::Limited { term }`, recorded as the attempt `limited`. The message stays undelivered (no `sent` row), so it does not count towards
  `REDELIVER_MAX`.
- No new path sends after the mark goes. The existing ones do, through the same `deliver_inner`: the watcher's
  redelivery on the recipient's idle event or by `next_due`, the sender's Stop, the send at the end of a bnt call,
  and the recipient's own Stop, which blocks on its unread messages. The deliveries lock and the reread (`was_sent`)
  keep it to one send.
- The check comes after the look at the wait lock: a recipient that waits in `bnt wait` still gets its messages from
  that wait (no push).
- `spec/Mail.qnt`: a variable `marked` (the mark) and the hold in `canPush`; hc shows a limited agent as waiting for
  input (`looksIdle`). New properties `NoSendWhileLimited` (safety, in `Ind`) and `HeldIsSentAfterLimit` (bounded: the
  run does not stop with an unsent message to an idle recipient). Broken variants: `MailSendWhileLimited` (the code
  before this record) and `MailMarkStays` (the mark is not cleared).

## Options not chosen

- Send from `hook::limited::clear` when it removes the mark: a second path that sends, while the existing ones already
  do it (and the recipient's own Stop blocks on the unread messages anyway). Not needed.
- Record the held attempt as `deferred` or not at all: with no row the watcher would hand the message to a child every
  minute (its hand-off is never recorded); `deferred` hides why it waits.

## Unverified

- Whether Claude Code's automatic continue after a usage limit runs UserPromptSubmit. If not, the mark goes at the
  end of that turn (Stop), and the recipient's Stop block hands it the held messages then.
- An SDK host that kept an input before the limit passes it at its next idle on its own (`sdk-host`); that is not a
  `bnt` delivery and is not held here. The banto's ask wakes (`deliver::wake_asks`) and free-slot wakes
  (`sdk::queue_wake`) are not messages and are not held either.
