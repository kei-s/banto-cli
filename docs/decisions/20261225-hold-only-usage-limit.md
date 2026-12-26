Superseded by 20261226-rewake-on-repeated-error.md (only the statement under Unverified that a second failure before the next look at the alarms does not wake the banto; the rest stays)

# Only a usage limit holds messages and wakes

Date: 2026-12-25. PR: #<n>

## Context

`20261204-hold-delivery-while-limited.md` made `bnt` hold every message to an agent whose turn ended on "a usage limit
or an API error". On 2026-12-07 a lead's turn ended on an overload (HTTP 529). `bnt` held the 6 messages in which the
banto told it to go on, and the lead stayed stopped for about 68 minutes, until its terminal was closed and it was
started again.

The reason to hold is true only for a usage limit: Claude Code may go on by itself when the limit resets, and a turn
before that only fails again. After any other error nothing goes on by itself, so a message is the retry. The SDK host
already works this way (`20261205-sdk-host-hold-after-limit.md`).

## Decision

- `alarm::holds` decides by the `error` of the mark: only `rate_limit` holds. `alarm::limit_mark` gives the mark when it
  holds; `alarm::is_limited` (delivery, the ask, tick and free-slot wakes of the banto, `bnt next`) and
  `wait::limited_marks` (a lead's wait) both go through it.

| `error` of StopFailure | hold |
|---|---|
| `rate_limit` | yes |
| `server_error` (an overload, HTTP 529, too) | no |
| `authentication_failed` | no |
| `oauth_org_not_allowed` | no |
| `account_on_hold` | no |
| `billing_error` | no |
| `invalid_request` | no |
| `model_not_found` | no |
| `max_output_tokens` | no |
| `cloud_credential_error` | no |
| `unknown` (also when `error` is missing) | no |

- The mark is still written for every error, and the alarm `agent-limited` shows it and wakes the banto as before. For
  an error that does not hold, its text gives the command that starts the agent again.
- A worker or reviewer stopped on another error is told by its terminal state, as any stopped one without a report. For
  a terminal without an hc status of its own, only `bnt`'s hooks say that a turn ended, and StopFailure runs instead of
  Stop. So `hook::limited::record` ends the turn as a Stop does (`hook::turn_ended`) when the error does not hold.
  Without that, such an agent would look as if it still worked: its messages would wait and its lead would not be told.
- An outage does not become a loop: a message that was sent is not sent again on its own because its turn failed, and
  each wake of the banto is marked when it is given.

## Options not chosen

- Hold also for the errors that a person must fix (login, billing, account): a message sent then is spent on a failed
  turn, but the alarm tells the banto of it. With a hold the messages would stay stuck after the fix until someone types
  into that terminal, which is the fault this record removes.
- A hold with a time limit for `server_error`: more state, and it still delays the retry.

## Unverified

- No real StopFailure input was seen. The types are from https://code.claude.com/docs/en/hooks (read 2026-12-25), and so
  is that a 529 comes as `server_error`.
- In one old case `rate_limit` came from a model that needs usage credits, not from a usage limit. It still holds.
- A message whose turn failed counts as sent and stays unread. The next message or the next normal turn of the agent
  brings it, not a redelivery. When the turn after a "go on" fails before the banto's next look at the alarms, the alarm
  stays but does not wake the banto again.
