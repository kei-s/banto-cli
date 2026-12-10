# start --from-queue stops at jobs that may have done the item

Date: 2026-12-10. PR: #<n>

## Context

In a triage of the predecessor tool's queue and backlog, 188 of 316 items were already done, or their premise was
gone, when someone looked. A queued item waits while other jobs run, and one of them often does the same work (the
same backlog item, a follow-up that names it). `bnt start --from-queue <ID>` started such an item without a word, so
a stale job ran again.

## Decision

- One plain function decides it: `queue::done_since` (`src/queue.rs`) takes a `DoneTarget` (project, queued time,
  queue ID, backlog IDs, text, jobs to skip) and returns the jobs of the same project that ended with done, success
  at or after the queued time, newest first. `queue::queue_target` builds the target of an unstarted queue item. The
  backlog side can build its own target and call the same function.
- A job is a strong match when:
  - it closed a backlog item (`backlog.closed_by`), or the queue item it started is or was linked to one (`closes_q`,
    events op=`backlog-link`), and this item is or was linked to the same item or names it as `B<n>` in its text;
  - its theme or a request text names this item as `q<ID>`;
  - this item's text names the job's name or its PR `#<n>`.
- The jobs in the item's `after:` hold (a `q<ID>` there is the job it started) are never a match: they are waited for
  on purpose.
- Other jobs of the project ended with success since then are weak matches (at most `DONE_SINCE_WEAK_MAX`, 3).
- `bnt start --from-queue <ID>` with a strong match does not start (exit 12, `Code::Gate`: a stop condition, like the
  running limit). It prints each strong match (job, title, why) and the weak ones as info lines, and the fix gives the
  two ways on: `bnt queue cancel <ID> --reason '...'`, or `bnt start --from-queue <ID> --checked`.
- `--checked` starts it anyway and writes one event (ev=queue, op=`checked`, data `{id, jobs}`). No ledger schema
  change; no new wake or timer.
- `bnt queue list` and `bnt queue next` add `done-since-queued=<jobs>` to an item with strong matches, and next then
  gives the two ways on as its `Next:` line. `queue list --json` items gain `done_since_queued` (a list of job names;
  `JSON_VERSION` does not change).
- The `bnt help queue` text (`src/guide.rs`) says this in step 4. `share/docs/` does not change.
- Spec-unchanged: the check reads the ledger at start, list and next; it changes no wake, delivery, wait or job state,
  so `spec/Wake.qnt` (mapped to `src/queue.rs` and `src/backlog.rs`) still describes the code.

## Options not chosen

- Skip stale items in `queue next` and the watcher: that changes wakes (the model) and hides an item the banto should
  decide on.
- Compare the texts of the item and the job (word overlap): it guesses; the matches above come from IDs and names that
  were written down.
- Cancel stale items by themselves: a strong match can still be wrong (a job that did only part of it); the banto
  decides.

## Unverified

- Whether the three weak matches are enough for the banto to notice a job that did the work without naming it.
- Items queued before this change have no `q<ID>` in the jobs that did them; only backlog links and names in the item's
  text find those.
