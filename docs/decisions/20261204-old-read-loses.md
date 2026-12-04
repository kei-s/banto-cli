# An old hc read does not overwrite a newer status

Date: 2026-12-04. PR: #61

## Context

`terms.status` and `terms.status_at` hold a terminal's state as bnt last copied it from hc. A lead's wait
(`wait::peer_now`), next (`guide::worker_peers`), a delivery (`deliver::deliver_inner`) and the watcher
(`hook.rs` mirror) each read hc and store the answer with `deliver::store_status`, whose write
(`context::set_status`, `StatusWrite::Changed`) wrote whenever the word differed. It did not look at when the answer
was asked for.

The test `two_lead_waits_begun_before_worker_is_gone_tell_it_once` failed about 4 times in 80 runs. A trace showed the
cause: wait A asked hc and got working; meanwhile wait B stored gone and told the stop with that time; then A stored its
old working over gone, and its next round stored gone again with a new `status_at`. The stop-told note matches the stop
by that time (`wait::stop_unseen`), so A found no note and told the same end a second time.

## Decision

- The time a read is asked for is a type, `context::AskedAt`, taken right before `hc get` (in the watcher: when the
  event line is read). `deliver::store_status` takes it. `StatusWrite::Changed(AskedAt)` writes the ask time as
  `status_at`, and only when the word changes and the row has no `status_at` or one older than the ask (a tie keeps
  the stored one). So the row always holds the ask time of its value (or the time of a later `Always` or `OfJob`
  write), and a read never overwrites one asked for after it, in whichever order the two are stored. The check is in
  the same `UPDATE`, so nothing waits longer.
- `StatusWrite::Always` (an SDK conversation's state, the relaunch) and `StatusWrite::OfJob` write as before; their
  time now travels in the variant (`Always(now)`, `OfJob(job, now)`), so `set_status` has no time argument that
  `Changed` would ignore.
- `status_at` of a copied hc state is now up to the hc limit (1 second) earlier than before. Its readers still fit:
  `wait::worker_stopped_since` (bnt wait and next: the idle threshold, minutes, and the stop's name, which every
  reader takes from the same row), `alarm::agent_blocked` and `alarm::banto_down` (thresholds of minutes),
  `mcpcheck::lead_session` (reads the transcript from that time: one second more), and the JSON of show and status.
- Test-only holds (only with `BANTO_DEV=1`): `BANTO_DEV_WAIT_ASK_HOLD` stops a wait before it asks hc, and
  `BANTO_DEV_WAIT_READ_HOLD` stops it between `hc get` and the store and marks `<file>.stored` after the store.
  `tests/worker.rs` checks both orders: `old_hc_read_does_not_overwrite_newer_gone` (the old read is stored after the
  newer gone) and `newer_hc_read_stored_after_older_one_still_wins` (the old read is stored first, then the newer
  gone); in each the end is told once.
- `spec/Mail.qnt` models reads stored later (`ReadAsk`, `ReadAskNew`, `ReadStore`, `ReadStoreNew`, const `READS`):
  `MailBase` checks the ask-time compare with the inductive invariant; the broken variants `MailWriteTimeCompare` (the
  write-time compare) and `MailOldReadWins` (the old read always wins) break `NoReturnForOldStop`.

## Options not chosen

- Compare the stored write time with the ask (the first version of this change): an old read stored first got a later
  `status_at` than the ask of a newer read, so the newer read lost, the stop was told with the old read's time, and
  the next read stored it again with a new time; two gone notices in the reverse order (`MailWriteTimeCompare`).
- A new column for the ask time (keep `status_at` as the write time): it changes the ledger's shape (a migration),
  which needs the owner's decision, and the ask time alone already orders the reads.
- Treat gone as final in the `Changed` write: narrower, but an old read could still move the time of an idle or done
  stop, which gives a new stop time too.
- Hold a lock across `hc get` and the store: a slow hc (up to 1 second per get) would make every other reader wait.

## Unverified

- An hc event line carries no time of its own; the watcher uses the time it read the line. An event that sat in the
  pipe while another reader asked and stored a newer state can still overwrite it, as before.
- Two writers in different processes compare wall-clock times; a clock step back between two asks could let an old
  read win or a new one lose (the next read stores it).
