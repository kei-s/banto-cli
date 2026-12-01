# The workflows download the Rust evaluator of quint with the job's token

Date: 2026-12-01. PR: none (stage 29 of the staged build, committed to main)

## Context

The first run of `ci.yml` on `macos-15` failed in `mise run spec`: every test of `quint test --main=ApprovalBase`
printed `Fetching Rust evaluator v0.8.0...` and failed with

```
error: [QNT516] Release v0.8.0 not found: Error: Failed to fetch from GitHub:
```

What quint 0.34.0 does (its npm package, `dist/src/rust/binaryManager.js`, `config.js` and `cliCommands.js`):

- `quint test` and `quint run` use the Rust evaluator by default (`--backend`, default `rust`). Before each run of the
  evaluator, quint looks for `${QUINT_HOME}/rust-evaluator-<version>/quint_evaluator` (`QUINT_HOME`, default
  `~/.quint`; mise.toml sets it). `<version>` is the constant `QUINT_EVALUATOR_VERSION`, `v0.8.0` in 0.34.0.
- If the file is not there, quint asks the GitHub REST API for the release
  (`https://api.github.com/repos/quint-co/quint/releases/tags/evaluator/v0.8.0`) and downloads the asset through the
  API too. Its requests send only `User-Agent` and `Accept`: no token is read from the environment.
- A response that is not OK and not 404 becomes `Release <version> not found: Error: Failed to fetch from GitHub:
  <statusText>`; the status code is dropped from the message, and the status text was empty in the run.
- The tests of a file run one after another (a `for ... await` loop), each asking again while the file is missing. The
  eight lines in the run are eight requests in turn, all refused, not eight requests at the same time.

The `spec` job of `spec.yml`, on `ubuntu-24.04` at the same minute, fetched the same release on its first try. A
development machine has the evaluator in `QUINT_HOME` already and never fetches.

Cause, as far as the log shows: the API refused the requests of the macOS runner made without a token. The REST API
allows 60 requests an hour to requests without a token, counted per address, and the address of a GitHub-hosted
runner is shared with other jobs. The status code is not in the log, so "rate limit" (403 or 429) is the likely
reason, not a seen one.

## Decision

- `scripts/quint-evaluator` puts the evaluator into `QUINT_HOME` before quint needs it: it reads
  `QUINT_EVALUATOR_VERSION` from the installed quint (so a new quint brings its own version with no edit here),
  returns at once if the file is there, else downloads the asset of this platform with
  `gh release download evaluator/<version> --repo quint-co/quint` and moves the file into place. `gh` sends
  `GH_TOKEN`, so the request counts against the token's limit (1,000 an hour for the `GITHUB_TOKEN` of a repository),
  not the shared one of the address.
- `ci.yml` runs it as a step before `mise run ci`, and `spec.yml` before `mise run spec` (after the restore of its
  cache, so with a cache hit it does nothing). The step, and only the step, gets `GH_TOKEN: ${{ github.token }}`.
  The workflows have `permissions: contents: read`, and a pull request from a fork gets a read-only token, so the
  token can read public releases and nothing more.
- `mise run spec` and the local checks do not change: on a development machine the evaluator is there, and no step
  of `mise run ci` runs the new script.
- No new action and no new dependency: `gh` is on the GitHub-hosted macOS and ubuntu images, and `actions.lock` does
  not change.

## Options not chosen

- `GITHUB_TOKEN` in the environment of `mise run ci`: quint 0.34.0 does not read it, so the requests would still go
  without a token.
- Fetch the evaluator once by running one `quint test` before the rest: the one request still goes without a token
  and can be refused the same way.
- `actions/cache` of `QUINT_HOME` in `ci.yml` as in `spec.yml`: it helps only after a first download succeeded, and a
  cache is dropped after 7 days without use, so a first download without a token would still happen.
- `--backend=typescript` for `quint test` and `quint run`: no download at all, but it changes the engine of the local
  check of every commit, away from quint's default, to work around a CI problem.
- A newer quint: may read a token or ship the evaluator, but the version is not raised in this stage.

## Unverified

- That the requests were refused for the rate limit: quint drops the status code, and the response was not logged.
- That the step works on the runners: checked locally (the script downloads `v0.8.0` for `aarch64-apple-darwin` into
  an empty `QUINT_HOME`, and `quint test` with that `QUINT_HOME` passes without fetching), and with actionlint. The
  Linux asset name and `gh` on the runner images come from the release's asset list and the image docs, not from a run.
