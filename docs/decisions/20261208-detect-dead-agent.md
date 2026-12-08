# Notice a role whose agent died in a live terminal

Date: 2026-12-08. PR: #<n>

## Context

bnt starts every role with `hc run --keep`. After a machine restart hc keeps each kept terminal and puts a new login
shell in it: hc says `state=live` and keeps the last `status` word it had (`working`, or none). A killed claude runs no
Stop hook. bnt decided "the agent is there" only from hc's state and status words, so:

- `bnt land`, `bnt wait` and `bnt next` (`wait::worker_stopped_since`) never saw a dead worker or reviewer: `working`
  is "not stopped", and no status is "stopped only after a Stop hook". A lead's land waited its full limit, again and
  again.
- `bnt worker <task>` printed "Already awake" for the shell (`hc::is_live` is "not gone").
- Delivery found no input box and deferred, so the stale notice to the banto waited 30 minutes instead of 5.
- No alarm looked at a role's agent on the terminal surface.

hc does tell what runs in the terminal: `foreground` in `hc get --json` (`pid`, `name`; claude names its process by
its version, a shell shows `zsh`), and a `foreground` line in `hc events`. The ledger has the claude pid bound at
SessionStart (meta `term_pid:<term>`, `context::bind_session`).

## Decision

- `hc::Peer::Dead`: the terminal is live but the role's agent is not running in it. `hc::peer_of_terminal` takes the
  agent pid from the ledger and returns `Dead` only when both agree (`hc::agent_dead`): hc's `foreground.pid` is not
  that pid, and that pid is not alive (`sys::pid_alive`, as `sdk::gone_hosts` uses). A reused pid or a child in front
  of a live agent is never read as dead. No agent pid (never bound) is not dead; the start check
  (`workers::wait_started`) handles that. `hc::get_peer` takes the agent pid too; the callers that only ask whether
  the terminal exists (`is_live`, `presence`, `gone_among`, the stray and cleanup checks) pass none.
- `terms.status` gets the word `dead` (`context::TermStatus::Dead`); the column is text, so the schema does not change.
- The wait (`wait::peer_now`): a state pushed by its `hc events` stream is trusted only while the agent pid lives;
  when that pid is dead it asks `hc get` (one `kill(pid, 0)` per round, no new loop). `worker_stopped_since` takes
  `Dead` as stopped now, like `Gone`, so land and wait return `Came::Stopped` without the idle wait, and `bnt next`
  shows the worker down (`WorkerStop::Dead`) with the relaunch hand.
- The events stream (`hc::parse_event_line`) no longer drops the `foreground` line: it gives a `TermState` with the
  pid in front and no status word. `hc::TermState::seen` turns a line into a state with the agent pid: `Dead` at the
  time the line was read (the program in front is current; the kept status word may be old), else hc's word. The
  watcher stores it (`hook.rs` mirror), so a dead lead is noticed with no wait running.
- Delivery treats `Dead` as gone: nothing is sent into the shell, and the attempt is recorded as gone, so the stale
  notice uses `GONE_STALE_MINUTES`.
- `bnt worker <task>` on a dead worker removes the terminal (`hc kill`, `hc rm`) and launches again in the same
  worktree; `bnt reviewer <task>` does the same for a dead reviewer.
- A new alarm `agent-dead` (`names::ALARM_AGENT_DEAD`, `alarm::agent_dead`): a lead of a job that is not done, or a
  worker or reviewer that owes a report (`wait::unreported_workers`), whose `terms.status` is `dead`. It wakes the
  banto like the other waking alarms (`alarm::WAKE_KINDS`), with the hand `bnt reopen <job>` or the lead's
  `bnt worker <task>` / `bnt reviewer <task> --again`. It reads only the ledger, as every alarm does.
- `spec/Mail.qnt` gets `PartyDie` (the agent dies quietly, hc keeps its word); `WaitReturnsOnStop` with its bound must
  still hold, and the broken variant `MailQuietDeathUnseen` (the wait trusts hc's word only) breaks it.
  `spec/Wake.qnt` names agent-dead among the kinds its one abstract alarm stands for.
- Resuming the saved claude session (`claude --resume`) is not part of this change; a relaunch starts fresh, as before.

## Options not chosen

- Read the screen (`hc::presence`, a shell prompt without the input box) in the wait: one more hc call per round and a
  guess from text; the pid and `foreground` are facts.
- Trust `foreground.name` (claude's version vs a shell name): the name differs by agent kind and version; the pid in
  the ledger is the role's own agent.
- Dead when only the pid is not alive: a wrong or stale `term_pid` would kill a live worker at relaunch. Requiring
  `foreground` to differ too keeps a false dead out.
- A separate poll for dead agents: it would add waiting and load; the wait's existing round and the watcher's events
  stream already see it.

## Unverified

- The exact data of the real hc `foreground` events line (taken as `{name, pid, argv}` from hc 0.1.23's own tests in
  this repository) and whether the snapshot items carry `foreground` like `hc get`. If the snapshot has none, a lead
  that died while no watcher ran is noticed only when its `foreground` changes, or when a delivery or another reader
  asks `hc get`.
- Whether `foreground.pid` of a live claude is always claude's own pid while a tool runs; the pid test keeps a live
  agent from being read as dead either way.
