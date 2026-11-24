# docs

Start with [overview.md](overview.md), then "Getting started" in the [README](../README.md). The rules for working in
this repository are in [AGENTS.md](../AGENTS.md).

| file | what it holds |
|---|---|
| [overview.md](overview.md) | what banto is, the roles, the words, the flow of one job |
| [commands.md](commands.md) | where each `bnt` command lives in `src/`, install and rollback, the repository checks |
| [testing.md](testing.md) | how the tests work: the sandbox, the fake tools, waiting, the test marks |
| [shell.md](shell.md) | the rules for shell scripts and the reasons for the shell checks |
| [i18n-glossary.md](i18n-glossary.md) | the words of banto and their form in code, the ledger, JSON, screen text and file names |
| [machine-codes.md](machine-codes.md) | the codes that programs read: exit codes, reason words, alarm kinds |
| [decisions/](decisions/) | decision records, one file per decision (`YYYYMMDD-<topic>.md`) |
| [../share/config.example.toml](../share/config.example.toml) | the personal config template: the meaning and default of each key |
| `guide-reasons-baseline.txt`, `layers-baseline.txt` | the baselines of two `mise run lint` checks (not for reading) |

`tests/docs.rs` checks that the code names (a module and an item, such as `names::BIN`), paths and `bnt` commands
written in these files, the README, `AGENTS.md` and the guides in `share/docs/` still exist (docs/testing.md).
