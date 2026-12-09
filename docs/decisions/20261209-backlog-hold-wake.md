# A backlog item can wait for a job or a date, and the banto is woken once when the wait is over

Date: 2026-12-09. PR: #<n>

## Context

A backlog item that should be looked at after a date or after a job ("after 2026-12-09", "once job X is done") had
that wait only in its reason text. Nothing read the text, so nobody was woken when the date came or the job finished;
the item stayed until the banto happened to read `bnt backlog list`. The queue already has the same kind of wait
(`bnt queue hold <ID> --reason 'after:… until:…'`, docs/decisions/20261204-queue-hold-after-check-until.md) and the
watcher notices its release at its next read.

## Decision

- `bnt backlog hold <B> --reason '<after:…> <until:…> text'` and `bnt backlog unhold <B>` for open items (banto and
  lead, like `backlog add`). The reason is parsed once at the command by the queue's parser (`queue::parse_hold`,
  `queue::hold_reason`, which calls `resolve_after`): an after: name that matches no job or queue item or two or more,
  an after: list that ends with `,`, or an until: time that cannot be read is exit 2 and nothing is written. A reason
  with neither after: nor until: is refused too: a backlog hold only exists to wait.
- Hold and unhold are written only in events (ev=backlog, op `backlog-hold` | `backlog-unhold`); the last one
  decides. The backlog table and SCHEMA do not change; a held item stays new or kept, and open.
- The conditions are checked with the queue's `HoldCheck` (`queue::check_spec`). When every after: job has finished
  (done, success) and the until: time has come, the release is written once per hold in events
  (ev=`backlog-hold-released`, data `{id, hold}` where hold is the seq of the hold event), inside a write transaction
  that looks again (`backlog::record_released`), so two readers never write it twice. A new hold after a release is a
  new hold (its own seq) and is released and woken for again.
- The wake: `wake::due` writes the releases (`backlog::note_released`, next to `queue::note_released`) and gives
  `WakeReason::Backlog` for released holds not woken for, with each item's ID, title and hold and the next step
  (`bnt backlog list`, then `bnt queue add --closes <B>` or `bnt backlog drop`). The terminal watcher gives it only
  while the banto is not an SDK conversation; the SDK tick gives it after the alarm. The mark is one event
  (ev=`backlog-hold-woken`, `{id, hold}`) per item, written when the wake was given, as for the other reasons.
- An unhold is allowed until the release is written; after an unhold the hold is gone, so there is no release and no
  wake. A hold is refused (exit 7) while an unreleased hold is on the item.
- `bnt backlog list` shows `hold=<reason> (<state>)` for a hold still in effect (the missing after: names, the until:
  time); `--json` adds `hold_reason`, `hold_effective` and `hold_note` per item. A released hold reads as not held.
- No new timer or loop: the release is noticed at the watcher's next read (its timed re-read too) and at the SDK
  tick, as the queue's until: hold is.
- `spec/Wake.qnt` models it (BHold, BUnhold, BRelease, the "backlog" reason): at most one wake per hold, and never
  before the release or after an unhold, with two broken variants. `spec/map.txt` maps `src/backlog.rs` to it.

### Guide changes

- `share/docs/banto.md` (the next-steps line): when a backlog item waits for a date or a job, put the wait on it with
  `bnt backlog hold <B> --reason 'until:… / after:…'`, not only in the reason text, and on the wake see
  `backlog list` and queue it with `queue add --closes <B>` or drop it.
- Why not only a command, hook or check: whether an item waits for a date or a job is the banto's judgment of what the
  user said, and the reason text is free words (a date in it may be a note, not a wait). The wake itself is a command
  (the watcher and the tick); the guide only tells the banto to put the hold.

## Options not chosen

- Read dates out of the reason text of every item: free text is not a condition; a wrong read would wake for notes.
- A new column or table for the hold: the queue keeps its hold in events with no SCHEMA change, and so can the
  backlog; one parser and one check serve both.
- A meta key for the wake mark (like the queue's `watch_queue_woken`): the queue remembers one pair, but several
  backlog holds can be released at once, and an events row per hold keeps the mark next to the release.

## Unverified

- The wake comes at the watcher's next read after the time; with no event from hc that is its timed re-read. No extra
  timer was added, so the delay is that interval.
- The SDK tick path is tested with one item; several items released at once are given in one input (not tested).
