# The screen keeps, drops and holds backlog items

Date: 2026-12-10. PR: #?

## Context

The paddock screen (the `ui` role) shows the backlog and wants buttons that keep, drop, hold and unhold an item. Job
20261209-paddock-backlog-buttons decided (question 1055, decision 1, option A) to let `bnt` allow this first, so the
buttons call `bnt` directly instead of asking the banto.

Before this change, `bnt backlog keep`, `drop` and `close` were the banto's only, and `hold` and `unhold` were the
banto's and the lead's. From the `ui` terminal they were a context refusal (exit 3). `keep`, `drop` and `close` wrote the
fixed actor `banto` to the ledger; `hold` and `unhold` already wrote the role that ran them.

## Decision

- In `cmd_backlog` (`src/backlog.rs`), `keep`, `drop`, `hold` and `unhold` also allow `RoleKind::Ui`.
- `close` stays the banto's. It shares one arm with `drop`, so the arm picks the allowed roles from the target state:
  `dropped` allows banto and ui, `closed` only the banto. Closing says the work is done; that is the banto's judgment,
  not a screen button.
- `add` does not change (banto and lead).
- `keep` and `drop` (and `close`) write the role that ran the command as the actor (`role.kind().as_str()`, as `hold`
  already does), not the fixed `banto`. A drop from the screen reads back as `ui` in `events.actor` and
  `backlog.closed_by`.
- The rule "the ui cannot give approvals (`--approve`, `--wait-ok`)" is not touched: `bnt backlog` has no `--approve`
  and no `--wait-ok`, and `refuse_ui_grants` and `refuse_ui_needs_approval` in `src/context.rs` do not change.
- Spec-unchanged: `spec/Wake.qnt` (mapped to `src/backlog.rs`) models the backlog hold and its release, not which role
  writes the hold; who may run keep, drop, hold and unhold is not in any model.

## Options not chosen

- Let `close` go along with `drop` (one role list for the shared arm): smaller, but it gives the screen a judgment
  (the work is done) that the brief keeps with the banto.
- A new ui-only command for the buttons: it would repeat the same writes under a second name.

## Unverified

- The texts that list what the ui role may run (`ui_only` and the `Role::Ui` comment in `src/context.rs`, the ui line
  in `src/guide.rs`, `src/cli.rs` and `src/cli/misc.rs`) still list only post answer, ask answer, pause, resume and
  reopen. They were out of this change's paths and are left for a follow-up.
