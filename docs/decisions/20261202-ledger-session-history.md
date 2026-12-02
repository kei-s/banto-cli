# Keep every session of a terminal in the ledger

Date: 2026-12-02. PR: (this PR)

## Context

`bnt-stats --cache` counts prompt cache misses per role from the conversation logs of the sessions in the ledger.
A terminal keeps only its current session in `terms.session_id`. When Claude Code starts a new session in the same
terminal (`/clear`, a resume, a restart of a worker), the old value is overwritten, so the misses of earlier sessions
in the period are lost. The owner wants one week of numbers per role, so the earlier sessions must stay.

## Decision

- Ledger 1.10 (a minor step, additive only) adds the table `term_sessions(term, session_id, role, job, at)`, one row
  per (terminal, session_id) a terminal has had, with the role, the job and the time it was first seen. No existing
  table, column or row changes; the major stays 1.
- The step copies each non-NULL `terms.session_id` into the new table, so the current sessions are in the history
  from the start (their time first seen is the terminal's `status_at`, or 0 when it has none). `done` checks the
  table, so running the step twice does nothing.
- One function in `src/context.rs` (`record_session`) writes the row. Every place that puts a new session_id in
  `terms` (the SessionStart binding and rebinding, the banto rebinding and the banto registration) calls it in the
  same transaction. Writing the same session again keeps the first row (`INSERT OR IGNORE`).
- `bnt-stats --cache` reads the terminal sessions from `term_sessions` (all of them) instead of `terms.session_id`.
  The keys of `--json` do not change.

## Options not chosen

- Keep the history in the existing `convs` table: it is keyed by session and owned by the SDK host and the handoff
  (owner pid, socket, state). Adding terminal history rows to it changes what a `convs` row means for its readers.
- A major bump that moves `session_id` out of `terms` into a sessions table: it breaks every reader of
  `terms.session_id` and older `bnt` binaries, and the additive table is enough.
- Record the old session only when it is replaced: every writer would have to read the old value first; recording
  each new session when it is written keeps one rule in one place.

## Unverified

- An older `bnt` (1.9) that writes a session into a 1.10 ledger does not add it to `term_sessions`, and the step does
  not run again (the table exists). Such a session is not counted. This lasts only while two versions run side by side.
- The time first seen of the copied sessions is the last status time of the terminal, not the real start of the
  session.
