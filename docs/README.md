# docs

The docs are in four kinds: a tutorial to learn by doing, how-to guides for one task each, reference to look things
up, and explanation of why it works this way. How to use each command is in `bnt help`; these docs do not repeat it.

## Tutorial

| file | what it holds |
|---|---|
| [tutorial/first-job.md](tutorial/first-job.md) | start the banto, give it one small job, answer its question, read the result |

## How-to

| file | what it holds |
|---|---|
| [how-to/install.md](how-to/install.md) | what you need first, the first install, the personal config, what an install changes |
| [how-to/update-and-rollback.md](how-to/update-and-rollback.md) | install a newer release or from source, go back to an earlier version or ledger |
| [how-to/approve.md](how-to/approve.md) | answer a question, give an approval, be asked less |
| [how-to/codex.md](how-to/codex.md) | run leads, workers and reviewers on the Codex CLI: login, the plugin, the hook trust, doctor |

## Reference

| file | what it holds |
|---|---|
| `bnt help` | every command, and the steps of each phase (`bnt help <phase>`) |
| [reference/config.md](reference/config.md) | where the personal config is read from, and where its keys are described |
| [reference/repo-file.md](reference/repo-file.md) | `bnt.toml` of a repository: its check, its exceptions, and which version of it counts |
| [reference/machine-codes.md](reference/machine-codes.md) | the codes that programs read: exit codes, reason words, alarm kinds, the status stream |
| [reference/commands.md](reference/commands.md) | where each `bnt` command lives in `src/`, install and rollback, the repository checks |

## Explanation

| file | what it holds |
|---|---|
| [explanation/overview.md](explanation/overview.md) | what banto is, the roles, the words, the flow of one job |
| [decisions/](decisions/) | decision records, one file per decision (`YYYYMMDD-<topic>.md`) |

## For contributors

The rules for working in this repository are in [AGENTS.md](../AGENTS.md); how to send a change is in
[CONTRIBUTING.md](../CONTRIBUTING.md).

| file | what it holds |
|---|---|
| [contributing/testing.md](contributing/testing.md) | how the tests work: the sandbox, the fake tools, waiting, the test marks |
| [contributing/shell.md](contributing/shell.md) | the rules for shell scripts and the reasons for the shell checks |
| [contributing/release.md](contributing/release.md) | how to make a release: the checks, the tag, the release workflow |
| [contributing/i18n-glossary.md](contributing/i18n-glossary.md) | the words of banto and their form in code, the ledger, JSON, screen text and file names |
| `contributing/guide-reasons-baseline.txt`, `contributing/layers-baseline.txt` | the baselines of two `mise run lint` checks (not for reading) |

`tests/docs.rs` checks that the code names (a module and an item, such as `names::BIN`), paths and `bnt` commands
written in these files (all folders but `decisions/`), the README, `AGENTS.md` and the guides in `share/docs/` still
exist (`docs/contributing/testing.md`).
