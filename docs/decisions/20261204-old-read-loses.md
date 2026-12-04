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
  event line is read). `deliver::store_status` takes it, and `StatusWrite::Changed(AskedAt)` writes only when the row has
  no `status_at` or one older than the ask: a status written after the ask wins over the older read (a tie keeps the
  stored one). The check is in the same `UPDATE`, so nothing waits longer.
- `StatusWrite::Always` (an SDK conversation's state, the relaunch) and `StatusWrite::OfJob` stay as they are: they
  write the newest state.
- A test-only hold `BANTO_DEV_WAIT_READ_HOLD` (`names::DEV_WAIT_READ_HOLD`, only with `BANTO_DEV=1`) stops a wait
  between its `hc get` and the store, and marks `<file>.stored` after the store. `tests/worker.rs`
  `old_hc_read_does_not_overwrite_newer_gone` stores gone from a second wait meanwhile and checks that the status and
  its time stay, and that the end is told once.
- `spec/Mail.qnt` models a read stored later (`ReadAsk`, `ReadStore`, const `READS`): `MailBase` checks the fixed store
  with the inductive invariant, and the broken variant `MailOldReadWins` lets the old read win and breaks
  `NoReturnForOldStop`.

## Options not chosen

- Treat gone as final in the `Changed` write: narrower, but an old read could still move the time of an idle or done
  stop, which gives a new stop time too.
- Store the ask time as `status_at`: the time a state began would then depend on which reader was slow.
- Hold a lock across `hc get` and the store: a slow hc (up to 1 second per get) would make every other reader wait.

## Unverified

- An hc event line carries no time of its own; the watcher uses the time it read the line. An event that sat in the
  pipe while another reader stored a newer state can still overwrite it, as before.
- Two writers in different processes compare wall-clock times; a clock step back between an ask and another
  process's store could let an old read win or a new one lose (the next read stores it).
