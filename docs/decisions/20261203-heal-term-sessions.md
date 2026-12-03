# Copy in sessions that an older bnt wrote into a 1.10 ledger

Date: 2026-12-03. PR: (this PR)

## Context

`docs/decisions/20261202-ledger-session-history.md` says under Unverified: an older `bnt` (1.9) that writes a session
into a 1.10 ledger does not add it to `term_sessions`, and the step does not run again (the table exists). Such a
session is not counted by `bnt-stats --cache`. Two versions do run side by side (an installed older `bnt` in a running
terminal while a newer one is installed), so this happens.

## Decision

- The 1.10 step of `MINOR_STEPS` in `src/ledger.rs` is done only when `term_sessions` exists and every non-NULL
  `terms.session_id` has its row in `term_sessions`. Otherwise it runs again on the next open (`Ledger::open` checks
  the steps every time), the same pattern as the 1.9 step, whose `done` checks the data.
- The step's SQL is safe to run again: `CREATE TABLE IF NOT EXISTS` and `INSERT OR IGNORE` of the current sessions.
  The time first seen of a copied row is `coalesce(status_at, 0)`, as for the first copy.
- The step does not change the recorded schema version; it is only raised, never lowered. No new table, column or schema bump.

## Options not chosen

- A check in `bnt doctor` only: it reports the missing rows but does not add them, and the owner must run it.
- Call `record_session` on every read of `terms.session_id`: many readers, and a write on a read path, to fix a state
  that one check at open already finds.
- A schema bump (1.11) that copies the rows once: an older `bnt` can keep writing after it, so a one-time step does not
  close the gap; the data check does.

## Unverified

- Sessions that a 1.9 `bnt` overwrote before a 1.10 `bnt` opened the ledger again are still lost: only the current
  `terms.session_id` can be copied in.
- The time first seen of a healed row is the terminal's last status time (or 0), not the real start of the session.
