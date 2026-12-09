# The banto's next steps get a row in bnt

Date: 2026-12-08. PR: #134

## Context

The banto ends many replies with a list of next steps (a user's own instructions may ask for it). Nothing starts such a
step: the banto runs only when bnt wakes it or the user speaks, and every wake of bnt starts from a ledger row. So the
steps were copied from reply to reply and never done. One example: "queue a job to fill the decision record PR
numbers" was copied about eight times and never queued; its wait (two other jobs) was never written, so nothing moved
when the wait cleared.

The rows that move such steps exist already. `bnt queue add --after <job>,…` holds a job until the named jobs finish
with success, and the free-slot wake then wakes the banto (`queue::hold_check`, `queue::wake_check`, `wake::due`). The
backlog keeps candidates that need judgment. What was missing is a deterministic step that turns a promise in the reply
into a row.

## Decision

- A new check in the banto's Stop, `nextcheck::stop`, joins `banto_stop` (`src/hook.rs`) next to
  `apprnotice::stop` and `askrelay::stop`. No new table and no ledger SCHEMA change.
- It runs only when `[banto] next_steps_head` (or `BANTO_NEXT_STEPS_HEAD`; environment > config) is set, only for the
  banto's session, and not when the Stop input has `stop_hook_active: true`, so it blocks at most once per turn. The
  heading text is the user's own wording, so it has no default and the shipped template shows only a neutral example.
- It reads the last reply with `apprnotice::last_reply`, finds the last line that holds the heading text (as a markdown
  heading, bold text or a plain line), and takes the list items after it (`- `, `* `, `1. ` and indented continuation
  lines) up to the first other non-empty line.
- An item is recorded when one of its words names a live row: `q<N>` of a queue item not started and not cancelled
  (`queue::qref`, `queue::get`), `B<N>` of an open backlog item (`backlog::bref`, `backlog::get`), or the name of a job
  that is not done. `queue::qref` and `backlog::bref` are the parsers that `--after` and `--closes` already use.
- Unrecorded items block with fixed lines: the count, one line per item (cut to 80 characters), and a `Fix:` line: a
  clear step is queued now (`--after` when it waits for jobs) and written as `q<N>`; a step that needs judgment, a date
  or the user goes to the backlog and is written as `B<N>`; a step that a job's notice moves names the job.
- It fails open: no key, no heading, no list, no reply or an unreadable ledger lets the Stop through.
- Model: `spec/Wake.qnt` gets the flag `unrec` (the reply has an unrecorded item), `stopActive` (a Stop of the turn
  blocked: the next Stop is a continuation), the actions `BantoPromise` and `BantoRecord`, the check in `BantoStop`, the
  properties `NextStepsBlocked` and `NextBlockOncePerTurn` in `Safety` (so in the inductive check of `WakeBase`), and
  the broken variants `WakeNextNoCheck` and `WakeNextEveryStop`.

### Guide changes

`share/docs/banto.md` gets two lines in "Decisions": write every promised next step with its bnt ID (queue now for
clear steps, `--after` for waits; backlog for judgment, a date or the user; the job name for steps a job's notice
moves), and that the Stop hook blocks replies without them when the key is set. This cannot be only a hook: the hook
can see that an item has no row, but the choice between the queue and the backlog (is the step clear, or does it need
judgment, a date or the user?) is a judgment the banto makes, and the guide line tells it how to make it before the
block comes.

## Options not chosen

- A new table of promises with its own wake: it would repeat the hold grammar of the queue (`after:`, `until:`), and
  it still relies on the banto writing each promise into it; the Stop check is needed either way.
- Backlog items with an `until:` time that wake the banto: no current case needs a timed backlog wake; a timed step can
  be a held queue item.

## Unverified

- Whether the Stop input of the SDK banto has `last_assistant_message`; without it the check reads the transcript.
- The exact form the banto writes the heading in (a markdown heading, bold text or a plain line are all matched).
