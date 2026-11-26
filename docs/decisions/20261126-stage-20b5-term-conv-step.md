# Stage 20b5: terminal states, conversations and steps as explicit types

Date: 2026-11-26. PR: none (stage 20b5 of the staged build, committed to main)

## Context

Three kinds of state were left after stages 20b1 to 20b4.

`terms.status` held two sets of words in one column (7th finding of stage 20a). The watcher, a delivery, a wait and
`bnt next` copied hc's state of a terminal into it (`Peer::word`), an Agent SDK conversation wrote its own state into
it (`ConvState`: idle, working, blocked, lost, closed), and the stop of a stray terminal wrote `'gone'` by hand. Readers
parsed it with `Peer::from_word`, which reads lost and closed as no state, and two SQL reads compared with a literal
`'gone'`. The recipient's terminal was read twice, by `deliver::target_term` and `context::latest_term`, both "the
newest status_at of the role" (4th finding).

`convs.state` was written in fourteen places: `put_state` (convs and terms.status) from the claim, `sdk state`, `sdk
closed`, the cleanup and six lost writers (the why of one of them a literal), and a convs-only UPDATE for four closes.
(The body of commit f73f35f says "eleven" and "five"; these are the right counts.)
Each place wrote its own `conv` event with its own actor and why.

`steps.state` moved through five UPDATE statements, each with its own guard in SQL, and `bnt verify` and its child called two of
them by hand.

Stage 20a also listed three faults it had only read (3rd chapter, 4, 18 and 19). This stage tests each on the tree of
stage 20b4 first, and fixes the ones that happen (answer 4594: 1 = A).

## Decision

1. `context::TermStatus` is the one set of words of `terms.status`: `Idle`, `Working`, `Blocked`, `Gone`, `Done`,
   `Other` (hc's) and `Lost`, `Closed` (an SDK conversation's), with `From<Peer>` and `From<ConvState>`. The stored words
   do not change.
   - Every write goes through `context::set_status(conn, name, status, now, StatusWrite)`: `Changed` (a copy of hc's
     state, only when the word changes, so `status_at` keeps when it last changed), `Always` (an SDK conversation, with
     the time of `convs.state_at`), `OfJob(job)` (a stopped stray, only while the row is that job's).
   - The readers that decide something use `TermStatus::read` (hc's older `finished` and `error` read as gone and done)
     and `TermStatus::peer` (None for lost and closed, as `Peer::from_word` did). The SQL reads take the word from
     `TermStatus::Gone`. The readers that only print the stored word (`show --json`, the job report) print it as before.
2. `context::latest_term(conn, role, job) -> Option<LatestTerm { name, session_id, status }>` is the one read of the
   recipient's, the banto's and the lead's terminal (delivery, the watcher's redelivery, `banto_term`, `lead_term`).
   Newest is the row registered last (terms `rowid`), not the newest `status_at` (see 6).
3. A conversation moves only through `sdk::transition`:

   | stage 20a transition | before -> after | function | writers before -> after |
   |---|---|---|---|
   | 73 | none -> before claim | `start` (unchanged) | 1 -> 1 |
   | 74 | before claim -> idle | `transition::claim` | 1 -> 1 |
   | 75 | open -> idle, working, blocked | `transition::set` (takes `Open`, so it cannot write lost or closed) | 1 -> 1 (`put_state`) |
   | 76, 77 | -> lost | `transition::lose` with `Lost { HostGone, NeverClaimed, LaunchFailed, Host { why, pending } }` | 7 (`write_lost`, `sdk state lost`, the handoff relaunch twice, a lead host's launch and relaunch, banto start --sdk) -> 1 |
   | 78, 79 | -> closed | `transition::close` with `Close { Host, Cleanup, Handoff, Replaced, Reopen }` | 6 (`sdk closed`, the cleanup, the handoff, banto start --sdk, a lead host's launch, reopen; two forms of UPDATE) -> 1 |
   | 80 | closed stays closed | the guard in `cmd_state` (unchanged) | 1 -> 1 |

   `Lost` and `Close` give the actor and the why of the `conv` event; `Close::closes_term` says whether terms.status
   becomes closed too (the host and the cleanup: yes; the handoff, replaced and reopen: no, the terminal name belongs to
   the newer conversation, whose claim makes it idle). The words a host may write with `sdk state` are `HostState`
   (`Open(Idle | Working | Blocked)` or `Lost`). The guards stay in the callers that read the row first: the epoch,
   a closed conversation staying closed, the row not changed meanwhile (`write_lost`). "Not ended" is
   `ConvState::ended` in Rust and `sdk::not_ended_sql` in SQL (six SQL copies and four Rust copies before).
4. A step moves only through `steps::apply(conn, key, Move)`. `Move::from` is the guard and `Move::to` the state after:

   | stage 20a transition | before -> after | `Move` | writers before -> after |
   |---|---|---|---|
   | 107 | none -> todo | `insert_todo` (unchanged) | 1 -> 1 |
   | 108 | todo -> running | `Claim { pid }` | 1 -> 1 |
   | 109 | running -> done or failed | `End { exit, out }` | 2 (`end`, the verify child) -> 1 |
   | 110 | running -> todo | `Release` | 3 (`guarded`, the verify child, `bnt verify`) -> 1 |
   | 111 | done, failed, lost -> running | `Retake { pid }` | 1 (inside `take`) -> 1 |
   | 112 | running, owner gone -> lost | `Lose` (from `recover`, stage 20b0) | 1 -> 1 |

5. Unused state (16th finding): the table `ops`, the table `judges` and the column `terms.resident` are neither written
   nor read (checked with `git grep`: only the schema, `ledger::TABLES` for doctor, and the fixed JSON keys `ops: []`,
   `ops_pending: 0`, `resident: false`). They stay: dropping a table or a column changes the form of every ledger (a
   migration with a backup). The doc of `ledger::SCHEMA` says so.
6. The three faults:
   - 4 (delivery to the wrong terminal of a role): **happens.** With two rows of one role in one job, a state written
     to the older row later (its end mirrored) made delivery choose the older terminal, and the post said the recipient
     is down (exit 6) while the newer one was idle. Fixed: the row registered last (rowid). `bnt`'s own terminal names
     are fixed per role and job and `register_term` keeps a row's place when it registers a name again, so only `bnt
     dev bind` makes the second row today. Test: tests/deliver.rs `delivery_goes_to_the_newest_registered_terminal`.
   - 18 (a wait at its limit and a delivery at the same time): **happens.** A delivery looks at the wait lock before it
     reads again; when the lock is held it records `waiting` and leaves the message to the wait. A message posted after
     the wait's last read, while it was returning at its limit, was left to no one: the wait said "nothing came" (exit
     16). Fixed without a longer wait: at its limit the wait lets the lock go and reads the unread messages once more,
     so a delivery that saw the lock held is always followed by that read. Test: tests/worker.rs
     `lead_wait_at_its_limit_returns_a_message_that_came_meanwhile`, with the door `BANTO_DEV_WAIT_TIMEOUT_HOLD` (only
     with `BANTO_DEV=1`; `sys::dev_hold` is the one form of these doors, the tick's too).

     The first form of this fix (0237551) let the wait lock go and then read. That broke what delivery relies on
     (src/deliver.rs, before its reread: "wait records the delivery before it lets the lock go"): a delivery that ran
     between the lock going and the read found the lock free and the message not sent, and hc sent it, while the wait
     returned it too, so a background wait got the message twice (review finding 1). Now the read once more and its
     sent record happen inside the recipient's delivery lock (`deliver::deliver_lock` on the terminal of
     `context::latest_term`; the same lock `deliver_inner` holds until it records), and the wait lock goes only after
     them. A delivery that saw the wait lock held ended before the wait got the delivery lock, so the read sees its
     message (nothing is missed). One that comes while the wait holds the delivery lock is Busy and sends nothing; its
     message was written before it tried the lock, and the wait's return makes the recipient read its messages, as Busy
     means for a delivery. One that comes after both locks go reads again and finds the sent record (nothing twice). The
     wait waits for the delivery lock only while a delivery holds it, and a delivery that sees the wait lock held
     records `waiting` and lets it go at once. Test: tests/worker.rs
     `lead_wait_at_its_limit_and_a_delivery_at_its_reread_pass_a_message_once`, with the door
     `BANTO_DEV_WAIT_REREAD_HOLD` right before the read (it fails on the first form: the lead got an hc send and the
     wait's output).
   - 19 (the SDK host gets a message twice): **happens.** When `input_passed` did not show within `PASS_TIMEOUT_MS`
     after the host took `POST /input`, the delivery was deferred; the host kept the input and passed it at its next
     idle, and that idle posted the same messages again. Fixed: `wait_passed` returns `Passing { Passed, Closed, Kept }`
     and `Kept` (the limit passed with the stream still open) is delivered, as `Passed`. A stream that closes without it
     is still deferred. The wait is as long as before. Test: tests/sdk.rs
     `deliver_does_not_post_again_what_the_host_kept_past_the_limit`, with the fake host's `stall`.
7. The types stage 20b made, as the start of the modules of stage 20c:

   | stage | types and transition functions | stage 20c module (stage 20a, 5) |
   |---|---|---|
   | 20b0 | `steps::recover` (running -> lost), the lead's wait reads before it marks | Slots, Mail |
   | 20b1 | `message::MessageState`, `mark_read` / `mark_done` / `withdraw`, `UNREAD_WHERE`, `message::Mark`, `deliver::Attempt`, `wait::WaitLock` | Mail |
   | 20b2 | `jobstate::{Rule, JobEvent, Transition, Refusal, next}`, `message::transition_note`, `Route`, `flow::put_pr_head` | JobLife |
   | 20b3 | `wake::{WakeReason, Surface, due, again, mark, redeliver}` | Wake |
   | 20b4 | `approval::{Approval, Head, approval, merge_after}`, `ask::transition`, `AskState::open`, `ask::Relayed` | Approval |
   | 20b5 | `context::{TermStatus, set_status, latest_term}`, `sdk::{transition, Open, HostState, Lost, Close, not_ended_sql}`, `ConvState::ended`, `steps::{Move, apply}` | Wake and Mail (the recipient and its state), Handoff (the conversation), Slots (the step) |

8. Wait times (`scripts/latency`, debug build, 20 runs each, run one after another on one machine):

   | | before (stage 20b4) | after | before, again |
   |---|---|---|---|
   | L1 median / 90th percentile | 693 / 722 ms | 691 / 713 ms | 689 / 715 ms |
   | L2 median / 90th percentile | 698 / 716 ms | 692 / 714 ms | 691 / 719 ms |
   | L4 median / 90th percentile | 2688 / 2692 ms | 2685 / 2702 ms | 2713 / 2722 ms |
   | load average (1 min, start -> end) | 3.9 -> 1.6 | 1.5 -> 1.4 | 1.4 -> 1.6 |

   The medians after are within 1% of both runs before.

### Left for later stages (each changes behavior)

- `bnt banto start --sdk` names the terminal `banto-sdk-<seconds>`. Two starts in one second give the same name, and
  `sdk_conv` (newest epoch, then newest `state_at`) can then pick the closed older row, so `bnt sdk close` on that name
  closes nothing. Seen while writing a test; not reached by a person's use.
- When a lead's background wait holds the message lock across a rerun of a worker refused at the gate (`_hold` in
  `bnt wait`), letting the inner lock go at the limit does not free it; the read once more of 6 still happens, but a
  message posted after it and before the outer lock goes is left as `waiting`.
- A `Kept` SDK input is recorded as sent on the host's word that it took it; if the host dies before it passes it, the
  conversation becomes lost and the message stays unread, as a terminal that dies after `hc send`.
- The two readers that print terms.status (`show --json`, the job report) print the stored word, so an old ledger's
  `finished` shows as is; reading it through `TermStatus` would print `gone`.

## Options not chosen

- A `registered_at` column for "the terminal registered last": a change of the ledger's form for a case only `bnt dev
  bind` makes; the rowid gives the same order for the rows `bnt` writes.
- For fault 18, a delivery that waits for the wait lock instead of trying it: a post would wait as long as a lead's
  wait (up to 100 seconds).
- For fault 19, stable input IDs with the host refusing an ID it already passed: a change in the host and in bnt for
  the same result, and a message set that changes between two posts would still pass twice.
- `TermStatus` as `Peer` plus two variants (`enum TermStatus { Peer(Peer), Lost, Closed }`): the stored word would have
  two sources again.

## Unverified

- The doors `BANTO_DEV_WAIT_TIMEOUT_HOLD` and `BANTO_DEV_TICK_HOLD` are only open with `BANTO_DEV=1`; a run without it
  is not tested to skip them.
- Fault 19 is tested with a fake host that keeps the event stream open; the real host's queue (`outbox`) is read from
  sdk-host/src/host.ts, not run.
