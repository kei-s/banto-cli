# Typed words for the ledger and the core lints

Date: 2026-11-24. PR: none (stage 6c of the staged build, committed to main)

## Context

Stage 2 moved the core modules without tightening their types and carried 44 `#[expect(clippy::..., reason =
"stage 6c")]` attributes. The core compared the stored words of the ledger (`jobs.state`, `jobs.kind`,
`messages.kind`, `terms.role`, `steps.state`, `asks.state`, `backlog.kind`, `convs.state`) and the PR state of gh as
strings in many places, so a typo or a missing case compiled.

## Decision

- A closed set of stored words is an enum made with `word::word_enum!`: `as_str` and `parse` hold the word table once,
  `FromSql` reads the word where the row enters, and `ToSql`, `Serialize` and `Display` write the same word back. The
  code in between matches on the variants (no catch-all where every variant is known).
- The types: `records::JobState`, `records::JobKind`, `message::MessageKind`, `context::RoleKind` (a role without its
  task), `steps::StepKind`, `steps::StepState`, `ask::AskState`, `backlog::BacklogKind`, `backlog::BacklogState`,
  `sdk::ConvState`. `terms.role` reads into `context::Role` (`Role::from_addr`). The PR state of gh is
  `ext::gh::PrState`, which keeps a word it does not know (`Other`) so that the output is unchanged.
- The stored words, the JSON values and the printed words do not change. A word outside the set in a row is a read
  error of that row (the tables with a CHECK cannot hold one; the others are written only by `bnt`).
- Casts go through `num::count_u32`, `num::count_i64`, `num::saturating_u32`, `Code::from_status`, `try_from` or
  `cast_signed`, so none wraps or truncates silently.
- The one lint expectation left is `clippy::panic` on `hook::dispatch`: the development switch `BANTO_DEV_PANIC`
  panics on purpose to test that a hook that panics still ends with exit 0.

## Options not chosen

- `strum` or another derive crate for the word tables: one small macro covers what is needed without a dependency.
- Newtypes over `String` for the words: they would still accept any word, and a `match` could not be exhaustive.
- Removing `--exclusive` (accepted and ignored): queued items keep their arguments in the ledger (`queue.args`), so an
  item queued with `--exclusive` would stop parsing at `start --from-queue`. It needs its own decision.

## Unverified

- A ledger written by another tool, or edited by hand, with a word outside a set in a table without a CHECK (`steps`,
  `convs`, `terms`) now fails the read of that row instead of passing the word through. No such writer is known.
