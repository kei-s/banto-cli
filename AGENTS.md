# banto-cli (bnt)

banto-cli is a single Rust binary, `bnt`: the ledger and command line for running many coding agents on top of Claude Code (a banto talks with the owner; leads, workers and reviewers do the jobs). This repository is built in stages from an empty tree.

This file is the source of truth for how to work in this repository, for people and for agents. `CLAUDE.md` only imports it. Keep it short (under 200 lines); put details in `docs/` and link them.

## Commands

Tools are pinned in `mise.toml`. Run `mise trust && mise install` once.

| task | what it runs |
|---|---|
| `mise run fmt` | `cargo fmt` |
| `mise run lint-rust` | `cargo fmt --check` and `cargo clippy --all-targets --features e2e -- -D warnings` |
| `mise run lint-sh` | `shellcheck` on `scripts/`, `tests/common/` and the sdk-host entry scripts, a check for `$name` right before a non-ASCII character, `scripts/test-changed --check-map`, and that no `package-lock.json` is tracked in `sdk-host/` |
| `mise run lint-guide` | `scripts/check-guide-decision.sh` and `scripts/check-spec-map.sh` (PR CI only), `check-spec-jobs.sh` (the jobs of `spec.yml` run every line of `spec/expect.txt` once), `check-guide-reasons.sh` and `check-layers.sh` against the baselines in `docs/contributing/` (and no `agent::claude` outside `src/agent/`) |
| `mise run lint` | `lint-rust`, `lint-sh`, `lint-guide`, `typos` (spelling; coined words in `_typos.toml`), `scripts/check-banned-words.sh` (no banned words in tracked files or paths) and `jactionlint` (the workflows) |
| `mise run test` | `cargo nextest run` (settings in `.config/nextest.toml`) |
| `mise run test-e2e` | `cargo nextest run --features e2e --test e2e`: the scenario tests in `tests/e2e/` |
| `mise run spec` | the Quint models in `spec/`: `quint typecheck`, `quint test` and a short `quint run` of each (no Java; a file with no `<file>Base` module is only typechecked), and that `spec/joblife-table.itf.json` is what `nextOf` gives (`scripts/joblife-table` rewrites it) |
| `mise run spec-changed [<base>]` | `scripts/spec-changed`: only the Quint models the change touches (`spec/map.txt`, changed `spec/` files and the files that import them): the steps of `spec` for each, then `spec-verify` of them; a change to the spec tooling runs `spec` for every model; skipped on GitHub (`spec.yml` checks every model); `--list` prints the choice |
| `mise run spec-verify` | `scripts/spec-verify`: `quint verify` of every instance in `spec/expect.txt` (the inductive invariants, every reachable state, the broken variants); uses Java and downloads Apalache once |
| `mise run sdk-test` | `scripts/sdk-deps` (node_modules), `node --test` and `tsc --noEmit` in `sdk-host/` (the TypeScript Agent SDK host) |
| `mise run scan` | `scripts/scan`: gitleaks, trufflehog, personal-data patterns, noreply emails (`--emails`: only the noreply emails) |
| `mise run deny` | `cargo deny check` (licenses, advisories, sources; `deny.toml`) |
| `mise run ci` | `lint`, `test`, `sdk-test`, `spec-changed`, `scan` and `deny`, then `test-e2e`; run it before every commit |
| `mise run test-changed [<base>]` | `scripts/test-changed`: only the tests and checks that touch the change, from `scripts/test-changed.map` (`docs/contributing/testing.md`), and `scripts/scan --emails` on every run |
| `mise run release-check` | `dist build` (the release archive and shell installer, `dist-workspace.toml`), then `scripts/release-smoke`: the installer and `bnt self install` in a throwaway HOME (needs the network for npm) |
| `mise run install` | `scripts/install.sh`: installs `bnt` into `$HOME` (`bnt help install`); not part of development |

- Build: `cargo build`. One test file: `cargo test --test <name>`.
- Before you open a PR, `mise run ci` passes locally.
- Installing `bnt` for daily use (`mise run install`) is not part of development and never runs from tests; tests run the install scripts only with a throwaway HOME.

## Branches, commits and pull requests

- Work on a branch, never on `main`. Name it `<type>/<short-topic>` in kebab case (`fix/wait-timeout`). Branches that `bnt` itself makes for its jobs have no prefix: the integration branch is `<theme>` (or `--branch`) and a task branch is `<theme>--<task>` (the separator is a constant in `src/names.rs`).
- Commit messages follow Conventional Commits: `<type>: <summary>` in the imperative, at most 72 characters (`feat`, `fix`, `refactor`, `docs`, `test`, `ci`, `chore`; `!` or a `BREAKING CHANGE:` footer for breaking changes). The body says why.
- Commit with your GitHub noreply address, not a personal email.
- One topic per PR. The title is written like a commit summary. The body has: what and why, how you checked it (commands and their result), the decision record if you added one, and what is unverified.
- `main` only takes changes through PRs whose CI passes.
- GitHub Actions are pinned in `.github/workflows/actions.lock` (`gh actions-lock`), and CI checks the lockfile is current. When you change a workflow, update the lockfile in the same PR.

## Code

- Deterministic first: when a procedure would break if an agent forgot a step, make it a `bnt` command, a hook or a check instead of prose. A judgment left to an agent gets its inputs from one `bnt` output and answers in a fixed form (an option number, a status line), not free text.
- Names (the binary, the state directories, environment variable prefix, labels, branch prefix) live as constants in `src/names.rs` and are not hard-coded elsewhere (exceptions: `Cargo.toml`, and `CARGO_BIN_EXE_bnt` in tests).
- Keep dependencies few. When you add one, write the reason in `Cargo.toml` and in a decision record.
- A log that several processes append to is written one line per `write` call.
- Personal values come from the user's config file and environment variables (environment > config > default), never from the shipped docs or code.
- Follow the Rust API Guidelines for naming (`snake_case` functions and modules, `UpperCamelCase` types, `SCREAMING_SNAKE_CASE` constants).

## Principles

These shape every change. The rules in Code and Tests are their concrete form.

- **Laziness protocol.** Make the smallest change that solves the problem. Decide a thing in one place (a constant in `src/names.rs`, one function) and pass the result; do not repeat the choice.
- **Subtract before you add.** Delete dead code, unused dependencies and stale comments first, then build on the smaller base. Do not add validators, options or guards that no current caller needs.
- **Prove it works.** Check the real result: run `bnt`, read the ledger row, read the diff. "It compiles", a cached output or your own summary is not proof. Script a check you will need again.
- **Test behavior, not implementation.** Drive the code through what users see: `bnt` output, exit code, values read back from the ledger, and what a fake tool received. A test must fail when that behavior breaks and keep passing when only the internals change.
- **Boundary discipline.** Parse command-line arguments, config, environment variables, JSON and ledger rows once, where they enter, into typed values. Inside the crate, trust those types and do not check them again. Keep decisions in plain functions that the command handlers call.
- **Type-system discipline.** Make wrong states impossible to write: an enum instead of a set of bools or a role string, a newtype when two `String`s mean different things, `match` over every variant without a catch-all `_`.
- **Encode lessons in structure.** When the same review comment comes up twice, turn it into a clippy lint in `[lints]`, a type, a test or a `mise run lint` check, then drop the prose. See "Deterministic first" in Code.
- **Fix root causes.** Reproduce the fault first, then fix the first place where the code did the wrong thing, and every place with the same fault. Do not hide it with a retry, a default value or a swallowed error unless that state is legitimate.
- **Model every interaction.** Each exchange between roles (messages, delivery, waits, wakes, the job state, approvals, handoff, slots) has a Quint model in `spec/`, mapped to its code in `spec/map.txt`. A PR that changes a mapped file changes its model too, and the checks of its models pass: `mise run test-changed` and `mise run ci` run `spec-changed` (the models the change touches), and `spec.yml` on GitHub runs the whole `mise run spec` and `mise run spec-verify` (run them by hand only when you need every model); if the model really does not change, the PR body says why on a `Spec-unchanged:` line. Each property has a broken variant in `spec/expect.txt` that must break it.
- **Do not add waiting.** A change to an interaction must not make agents wait longer: compare `scripts/latency` before and after, and keep the bounds of the models (`age <= K`). Raising a K is a decision record.

Based on the pstack principles (https://github.com/cursor/plugins, pstack/skills/principle-*/SKILL.md), MIT, Copyright (c) 2026 Lauren Tan.

## Tests

- Add a test only when it fails if you put the change back. Write the expected value by hand. Test one layer. Do not test wording, constants, times or counts.
- Every command a test runs starts from `Command::env_clear()` and gets only the variables it needs.
- Tests use a throwaway HOME and state root. Never open the real state, config or installed files of `bnt` while developing; a development build refuses the real state root.
- External tools (terminal host, `gh`, `claude`) are fakes passed in by environment variables. Never send anything to a real terminal or service from a test.
- Fix the time zone in tests and write expected times in it.
- Git repositories made by tests set `user.name` and `user.email` locally.
- Do not wait with a fixed sleep: wait for a signal file or a ready mark. Do not add artificial load to check flakiness.
- A test that starts a long-running process puts it in its own process group, stops it on exit, and checks nothing is left. Never use `pkill` or `killall`.

Details: `docs/contributing/testing.md`.

## Docs

- Everything in this repository is in English: code, comments, docs, commit messages, PRs and issues. Write simple English; many readers are not native speakers.
- Words: use the glossary in `docs/contributing/i18n-glossary.md`: it gives each word's form in code, stored values, ledger tables and columns, JSON keys, screen text and file names. Write `bnt`, banto, lead, worker, reviewer, autopilot, judge, job, message(s), decision, ledger, digest. Do not write the words of the "Do not use" rows of the glossary: foreman, herder, dog, vet, conductor, mail, or the Japanese role names. Where such a word must stay (a Japanese form that a lead may type), keep it in a constant and say why next to it.

## Decision records

- A decision that changes behavior, a dependency or a rule gets one file in `docs/decisions/`, named `YYYYMMDD-<short-topic>.md`. One PR adds at most one new file and does not edit shared lines, so parallel PRs do not conflict.
- There is no hand-written index. The list is the directory (sorted by date); if an index is needed, generate it.
- Form:

  ```
  # <short title>

  Date: YYYY-MM-DD. PR: #<n>

  ## Context
  ## Decision
  ## Options not chosen
  ## Unverified
  ```

- To change a decision, add a new file and add one line `Superseded by <file>` at the top of the old one. Do not rewrite old records.
- Small choices go in the PR body instead.
- A PR that adds lines to `share/docs/` adds a decision record with a `### Guide changes` heading under Decision: which guide gets what, and why it cannot be a command, a hook or a check (`scripts/check-guide-decision.sh` checks it in PR CI).

## Secrets and personal data

- Never commit secrets, tokens or keys, and never print them in logs or test output.
- Do not write personal data anywhere in the repository, commits, PRs or CI logs: real names, emails, home directory paths, machine or host names, network names, or copies of a real ledger or real messages. Use example values such as `$HOME/.local/state/bnt` or `/home/user`.
- Shipped docs and example config hold no personal values.
