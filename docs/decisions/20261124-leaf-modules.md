# Leaf modules: dependencies, words and typed errors

Date: 2026-11-24. PR: none (stage 1 of the staged build, committed to main)

## Context

Stage 1 adds the leaf modules (names, error, env, limits, timefmt, sha, sys, guard, brief, briefcheck, langcheck) to
banto. They need the first dependencies, and they fix the words that every later stage uses: the names in
`src/names.rs` and the table in `docs/contributing/i18n-glossary.md`.

## Decision

- Dependencies: `libc` (C calls std does not wrap: getpwuid_r, localtime_r, sysconf, kill), `rusqlite` with `bundled`
  (the ledger; stage 1 uses its error type), `serde_json` (JSON). `deny.toml` allows MIT plus the two licenses their
  trees need: Zlib (foldhash) and Unicode-3.0 (unicode-ident).
- Words: the glossary is the source. A job is stored in table `jobs` with column `job` and JSON key `job`; the message
  kind is `request`. Modules and files use the glossary words (`message.rs`, `messageview.rs`, `workers.rs`,
  `workercmd.rs`, `decisions.rs`, `tests/worker.rs`, `tests/message.rs`).
- No aliases: `bnt` does not read a Japanese report template mark or the body marks `宣言:` and `決めた:`, and has no
  `help never-ask` or `stats` subcommand. Japanese input words that a lead may type stay as `*_JA` constants.
- Types: an exit code is `error::Code` and a reason word is `error::Reason` (enums; `Fail::reason` replaces
  `reason::of_fail`). The `BANTO_*` switches and numbers, the state root and the config place are read in `env.rs`
  (`Env::banto_flag`, `Env::banto_num`, `Env::config_place` returning `ConfigPlace`). The local time functions are named
  `local_full`, `local_minute`, `local_compact`.

## Options not chosen

- Name the table `requests` and the JSON key `req`: a word of the "Do not use" rows would be in every query and output.
- Name the message kind something else (for example `ask`): `ask` is already a subcommand, and once jobs are jobs,
  `request` has one meaning.
- Keep the exit codes as `u8` constants and the reasons as `&str`: any number or string would compile.

## Unverified

- The later stages that call these modules (stage 2 and on) are not here yet; they call the names above
  (`Code::Guard`, `Reason::NoMessage`, `Env::config_place`, `timefmt::local_full`, `brief::format_fix()`).
