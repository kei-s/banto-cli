# banto-cli

`bnt` is a single Rust binary: the ledger and command line for running many coding agents on top of Claude Code.
This repository is being built in stages; commands and install steps come in later commits.

## Status

The command line, the guides it installs (`share/docs`) and the install scripts (`scripts/install.sh`,
`scripts/bnt-install`, `scripts/bnt-rollback`) are in place. To see the commands:

```sh
cargo run -q --bin bnt -- --help
```

## Development

The tools are pinned in `mise.toml`. Run `mise trust && mise install` once, then `mise run ci`
before every commit. See [CONTRIBUTING.md](CONTRIBUTING.md) for the checks.

## License

Licensed under the MIT license ([LICENSE](LICENSE) or <https://opensource.org/licenses/MIT>).

## Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you shall be licensed under the MIT license,
without any additional terms or conditions.

See [CONTRIBUTING.md](CONTRIBUTING.md).
