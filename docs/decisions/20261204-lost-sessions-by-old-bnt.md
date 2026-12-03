# Recover banto sessions that an older bnt overwrote

Date: 2026-12-04. PR: #50

## Context

`docs/decisions/20261203-heal-term-sessions.md` says under Unverified: sessions that a 1.9 `bnt` overwrote in
`terms.session_id` before a 1.10 `bnt` opened the ledger are lost, and `bnt-stats --cache` does not count them. We read
the 1.9 code (the parent of the commit that added `term_sessions`) for other places that hold a session id together
with its terminal, role and job:

- `context::bind_session` (lead, worker, reviewer terminals) and its `bind` event: the event has the terminal, the
  source and the pid, but no session id.
- `context::rebind_banto_session` (`banto-rebind` event) and `context::register_banto` (`banto-register` event): the
  events have the terminal, but no session id.
- `apprledger::user_prompt` and `apprledger::ask_answer`: `user-prompt` and `ask-answer` events with `session`, written
  only when that session is the banto's current one (`banto_ledger`); job NULL, the time in `events.at`.
- `convs` (`sdk.rs`): one row per Agent SDK session, keyed by `session_id`, never overwritten; `--cache` already reads
  every row.
- `mcpcheck` (`mcp-check` event) and `asks.session`: a session id with a job, but no terminal.
- The Claude Code conversation logs: the session id and the work folder, but no terminal, role or job.

## Decision

- The 1.10 step of `MINOR_STEPS` in `src/ledger.rs` also copies in the banto's sessions from the `user-prompt` and
  `ask-answer` events (`INSERT OR IGNORE`, safe to run again, no schema bump). The terminal is the `term` of the last
  `banto-register` event before the session's first event: only `register_banto` names the banto's terminal, and it
  writes that event in the same transaction. Role `banto`, job NULL, the time first seen is the first event's time.
- The terminal sessions of a lead, worker or reviewer have no source with the session id and the terminal, so they stay
  lost. `docs/reference/commands.md` says which sessions `--cache` does not count and that the owner can avoid it by
  updating every running `bnt` together.

## Options not chosen

- Match conversation logs to terminals by their work folder or by time windows around `bind` events: a guess; two
  sessions of one worktree (a restart, a child agent) cannot be told apart.
- Use the `mcp-check` event or `asks.session` for leads: they have the job but not the terminal, and cover only some
  sessions.
- Docs only, with no recovery: the banto's events give every field without a guess, so the banto's lost sessions can be
  counted.

## Unverified

- A banto session with no user prompt and no button answer (only system notices) has no event, so it stays lost.
- The step runs only while a current `terms.session_id` has no `term_sessions` row. If an older `bnt` overwrote a banto
  session and later put back one that already has a row, the step does not run, and the overwritten one stays lost.
- The time first seen of a recovered row is the first user prompt or answer, not the real start of the session.
