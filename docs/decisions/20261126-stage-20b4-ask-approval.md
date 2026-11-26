# Stage 20b4: asks and approvals as explicit types

Date: 2026-11-26. PR: none (stage 20b4 of the staged build, committed to main)

## Context

Two kinds of state live around the banto's questions to the user.

An ask (table `asks`) is a question the banto put in the ledger for the UI. It is open, answered or withdrawn
(`AskState`), and an answered ask carries two marks: `seen_at` (the banto's inbox printed it) and `woke_session` (the
SDK banto was woken for it in that conversation). Its rewake count is meta (`ask_rewake:<ask>`). Five places in
`src/ask.rs` wrote the rows, each with its own UPDATE, and the commands checked the state with `==`. Whether an
answered ask was already relayed was one SQL fragment (`relayed_sql`, four conditions joined by OR) that inbox, the wake
notice and the Stop check shared; no caller could tell which condition held (24th finding of stage 20a). The wake
notice judged "not woken in this conversation" in SQL, while `Ask.session`, `woke_at` and `woke_session` were selected
and never read in Rust (5th finding).

An approval is an answer with `--approve <kind>[,…]` that is not withdrawn. Eight places read it through
`flow::latest_approval` (an ID): the pre-tool gate, `bnt merge`, `pr create`, `cleanup --discard`, `automerge enable`,
`bnt sync`, `bnt next` and the gate of `bnt self install` (on its copy of the ledger). The head a merge approval is
bound to was put together twice (automerge enable and sync), and the rule "an install approval older than the merge
approval does not count" was written twice (`bnt next` and self install).

This stage writes both as types and transition functions without changing what `bnt` does. Stage 20c models them
(the Approval module, and the asks inside it).

## Decision

1. Approvals are read in `src/approval.rs`:
   - `struct Approval { id: i64, kinds: Vec<String> }` and `fn approval(conn, job, kind) -> Res<Option<Approval>>`,
     the newest answer of the job with that kind that is not withdrawn. Its SQL is the const `APPROVAL_SQL`; `bnt self
     install` opens a plain connection on its copy of the ledger and calls the same function
   - `Approval::head(conn, job) -> Head`, with `enum Head { Delegated(Option<String>), Pushed(Option<String>) }`: the
     head kept for a delegated approval, else the last head pushed by `bnt pr create` before the approval
   - `Approval::refused(conn, job)`: `automerge enable` refused it because the head changed
   - `merge_after(conn, job, install)`: the newer merge approval that makes an install approval stale
   - `kinds(approve)`: the kinds of an `approve` column
2. The doc of `Approval` keeps the intent of docs/decisions/20261126-stage-20b0-fixes.md (4): an approval is not used
   up; it lets the same kind of operation through any number of times until it is withdrawn, and a merge approval is
   bound to the head it approved (auto-merge at another head is refused unless the change carries the approval).
   This stage does not change it.
3. The asks are written only by `ask::transition`, one function per transition:

   | stage 20a transition | before -> after | function | called from |
   |---|---|---|---|
   | 86 | none -> open | `transition::open` | `bnt ask` (`put`) |
   | 87 | open -> answered | `transition::answer` (guard `AskState::open`) | `bnt ask answer` |
   | 88 | open -> withdrawn | `transition::withdraw` (guard `AskState::open` for the command) | `bnt ask withdraw`, `withdraw_closed_refs` (every write), `withdraw_if_not_sdk` (register) |
   | 89 | answered: not seen -> seen | `transition::see` | `bnt inbox` of the banto (`answered_open(mark)`) |
   | 90 | answered: woken in a conversation | `transition::woke` | `sdk::pass_asks` after Posted |
   | 91 | rewake n -> n+1 | `askrelay::mark_rewoken` through `wake::mark` (stage 20b3) | the watcher, `bnt sdk tick` |
   | 92 | relayed or not | `ask::answered` with `Relayed::RULE` | inbox and the handoff (`answered_open`), the wake notice (`to_wake`), the Stop check and the rewake (`askrelay::unrelayed`) |
   | 95 | approval -> withdrawn | the message's own withdrawal (stage 20b1); `APPROVAL_SQL` reads `superseded=0` | `bnt withdraw`, cleanup |
   | 96 | approval -> refused | written by `automerge enable` (events `automerge` op=refuse); read by `Approval::refused` | `bnt next` |
   | 97 | has an approval | `approval::approval` | the eight readers above |

   Transitions 93 (the evidence of a button answer, `apprledger`) and 94 (the answer with `--approve`,
   `message::post_answer`) keep their one writer.
4. `AskState::open() -> Result<(), NotOpen>`, with `enum NotOpen { Answered, Withdrawn }`, is the one guard of answer
   and withdraw; both commands match on it.
5. Relayed: `enum Relayed { Answered, RefClosed, JobDone, AskedAgain }`. `Relayed::RULE` lists each condition with its
   SQL on the asks row, in the order it is tried; the first that holds is the reason:
   - `Answered`: a message of kind answer refers to the ref message
   - `RefClosed`: the ref message is done or withdrawn
   - `JobDone`: the ref message's job is done
   - `AskedAgain`: a newer ask is on the same ref

   An ask without a ref is never relayed. `ask::answered(conn)` returns every answered ask of the banto with its
   `Option<Relayed>`; nothing is stored, so the ledger gets no column.
6. The wake notice judges in Rust (`to_wake`): an ask that is not relayed, not seen, and whose `woke_session` is not
   this conversation. `Ask.session` and `Ask.woke_at` are gone from the SELECT; the columns are still written.
7. Wait times (`scripts/latency`, debug build, 20 runs each, one after another on one machine):

   | | before | after | before, again |
   |---|---|---|---|
   | L1 median / 90th percentile | 678 / 685 ms | 679 / 689 ms | 679 / 685 ms |
   | L2 median / 90th percentile | 680 / 688 ms | 682 / 687 ms | 678 / 687 ms |
   | L4 median / 90th percentile | 2681 / 2691 ms | 2685 / 2692 ms | 2681 / 2689 ms |
   | load average (1 min, start -> end) | 12.4 -> 5.3 | 9.6 -> 3.6 | 3.6 -> 2.5 |

   The medians after differ from before by +0.1% (L1), +0.3% (L2) and +0.1% (L4). These paths read no asks. The
   readers of item 5 now bring every answered ask row of the banto into Rust (before, SQL left out the relayed ones);
   no script times them.
8. Before the types, the stage adds tests for five changes to the wakes that failed no test after stage 20b3 (the tick
   marking before Posted, the watcher giving the stale notice or the held PR to an SDK banto, the tick not giving the
   next reason when the first is gone inside the lock, the watcher without its settle), and for the relay conditions,
   the wake once per conversation and an approval passing again until withdrawn. The tick's test needs a pause
   between its judgment and its lock: `BANTO_DEV_TICK_HOLD` (only with `BANTO_DEV=1`) names a file the tick waits on.

### Left for later stages (each changes behavior)

- `asks.session` and `asks.woke_at` are written and never read; dropping the columns is a schema change.
- `ask::answered` reads every answered ask of the banto, and the `Answered` condition scans messages by `ref` without
  an index (as `relayed_sql` did). The list only grows; an index on `messages(ref)` or a bound would change the plan
  of the query, not the result.
- `withdraw_closed_refs` reads a closed ref as `superseded=1`, `Relayed::RefClosed` as `superseded<>0`. `bnt` writes
  only 0 and 1, so they agree; one fragment would make it one rule.
- `bnt merge --to-base` binds only a delegated approval to its head (`delegate::bound_head`); a button approval is
  checked against the time of the integration verify. `automerge enable` binds both through `Approval::head`.
- The evidence of a button answer (`apprledger`) can back any number of `--approve` answers, as an approval can pass
  any number of operations (10th finding of stage 20a, kept as intent).

## Options not chosen

- The relay rule as four bools read by SQL and a function over them: the same order in two places, and clippy's
  `struct_excessive_bools`. One table (`Relayed::RULE`) holds both the order and the SQL.
- The relay rule as one SQL CASE: the order would live in SQL, and the enum would be decoded from a number.
- A `relayed` column or table in the ledger: the brief keeps the ledger as it is, and the reason can change after it is
  read (a job that is done later).
- `Approval::kinds` as a typed enum: the kinds include the always-ask categories of the config, so they stay strings as
  in `message::APPROVALS`.

## Unverified

- The pause of `bnt sdk tick` for its test (`BANTO_DEV_TICK_HOLD`) is only open with `BANTO_DEV=1`; a run without it
  is not tested to skip the door (it reads one variable and returns).
- The cost of `ask::answered` on a ledger with many answered asks is not measured; the latency scripts have one ask
  at most.
