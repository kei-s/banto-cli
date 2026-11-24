# Core modules: dependencies, leaf gaps and the words they keep

Date: 2026-11-24. PR: none (stage 2 of the staged build, committed to main)

## Context

Stage 2 adds the core to banto in one commit: the 47 modules that use each other (ledger, message, flow, guide,
pretool, sdk and the rest), configview, reach, `src/ext/` and `src/hook/`. They need two more dependencies, and their
callers did not fit two parts of the stage 1 leaf interfaces.

## Decision

- Dependencies: `serde` with `derive` (typed JSON rows: decisions, asks, gh output) and `toml` with only `std` and
  `parse` (the personal config is hand-written TOML with comments; no serializer is needed). Both are MIT OR
  Apache-2.0, so `deny.toml` needs no new license.
- `error::Code` gets `Passed(u8)`: `bnt slot` passes on the exit status of the command it ran, which can be any number.
  `Code::from_exit` maps a number that `bnt` uses itself back to its own variant, so the reason word stays the same
  (an exit 5 of the command still reads as `guard`).
- `error::Reason` gets `AnswerLimit` (`answer-limit`, exit 5 of `post rework`); `names::REASON_ANSWER_LIMIT` is gone,
  since the enum owns the reason words.
- The callers of the leaf use `Env::config_place`, `banto_flag` and `banto_num`; `config::locate`, `parse_bool` and
  `env_num` are removed, and `config::CONFIG_NONE` is `names::CONFIG_NONE`.
- The built-in approval core table (`delegate::CORE_PATHS`) lists only banto-cli. `delegate::repo_id` tells that repo
  by the `[package] name` of the root Cargo.toml, else by the folder name.
- In the pre-tool hook, the type for "the lead or the banto" is `Leader` (`find_leader`): `Lead` means one role.
- Japanese forms that a lead or the banto may type stay readable as `*_JA` constants (decision headings and fields,
  next candidate fields, the readers heading, handoff headings, finish routes and results); the English forms take the
  plain names. Nothing reads the placeholder `（未記入）`, the body mark `決めた(後で可):` or Japanese last lines of
  summarized reports, since `bnt` never writes them. The glossary lists both.
- Removed because nothing calls them: `lifecycle::sql_closed`, `lifecycle::sql_not_done`, `message::mark_code`,
  `sdk::WHY_STALE_RELAUNCH` (the SDK host writes that value; Rust never reads it).

## Options not chosen

- Keep `Fail::code` a plain `u8`: any number would compile again, which stage 1 removed on purpose.
- Drop every Japanese reader now: that changes what input is accepted, which this stage does not do (types and tests
  change in stage 6c).

## Unverified

- Nothing writes the events `message-code` any more; `message::code_of` still reads them. Whether to drop that read is
  left to stage 6c.
