# Quint models of the interactions between roles: messages, wakes and the job state

Date: 2026-11-26. PR: none (stage 20c1 of the staged build, committed to main)

## Context

The owner asked for a Quint model of the interactions between agents, checked in all cases, kept up from now on, and
for the waits between agents not to grow. Stage 20b wrote the state of messages, the job, the wakes, the approvals,
the terminals, the conversations and the steps as types with one transition function each
(`20261126-stage-20b1-mail-state.md`, `20261126-stage-20b2-job-state.md`, `20261126-stage-20b3-wake.md`,
`20261126-stage-20b5-term-conv-step.md`). This stage models three of the six interactions of stage 20a (answer 4594:
six modules; safety by an inductive invariant with no bound on the steps; liveness and waits bounded with at least
the diameter in steps; quint and Java pinned with mise): `Mail` (messages, delivery, waits), `Wake` (the banto's
wakes) and `JobLife` (the job state). `Approval`, `Handoff` and `Slots` come in stage 20c2. It also adds the rule and
the checks that keep the models next to the code. The code does not change.

## Decision

### 1. Tools

`mise.toml` gets two tools:

- `"npm:@informalsystems/quint" = "0.34.0"`: the newest version on npm at this stage (`npm view`), on the node already
  pinned. `quint verify` 0.34.0 uses Apalache 0.62.4 by default (`quint verify --help`) and downloads it on its first
  run.
- `java = "temurin-21.0.13+9.0.LTS"`: Apalache runs on a JVM, and the npm package of quint brings none. The explicit
  search below (`quint verify --backend tlc`) runs from the same Apalache jar (`apalache/lib/apalache.jar`), so no
  third tool comes in.

`mise.toml [env]` sets `QUINT_HOME` (where quint keeps Apalache and its evaluator, about 200 MB) to
`${XDG_CACHE_HOME:-$HOME/Library/Caches}/banto-cli/quint`, the same root as the cache of `scripts/sdk-deps`, instead
of quint's default `~/.quint`. The JVM heap is `JVM_ARGS` (default `-Xmx2g` in `scripts/spec-verify`; Apalache reads
it and the explicit search gets the same `-Xmx`), with 4 workers: the development machine has 8 GB and 8 cores.

### 2. The models and their actions

`spec/Mail.qnt`, `spec/Wake.qnt` and `spec/JobLife.qnt`. Each holds one module with the bounds and the broken variants
as `const`, the state, one action per transition function, the properties, and the inductive invariant `Ind`, then
the instances (modules that fix the constants). The head comment of each module has the table of its actions and the
Rust functions; here they are again.

Mail (`src/message.rs`, `src/deliver.rs`, `src/wait.rs`, `src/workercmd.rs`, `src/hook.rs`, `src/sdk.rs`). State: the
message state (`MessageState`, with Read and Done as one state), its recipient, `sent` (`deliver::was_sent`), the
post's own delivery to come, the pushes to the recipient, the body in the recipient's context; per recipient its
agent (idle, working, gone), its surface (terminal, SDK), the SDK host's kept input, its wait (none, waiting, back
with messages, printed) and the wait lock (`wait::WaitLock`).

| action | Rust |
|---|---|
| `Post(m)` | `message::insert_message` |
| `DeliverPost(m)` | `deliver::deliver_posted` -> `deliver_to` -> `deliver_inner` |
| `Redeliver(r)` | `deliver::redeliver` -> `deliver_inner` (the watcher, the Stop hook's `spawn_redeliver`, the recheck child, `sdk::after_idle`) |
| (inside both) | `deliver_inner`: `wait::waiting_for_message`, the reread (`MessageState::Unread`, `was_sent`), `sdk::deliver` with `Passing::Passed` and `Kept`, `send`, `record_all` |
| `WaitStart(r)` | `wait::wait`: `try_wait_lock` |
| `WaitTake(r)` | `wait::wait`: `take_unread` (records sent); the lock goes when `wait` returns |
| `WaitTimeout(r)` | `wait::wait` at its limit: `deliver::deliver_lock`, `take_unread`, then `drop(lock)` |
| `WaitPrint(r)` | `workercmd::cmd_wait`: `message::inbox_peek` and `emit_reason` (a worker's wait prints the Got line) |
| `WaitMark(r)` | `workercmd::cmd_wait`: `message::inbox_mark` -> `mark_read` (a lead's wait) |
| `WaitDie(r)` | the wait's process ends before it prints |
| `Inbox(r)` | `messageview::worker_inbox` -> `message::inbox_claim` -> `inbox_mark` -> `mark_read` |
| `Withdraw(m)` | `message::withdraw` -> `withdraw_row` -> `set_withdrawn` |
| `AgentStop(r)` | `hook::stop`: blocks while unread and no wait lock |
| `AgentStopAgain(r)` | `hook::stop` in the turn after a block (`stop_hook_active`, nothing newer): the turn ends unread, and `deliver::hand_back` makes the delivered ones undelivered (added after the review; `20261127-stage-20c1-hand-back.md`) |
| `AgentTurn(r)` | a turn the recipient starts by itself |
| `HostPass(r)` | the SDK host passes a kept input at its idle (`sdk-host/src/host.ts`) |
| `AgentDie(r)` | the recipient's terminal or host ends |

Wake (`src/wake.rs`, `src/hook.rs`, `src/sdk.rs`, `src/askrelay.rs`, `src/message.rs`). State: the surface (terminal,
SDK), the banto (idle, working, gone), a wake given and not acted on, the messages to the banto with their mark (a
`sent` delivery) and the wakes that named them, the time-based reasons (stale, held PR, free slot) and the kick with
their marks, the asks (answered, relayed) with their rewakes marked and given, the Stop check's last block, the
watcher (off, polling, settling).

| action | Rust |
|---|---|
| `Post(m)` | `message::insert_message` of a message that `message::wakes_banto` |
| `Raise(x)` | a time-based reason becomes due: `deliver::stale_wake`, `heldpr::wake`, `queue::wake_scan`; the kick mark |
| `Answer(a)` | `ask::transition` (the user answers); `deliver::wake_ask` for an SDK banto |
| `Minute(a)` | time passes for `askrelay::rewake_due` |
| `WatchSee` | `Watch::check`: `wake::due` with `Surface::Terminal`, then the settle |
| `WatchWake` | `Watch::check` after the settle: `wake::due` again, `wake::mark` of each reason, exit 2 |
| `SdkIdle` | `sdk::after_idle`: `message::banto_wakers`, `deliver::redeliver` -> `sdk::deliver` (Posted writes the sent mark) |
| `SdkTick` | `bnt sdk tick`: `wake::due` with `Surface::Sdk`, the delivery lock, `wake::again`, the input, `wake::mark` after Posted |
| `BantoRead` | the banto's `bnt inbox` and its `post answer` of an answered ask (`ask::Relayed`) |
| `BantoStop` | `askrelay::stop` |
| `BantoTurn` | a turn the banto starts by itself |
| `BantoDie` | the banto's conversation ends |

JobLife (`src/jobstate.rs`, `src/lifecycle.rs`, `src/message.rs`). State: `jobs.state`, `wait_ok`, the lead's unread
messages (a count, and whether one answers the open final), the open final, whether the lead's terminal is live, the
step of `bnt finish`. `nextOf` is `jobstate::next` written again in Quint; the table that property 11 checks is written
apart from it, from the rules of the decision record of stage 20b2.

| action | Rust (each asks `jobstate::next`) |
|---|---|
| `Start(j)` | `lifecycle::start` (`JobEvent::Start`, T1) |
| `FirstCall(j)` | the bound lead's first call (`FirstCall`, T2) |
| `PostToLead(j)` | `message::post_to_lead`, `post_answer` (`require_open` refuses held and done) |
| `PostFinal(j)` | `message::post_as_lead` of a final (`PostFinal`, T3) |
| `LeadRead(j)` | `message::inbox_mark` -> `lead_read_effects` (`Read(..)`: T4, T4', T6, T12; `wait_ok` from `--wait-ok`) |
| `FinishWait(j)` | `lifecycle::finish_wait` (`FinishWait`, T5) |
| `FinishBegin(j)` | `lifecycle::finish_begin` (`FinishBegin`, T7) |
| `FinishStop(j)` | step (2) of `bnt finish` (`src/cli/finish.rs`) |
| `FinishClose(j)` | `lifecycle::finish_close` (`FinishClose` with the unread counted again, T8) |
| `Reopen(j)` | `lifecycle::reopen` (`Reopen { live: Some(false) }`: T9, T10, T11) |
| `Close(j)` | `lifecycle::close` (`Close`, T13) |
| `TermDie(j)` | the lead's terminal ends |

The faults stages 20b0 to 20b5 fixed are in their fixed form: a lead's wait marks read after it printed (20b0); a wait
at its limit reads once more inside the delivery lock and lets the wait lock go after (20b5, fault 18, second form);
an SDK input the host kept past the limit is sent (`Kept`, 20b5, fault 19); delivery goes to the one terminal of the
role (20b5, fault 4: the model has one terminal per role and job). Their faulty forms are broken variants (5).

### 3. The properties

The properties 1 to 14 of stage 20a, 5.2, and one more (6a). S: safety, checked by the inductive invariant `Ind` of
the module's `*Base` instance. B: bounded, `age <= K` over every reachable state of the instances without `Base`, and
"the run does not stop while it waits" (below).

| # | module | property | type | broken variant that breaks it |
|---|---|---|---|---|
| 1 | Mail | `ReadIsDelivered`: a message read was shown to its recipient | S | `READ_BEFORE_PRINT`: a lead's wait marks read before it prints (the fault 20b0 fixed) |
| 2 | Mail | `NoSendWhileWaiting`: no hc send while the recipient's wait waits | S | `UNLOCK_BEFORE_REREAD`: a wait at its limit lets the lock go, then reads (0237551) |
| 3 | Mail | `SentMeansSomeoneWillRead`: sent and unread means the agent works, a wait has it, or the host keeps it | S | `BG_WAIT_DIES`: a background wait dies while its agent is idle (stage 20a, 3rd chapter, 3); `NO_HAND_BACK`: Stop lets a turn end with a sent message unread and leaves it delivered (the fault the review found, fixed in this stage) |
| 4 | Mail | `WithdrawnIsInert`: a withdrawn message is not pushed | S | `DELIVER_NO_REREAD`: delivery sends what it was given without reading again |
| 5 | Mail | `UnreadReadWithinK`: an unread message is read within `K_MAIL` steps of its recipient | B | `LATE_SEND`: delivery does not send to an idle terminal |
| 6 | Mail | `WaitReturnsOnMail`: a waiting wait returns within `K_WAIT` steps once a message is unread | B | `SLOW_WAIT`: the wait needs one more step before it returns |
| 6a | Mail | `DeliveredOnce`: delivery pushes a message at most once, and once more after each hand back | S | `KEPT_DEFERRED`: a kept SDK input is deferred (the fault 20b5 fixed) |
| 7 | Wake | `OneWakePerMessage` | S | `NO_UNREAD_MARK`: the watcher does not mark the messages it woke for |
| 8 | Wake | `WokenIsReceived`: a mark only for a wake the banto got | S | `MARK_BEFORE_POST`: the tick marks before the host took the input |
| 9 | Wake | `BothSurfacesAgree`: the banto's path gives the reasons of the one judgment (the kick only on the terminal) | S | `SDK_SKIPS_HELD`: the tick skips the held PR |
| 10 | Wake | `AnsweredAskRelayedWithinK`: an answered ask is relayed within `K_ASK` steps | B | `NO_REWAKE`: no rewake |
| 11 | JobLife | `TransitionsAreTheTable` | S | `REOPEN_DONE`: reopen opens a done job |
| 12 | JobLife | `NoCloseWithUnread`: done, held and waiting are entered with nothing unread | S | `CLOSE_NO_RECOUNT`: step (3) of finish uses the count of step (1) |
| 13 | JobLife | `WaitNeedsPermission`: waiting needs `wait_ok` and uses it up | S | `KEEP_WAIT_OK`: T5 keeps `wait_ok` |
| 14 | JobLife | `ClosingLeaves`: a closing job leaves closing within `K_CLOSE` steps | B | `SLOW_CLOSE`: step (3) is refused once more |

`spec/expect.txt` lists what each instance must give, and `scripts/spec-verify` compares every run with it, so a
broken variant that stops breaking its property fails the check as a pass that breaks does. The results of this
stage, all equal to `spec/expect.txt`: every `*Base` and every bounded instance passes, every broken variant breaks
the property of its row.

### 4. Why "all cases"

- **Safety, with no bound on the steps.** `quint verify --inductive-invariant Ind --invariant Safety` on `MailBase`
  (two recipients, three messages), `WakeBase` (two messages, one ask) and `JobLifeBase` (two jobs). Apalache checks
  three things: `Ind` holds in every initial state, one step from any state where `Ind` holds (reachable or not) keeps
  it, and `Ind` implies the properties. Then `Ind` holds in every reachable state, however long the run. `Ind` is the
  safety properties, the ranges of the variables (`TypeOK`) and the facts that close them under a step (`Lemmas`,
  for example "the wait lock is held exactly while the wait waits" and "an idle agent with a sent, unread message has
  a wait that has it or its host's queue"). The smaller instances of the bounded checks are runs of these (fewer
  parties, messages or jobs), so the safety properties hold there too.
- **Bounded properties, every reachable state.** `quint verify --backend tlc` on the other instances explores every
  reachable state, breadth first, until no new state is left; it does not stop at a number of steps. The depth it
  reports is the diameter: every reachable state is that many steps or fewer from an initial state. So it is the
  check "with at least the diameter in steps" of answer 4594, run to the end.

  It is the other engine of `quint verify`, not Apalache with `--max-steps`, because the latter did not end in time:
  Apalache on `MailBase` with `--max-steps 8` had not ended after 11 minutes (5.4 CPU minutes, load average about 50),
  and the diameters here are 15 to 28. The explicit search of the same states ends in seconds to minutes.
- **A run that stops.** The explicit search runs with deadlock checking off (quint passes `-deadlock`), so a state
  where nothing can happen would end a run quietly and stop its clock below K. Each module has `Stuck`: none of the
  steps the system owes can happen (the deliveries, the wait's steps, the agent's inbox and turn end, the host's pass;
  the watcher's and the tick's steps, time passing for a rewake, the banto's read and turn end; the lead's steps and
  the close of a held job) and the run is not finished. The steps of the environment (a post, a withdrawal, an answer,
  a turn started by itself, a death) are not owed. Each bounded property also says "not stuck while it waits", so a
  wait that can last forever breaks it (`LATE_SEND` and `NO_REWAKE` break their property this way).
- **The clocks.** `age` counts the steps of one party: of the recipient of message 1 (Mail), of the job (JobLife), of
  the banto (Wake, which has one party). A step of another recipient or another job runs beside them and adds no wait
  for this one, so counting it would bound the other party's work, not this wait. A clock stops at K + 1, so that the
  states stay finite, and K = -1 turns it off. Mail follows message 1 only: the messages are alike until they are
  posted (the recipient is chosen at init and they are posted in any order), so message 1 stands for any of them.
- **One party and one clock at a time.** `MailLeadRead`, `MailLeadWait`, `MailWorkerRead` and `MailWorkerWait` have
  one recipient and one clock each, `JobLifeOne` one job. The parties share nothing but the bounds of the environment
  (deaths, posts), and with one party all of them go to it, so its runs in an instance with two parties are runs of
  the instance with one. Two clocks in one instance multiply the states (2.3 million and 200 seconds for one
  recipient, against 1.0 million and 0.3 million apart).
- **The bounds** (stage 20a, 5.3, measured; the times of one `scripts/spec-verify` on the development machine, whose load
  average was 30 to 55 during this stage):

  | module | instance | bounds | states | diameter | time |
  |---|---|---|---|---|---|
  | Mail | `MailBase` (inductive) | 2 recipients, 3 messages, 1 death, 2 turns of their own (or ended past a block), 2 waits | (symbolic) | (none) | 13 s |
  | Mail | `MailLeadRead`, `MailLeadWait` | 1 recipient (a lead), 2 messages, the rest the same | 5,641,334; 1,375,564 | 33; 26 | 78 s; 25 s |
  | Mail | `MailWorkerRead`, `MailWorkerWait` | 1 recipient (a worker), 2 messages, the rest the same | 3,928,420; 1,196,227 | 32; 25 | 57 s; 23 s |
  | Wake | `WakeBase` (inductive) | 2 messages, 1 ask (3 rewakes), both surfaces, 1 death, 2 misses | (symbolic) | (none) | 12 s |
  | Wake | `WakeAll` | 1 message, the rest the same | 183,531 | 26 | 9 s |
  | JobLife | `JobLifeBase` (inductive) | 2 jobs, 2 unread at most, 3 posts, 1 terminal that ends | (symbolic) | (none) | 13 s |
  | JobLife | `JobLifeOne` | 1 job, the rest the same | 2,894 | 15 | 5 s |

  (The numbers are those after the review's fix, with `AgentStopAgain` in the model.)

  Why these are enough: two messages to one recipient give a message that comes while another is delivered, waited
  for or printed (stage 20a, 3rd chapter, 3 and 18), and both surfaces of the recipient are chosen at init; two waits
  give a wait after a wait; one death covers each process that can end (the agent, the wait, the host) at each step;
  two turns of their own let an agent work and stop between the deliveries. Three messages were the plan of stage 20a:
  with one recipient the explicit search did not end (more than 2.6 million states at depth 15 after 2 minutes, with
  the clocks off), while the inductive invariant has them (three messages, two recipients). In Wake, one ask with
  three rewakes and two misses is the longest way an answer can wait; the bounded check has one message (two took
  three minutes, 958 thousand states), the inductive check two. JobLife's one job with two unread and three posts
  reaches "counted again, there is more" (T8's guard) and every rule of the table, with a terminal that ends for T9 to
  T11.

### 5. The bounds K and the wait times

K is the smallest value with no violation in every reachable state (found by trying values; with K - 1 the property
breaks), in steps of the party:

| property | instance | K | `scripts/latency` |
|---|---|---|---|
| `UnreadReadWithinK` | `MailLeadRead` | 29 | L1 and L2 follow the shortest such path: `Post`, `DeliverPost` (left to the wait), `WaitTake` (the 1 s poll), `WaitPrint`, `WaitMark` (5 steps) |
| `WaitReturnsOnMail` | `MailLeadWait` | 14 | L1, L2: the wait returns at the poll after the post (`WaitTake`) |
| `UnreadReadWithinK` | `MailWorkerRead` | 28 | (no interval; a worker's wait prints IDs, and the worker reads with `bnt inbox`) |
| `WaitReturnsOnMail` | `MailWorkerWait` | 14 | (none) |
| `AnsweredAskRelayedWithinK` | `WakeAll` | 20 | (none; the rewake comes 3 min after the answer, then every 10 min, 3 times; L4 is the watcher's `WatchSee`, the 2 s settle, `WatchWake`) |
| `ClosingLeaves` | `JobLifeOne` | 9 | (none) |

The latency script measures the common path in time; K bounds the longest path in steps. A change that adds a step
to a path of the worst case breaks `age <= K` (`SLOW_WAIT` and `SLOW_CLOSE` show it), and a change that can leave a
wait to nobody breaks the "not stuck" half (`LATE_SEND`, `NO_REWAKE`). Raising a K is a decision, written in a
decision record with `scripts/latency` before and after.

### 6. Keeping the models with the code

- `spec/map.txt`: one line per file and model, the table of stage 20a, 6.1, with the files stage 20b added
  (`src/wake.rs`, `src/jobstate.rs`, `src/approval.rs`). The lines of `Approval`, `Handoff` and `Slots` are there now,
  under a comment that says stage 20c2 makes them.
- `scripts/check-spec-map.sh` (the same form as `check-guide-decision.sh`; in `mise run lint-guide`): in the CI of a
  pull request, a diff that changes a mapped file must change its model, or the PR body has a line
  `Spec-unchanged: <why>`. Elsewhere it prints "skipped". The escape is a line in the PR body, not a mark in a file,
  because a mark in a file would let the next change through too; the PR keeps the reason for the review.
- AGENTS.md, Principles: "Model every interaction" and "Do not add waiting".
- `mise run spec` (typecheck, the runs of `quint test`, and `quint run` of `Ind`; no Java) is part of `mise run ci`.
  `mise run spec-verify` (`scripts/spec-verify`) is not: its 25 checks take 6 to 11 minutes on the development machine
  (about 7 in the run of the table above, 11 in an earlier run under more load), more than the "a few minutes" that would
  go into the check of every commit, and it needs Java and the download of Apalache. It runs in the CI of every pull
  request (below), and a change to a model runs it before its commit.
- `.github/workflows/spec.yml`: on a pull request, on the runner of the release workflow, the spec map check, `mise run spec`
  and `mise run spec-verify`, with the quint folder in `actions/cache` keyed by the version of quint. The actions are
  pinned in `.github/workflows/actions.lock` (`gh actions-lock`). The rest of `mise run ci` in GitHub Actions is a later
  stage.

## Options not chosen

- `quint run` only (random simulation): no Java and fast, but random runs cannot say "all cases". It stays as the quick
  check of `mise run spec`.
- Apalache with `--max-steps` at least the diameter for the bounded properties (the plan of stage 20a): it did not end
  in time on this machine (4).
- Compiling to another language for another model checker: one more tool; `quint verify --backend tlc` already does the
  explicit search with the jar that Apalache brings.
- A clock that counts every step: the bound would count the work of the other recipients and jobs, and the explicit
  search with two parties grew past 2 million states.
- A mark in the code files for "the model does not change" instead of the PR line: it would let the next change pass
  without a reason.
- Java 17 (the version the Apalache docs name first): 21 is a long-term version too and ran Apalache 0.62.4 and the
  explicit search here.

## Unverified

- That Apalache 0.62.4 supports Java 21 officially: its docs and releases name different versions; it ran here.
- The CI job `spec` has not run on GitHub (nothing is pushed in this stage): the cache, `install_args` of mise-action
  and `GITHUB_EVENT_PATH` for the PR body are read from their docs, not seen.
- `Stuck` is written by hand from the guards of the actions (quint has no "enabled"). A guard it says is open while
  the action is closed would hide a stuck state; one it says is closed while the action is open would show as a
  violation of a pass instance (none did).
- The assumptions the models make (head comments): `deliver_inner` as one step (the hc calls between its reread and
  its record are not split), `bnt inbox`'s output reaching the agent, a background wait not killed while its agent is
  idle, the watcher's exit 2 reaching the banto (it marks before), one terminal per role.
- "An agent does what it is told". The first form of Mail had the agent always follow a Stop block (its turn could
  end only with nothing unread), so `SentMeansSomeoneWillRead` held only because of it; the review found the way
  around it (`active && max <= last` in `hook::stop`) and the fault behind it, fixed by
  `20261127-stage-20c1-hand-back.md`. The models now have each place an agent may not follow as a step of the
  environment with a bound: Mail's `AgentStopAgain` and `AgentTurn` (both counted by `MISS`), Wake's `BantoRead`
  without relaying (counted by `MISS`) and `BantoStop`, which blocks only once per newer ask (`askrelay::stop`).
  What is left is fairness, not obedience: a working agent, banto or lead takes some step (the steps a model says
  are owed in `Stuck`). JobLife's lead may do any of its steps in any order; `ClosingLeaves` assumes a lead with a
  live terminal keeps taking steps while closing (it may read instead of finishing, but not stop forever).
