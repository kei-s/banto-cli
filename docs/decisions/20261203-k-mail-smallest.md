# K_MAIL of the background wait instances is the measured value

Date: 2026-12-03. PR: (this PR)

## Context

`AGENTS.md` ("Do not add waiting") and section 5 of `docs/decisions/20261126-quint-spec.md` say that K is the
smallest value with no violation (with K - 1 the property breaks).

`docs/decisions/20261203-k-mail-40.md` (PR #23) found that `K_MAIL = 40` in two instances of `spec/Mail.qnt` was not
the smallest value, and left setting it as a follow-up. This record is that follow-up. The instance that record calls
`MailTodayBgWaitLost` is now `MailBgWaitLost` (a broken variant: its line in `spec/expect.txt` is
`invariant:UnreadReadWithinK`).

## Decision

In `spec/Mail.qnt`:

- `MailBgWaitFound`: `K_MAIL = 20` (was 40), the smallest value that passes with 1 message.
- `MailBgWaitLost`: `K_MAIL = 29` (was 40), the same as `MailLeadRead` and `MailLateSend`, the other instances of
  `UnreadReadWithinK`.

`spec/expect.txt` does not change. No K goes up (40 -> 20 and 40 -> 29).

### Measurements

Measured on 2026-12-03 on main at `1a29958` (after PR #35), as `scripts/spec-verify <instance>` checks each line
(`quint verify --backend tlc`, `--invariant=Bounded` for a pass line, `--invariant=UnreadReadWithinK` for
`MailBgWaitLost`). The measured model has the redeliver cap of PR #35 (`PUSH_CAP = 5` in both instances, `NO_CAP` and
`NO_CAP_TELL` false, and `age` that no longer counts for a capped message the banto was told of). The committed values
ran in the repository with `scripts/spec-verify`; the other values, and the counterexample of `K_MAIL = 29`, ran on a
copy of `spec/` outside the repository with only the named value changed.

| instance | change | result | time | states, depth |
|---|---|---|---|---|
| `MailBgWaitFound` | `K_MAIL = 20` | pass | 23 s | 69,255, 28 |
| `MailBgWaitFound` | `K_MAIL = 19` | violation of `Bounded` (age 20 > 19) | 27 s | 69,148, 26 |
| `MailBgWaitLost` | `K_MAIL = 29` | violation of `UnreadReadWithinK` (as `spec/expect.txt` wants) | 21 s | 3,673, 7 |
| `MailBgWaitLost` | `K_MAIL = -1` (clock off) | pass, so the line fails | 141 s | 1,229,741, 24 |
| `MailBgWaitFound` | 2 messages (`M = 1.to(2)`), `K_MAIL = 29` | pass | 606 s | 10,287,362, 36 |
| `MailBgWaitLost` | `K_MAIL = 0` | violation of `UnreadReadWithinK` (through `age`, see Options not chosen) | 20 s | 42, 4 |

The states of a violation are the states found before the search stopped; they differ a little from run to run (the
copy with `K_MAIL = 29` found the same counterexample after 3,735 states).

With `K_MAIL = 29`, the counterexample of `MailBgWaitLost` breaks the "not stuck" half (`Stuck`), not `age`: `Post`,
`DeliverPost` (the push starts a turn), `DeliverEnd`, `WaitStart`, `AgentStop`, `WaitDie` (the background wait is
killed while the lead is idle). The last state has a sent, unread message, no wait lock, an idle lead and age 4, far
below 29. This is the fault of `WAIT_DEATH_UNSEEN`. With the clock off (`-1`) the line passes, so the clock is what
the line needs. The message is pushed once, far below the cap, so the cap of PR #35 does not take part.

With 2 messages, `MailBgWaitFound` still passes at 29, the bound of the common path (`MailLeadRead`): a killed
background wait does not make the longest wait longer than that bound.

### Rows this record adds to the table of section 5 of `docs/decisions/20261126-quint-spec.md`

| property | instance | K | `scripts/latency` |
|---|---|---|---|
| `UnreadReadWithinK` | `MailBgWaitFound` | 20 | (none: the same common path as `MailLeadRead`; 1 message) |

`MailBgWaitLost` is a broken variant: its K only turns the clock on, and it is set to 29 like `MailLateSend`.

### Latency

No K goes up and no code changes, so `scripts/latency` cannot change. It was not run.

## Options not chosen

- `K_MAIL = 0` for `MailBgWaitLost`: the line still breaks `UnreadReadWithinK`, but through `age` after `Post` and
  `DeliverPost` (age 1 > 0, depth 4), before any wait is killed. It would not show the fault of `WAIT_DEATH_UNSEEN`;
  with 29 the counterexample is the lost wait.
- Keep 40 in both instances: both values pass or break as expected, but 40 is not the smallest value for
  `MailBgWaitFound`, and it reads as a raise of K above the 29 of `MailLeadRead` that no measured path needs.

## Unverified

- The smallest value with 2 messages in `MailBgWaitFound` was not searched; only 29 was checked.
- The times are of one run each on the development machine, with other checks running beside them.
- Other open PRs may also change `spec/Mail.qnt`; these measurements are of `1a29958` and may differ after they merge.
