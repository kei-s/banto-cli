# Contributing to banto

Thank you for your interest in banto (the `bnt` command). This file explains
how to report problems, propose changes and send pull requests.

## Before you start

- banto is a young project with one maintainer. Replies can take a few days.
  <!-- TODO: state a reply target if you want one (e.g. "within a week"). -->
- **Security problems:** do not open a public issue. Follow [SECURITY.md](SECURITY.md).
- **Questions and ideas:** <!-- TODO: choose one: GitHub Discussions (needs to be enabled) or a "Question" issue. --> 
- **Large changes** (new subcommands, changes to stored data or to the JSON output):
  open an issue first so we can agree on the direction before you write code.
  Small fixes (typos, clear bugs with a test) can go straight to a pull request.

## Reporting a bug

Use the **Bug report** form when you open a new issue. Please include:

- the output of `bnt --version`
- your OS and version, and the version of Claude Code if it is involved
- the exact command you ran, what you expected, and what happened
- the smallest steps that reproduce it

Remove tokens, file paths and other personal data from logs before you paste them.

## Development setup

The tool versions are pinned in `mise.toml`. Install [mise](https://mise.jdx.dev/), then:

```sh
mise trust && mise install   # Rust toolchain and the other pinned tools
cargo build
```

Pinned in `mise.toml`: Rust 1.99.1 (with rustfmt and clippy), cargo-nextest, gitleaks,
trufflehog, cargo-deny, typos, shellcheck and node (for `sdk-host/`). The minimum supported Rust version is 1.99
(`rust-version` in `Cargo.toml`).

## Checks

Run these before you open a pull request. CI runs the same checks.

| Command | What it does |
|---|---|
| `mise run fmt` | Format the code (`cargo fmt`) |
| `mise run lint-rust` | Check formatting (`cargo fmt --check`) and run `cargo clippy --all-targets -- -D warnings` |
| `mise run lint-sh` | `shellcheck` on the shell scripts, and a check for `$name` right before a non-ASCII character |
| `mise run lint-guide` | The guide changes check (PR CI only), the "Don't" reasons check and the layers check (`scripts/check-*.sh`, baselines in `docs/`) |
| `mise run lint` | `lint-rust`, `lint-sh`, `lint-guide` and the spelling check (`typos`) |
| `mise run test` | Run the tests (`cargo nextest run`) |
| `mise run sdk-test` | Run the tests and the type check of the TypeScript host in `sdk-host/` (`node --test`, `tsc --noEmit`) |
| `mise run scan` | Look for secrets and personal data in the files and the history (`scripts/scan`) |
| `mise run deny` | Check the licenses and advisories of the dependencies (`cargo deny check`) |
| `mise run ci` | Everything above except `fmt` (`lint`, `test`, `sdk-test`, `scan` and `deny`) |

<!-- Keep this table the same as the Commands table in AGENTS.md. -->
One test file: `cargo test --test <name>`.

## Pull requests

1. Fork the repository and create a branch from `main`, named `<type>/<short-topic>`
   in kebab case (for example `fix/wait-timeout`).
2. Keep each pull request to one change. Split unrelated changes.
3. Add or update tests when you change behavior. A test should fail without your change.
4. Update the documentation (`README.md`, `docs/`) when you change commands, flags or output.
5. Run `mise run ci` and make sure it passes.
6. Fill in the pull request template. Link the issue it closes (`Closes #123`).

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/):
`<type>: <summary>` in the imperative, at most 72 characters (`feat`, `fix`, `refactor`,
`docs`, `test`, `ci`, `chore`; `!` or a `BREAKING CHANGE:` footer for breaking changes).
The body says why. Commit with your GitHub noreply address, not a personal email.

## License of contributions

banto is licensed under the MIT license ([LICENSE](LICENSE) or <https://opensource.org/licenses/MIT>).

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you shall be licensed under the MIT license,
without any additional terms or conditions.
