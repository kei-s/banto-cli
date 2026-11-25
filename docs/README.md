# docs

Start with [overview.md](explanation/overview.md), then "Getting started" in the [README](../README.md). The rules for working in
this repository are in [AGENTS.md](../AGENTS.md).

| file | what it holds |
|---|---|
| [explanation/overview.md](explanation/overview.md) | what banto is, the roles, the words, the flow of one job |
| [reference/commands.md](reference/commands.md) | where each `bnt` command lives in `src/`, install and rollback, the repository checks |
| [contributing/testing.md](contributing/testing.md) | how the tests work: the sandbox, the fake tools, waiting, the test marks |
| [contributing/shell.md](contributing/shell.md) | the rules for shell scripts and the reasons for the shell checks |
| [contributing/i18n-glossary.md](contributing/i18n-glossary.md) | the words of banto and their form in code, the ledger, JSON, screen text and file names |
| [reference/machine-codes.md](reference/machine-codes.md) | the codes that programs read: exit codes, reason words, alarm kinds |
| [decisions/](decisions/) | decision records, one file per decision (`YYYYMMDD-<topic>.md`) |
| [../share/config.example.toml](../share/config.example.toml) | the personal config template: the meaning and default of each key |
| `contributing/guide-reasons-baseline.txt`, `contributing/layers-baseline.txt` | the baselines of two `mise run lint` checks (not for reading) |

`tests/docs.rs` checks that the code names (a module and an item, such as `names::BIN`), paths and `bnt` commands
written in these files, the README, `AGENTS.md` and the guides in `share/docs/` still exist (docs/contributing/testing.md).
