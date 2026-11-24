# Scenario tests with a config of their own, run by mise run ci

Date: 2026-11-24. PR: none (stage 8 of the staged build, committed to main)

## Context

The scenario tests (`tests/e2e`, seven scenarios) play every role of one job from start to finish. They need a config
to run with. A copy of a personal config, with a `doctor` warning when the personal config differs from it
(`[dev] e2e_config`), does not belong in this repository, and there is no CI job to run the scenarios.

## Decision

- The scenarios run with `tests/e2e/config.toml`, which has only the keys they need: `[ask] remove = ["pr-create"]`
  (the scenarios create the PR without a question to the banto). Every other setting is the default. The name is
  `config.toml` because the file is written as the config (`~/.config/banto/config.toml` of the throwaway HOME);
  `example` would mix it up with `share/config.example.toml`, the template for users.
- The test repository is `~/src/github.com/example/app` and the project is `app`.
- There is no `[dev] e2e_config` or doctor warning: with no copy of a personal config, there is nothing to compare.
  A config that still has a `[dev]` table gets the usual unknown key report.
- The scenarios have no fake mise and set no `verify_full` (tests/sync.rs and tests/worker.rs cover `verify_full`).
- `mise run test-e2e` runs the scenarios (`cargo nextest run --features e2e --test e2e`), and `mise run ci` runs
  `test-e2e`: there is no CI yet, so `mise run ci` before a commit is the only place that would run them, and they
  take about 8 seconds. `ci` runs it after the other tasks, not beside `test`: a build with the feature writes
  `target/debug/bnt` again, and a parallel `test` then failed to start the binary (seen once: `NotFound`, and six
  scenarios failed the same way). `lint-rust` runs clippy with `--features e2e` so it checks them too.
- `test-changed` maps `tests/e2e/*` to no test: it does not turn on the feature; `lint-rust` still checks a changed
  scenario file.

## Options not chosen

- Keep the copy of the personal config with personal values replaced: the scenarios do not need its other keys, and a
  copy invites copying the personal file again.
- Leave `test-e2e` out of `ci` for a CI job: there is no CI, so nothing would run the scenarios.
- Drop the feature and make the scenarios a plain test binary: `mise run test` and `test-changed` would run them on
  every change for little gain over `ci`.

## Unverified

- The scenarios on Linux (they ran on macOS only).
