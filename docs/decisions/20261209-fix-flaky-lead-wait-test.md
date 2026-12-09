# An hc get answer is stored with hc's time of the state

Date: 2026-12-09. PR: #<n>

## Context

The test `two_lead_waits_begun_before_worker_is_gone_tell_it_once` (tests/worker.rs) failed now and then under load,
and passed when run again. It passed 200 times in a row alone and in 4 whole runs of the test suite, so the failure was
found by reading the code and then made to happen on purpose.

`terms.status_at` names a stop: a lead's wait tells a stop once, and the stop-told note keeps that time
(`wait::stop_unseen`). Since docs/decisions/20261204-two-lead-waits-tell-gone-once.md, a copy of hc's state from `hc get`
(`wait::peer_now`, `guide::worker_peers`, `deliver::deliver_inner`) was stored with the time taken right before the call
(`context::AskedAt::now`), and only over a stored status with an older time. That orders two reads only when their hc
calls do not overlap. When they overlap, the read asked later can carry the older state:

1. wait B takes its ask time tB and starts `hc get`; it is slow (load) and has not read hc yet
2. wait A takes its ask time tA > tB, and its `hc get` answers working
3. the worker ends; B's `hc get` now answers gone. B stores gone with tB and judges the stop with time tB
4. A stores working with tA: tA is newer than tB, so the old working overwrites gone
5. A's next round reads gone and stores it with a new time; no note has that time, so A tells the same stop again

Both waits then tell the stop and the ledger has two stop-told notes. A test that held B inside its `hc get` (a fake
hc that waits for a file before it reads the state) made this happen every time: both waits returned
"Got: terminal t1 ended or is gone", and the ledger had 2 notes.

## Decision

- `hc::get_state` reads like `hc::get_peer` and also gives the time to store: hc's own time of the state
  (`finished_ms` of an ended terminal, `status_ms` of a live one; `hc::known_at`, as the events lines already use since
  docs/decisions/20261204-watcher-old-line-keeps-newer-status.md), else the time taken right before the call (no time
  from hc, or `not_found`). `Peer::Dead` keeps the ask time, as on an events line (hc's word may be old there).
- `wait::peer_now`, `guide::worker_peers` and `deliver::deliver_inner` store with that time. A read of an older state
  then never overwrites a newer one, whatever the order of the asks and the stores. The store itself
  (`context::set_status`, `StatusWrite::Changed`) does not change. Nothing waits longer.
- `status_at` of a state read by `hc get` is now when hc says the state began, not when bnt asked. That is what
  status_at already meant ("when the state last changed") and what the watcher stores.
- The fake hc of the tests (tests/common/fake-hc.sh) gives `finished_ms` and `status_ms` from the time its status
  file was written (it gave `finished_ms` 1 before). The new test
  `later_ask_answered_with_older_state_does_not_overwrite_gone` asks after the end and gets the state from before it
  (the old status file, put back with its time): the old answer does not overwrite gone, and the stop is told once.
  It fails before this change (the ledger goes back to working).
- `spec/Mail.qnt`: `READS = "state"` is the code; `ReadAskEarly` is a read asked before another one but answered after
  the stop. The former code is the broken variant `MailAskTimeCompare` (`READS = "ask"`), which breaks
  `NoReturnForOldStop`.

## Options not chosen

- Keep the ask time but take it after `hc get` returns: a slow answer of the old state still gets the later time.
- One lock per terminal around ask, `hc get` and store, so that reads never overlap: other waits, next and delivery
  would wait for each other's `hc get` (up to 1 second each).
- Never overwrite gone with a copy of hc's state: a terminal registered again (`context::register_term`) may be read as
  not found before `hc run` makes it, and would then stay gone.
- Fix only the test (for example hold the waits so that their reads cannot overlap): the fault is in bnt, and real
  waits, next and deliveries overlap the same way.

## Unverified

- That the real hc (0.1.23) gives `status_ms` and `finished_ms` in `hc get --json` as in its events lines. When it
  does not, the store falls back to the ask time, as before this change.
- Reads that fall back to the ask time (hc gives no time) can still be ordered wrong when their calls overlap, as
  before this change.
- That this was the failure seen in the integration verify: its output was not kept. The failure made on purpose
  ends the same way (both waits tell the stop, two notes).
