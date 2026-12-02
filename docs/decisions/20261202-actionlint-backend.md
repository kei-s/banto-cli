# The workflow check uses jactionlint

Date: 2026-12-02. PR: #11

## Context

`mise.toml` asked for the short name `actionlint`. mise deprecated that registry entry on 2026-10-05
(jdx/mise #13960, commit 5b57299abf): the entry now says "jactionlint is an actively maintained fork of actionlint with
upstream fixes merged. Run `mise use jactionlint` instead." The entry still works and still resolves to
`aqua:rhysd/actionlint`; it only gained the notice. The reason given in the PR is that upstream (rhysd/actionlint) is
not active: its last release is 1.7.12 (2026-03-30) and users ask for a status in rhysd/actionlint #719.

`docs/decisions/20261201-stage-32-ci-mise-lockfile.md` named the `jactionlint` fork that mise suggests as "a change of a
dependency, for a separate change". This is that change.

What was compared (2026-12-02, mise 2026.11.4 on macOS arm64):

- `jactionlint` (jdx/jactionlint, MIT, by the maintainer of mise): created 2026-10-05, a release about every week (2.7.0
  on 2026-11-28, the latest). Version 2 adds security and policy rules, and `run`, `update` and `--fix`. The command is
  `jactionlint`. Version 2.7.0 on the workflows of this repository found 9 problems: `missing-timeout` 6,
  `concurrency-limits` 2, `excessive-permissions` 1.
- `aqua:rhysd/actionlint` and `github:rhysd/actionlint`: the upstream 1.7.12 binary; both pass on the workflows.

## Decision

- The owner chose jactionlint: upstream has had no release since 2026-03 and no active maintainer (rhysd/actionlint
  #719), while jactionlint is maintained by the maintainer of mise, is MIT, has frequent releases, and is what mise
  suggests in place of the deprecated entry (jdx/mise #13960).
- `mise.toml` pins `jactionlint = "2.7.0"` through the registry entry `jactionlint` (its backends are
  `packslip:github.com/jdx/jactionlint`, `aqua:jdx/jactionlint` and `github:jdx/jactionlint`; mise 2026.11.4 used the
  first) and no longer installs `aqua:rhysd/actionlint`. The `lint` task runs `jactionlint` with no arguments: it checks the
  workflows and `actions.lock`. Only the check runs; `--fix`, `update` and `run` are not used, so it never rewrites files
  or actions. The online checks are off by default and stay off.
- `AGENTS.md` (the `mise run lint` row) and `scripts/test-changed.map` say jactionlint.
- The 9 findings are fixed in the workflows; nothing is excluded. Timeouts come from the successful runs of the
  workflows on GitHub (read with `gh run list` and `gh run view`, up to 20 runs each), with a wide margin:
  - `ci.yml` job `ci`: `timeout-minutes: 30` (runs took 7 to 13 minutes; a cache miss installs every tool again).
  - `spec.yml` job `models`: 15 (up to about 2 minutes); the `verify` matrix: 40 (the slowest job took up to 10 and a
    half minutes, and quint verify varies from run to run); the `spec` gate: 5 (seconds).
  - `actions-lock.yml` job `verify`: 5 (under 20 seconds).
  - `release.yml` job `release`: 30 (about 4 minutes, with no tool cache).
  - `spec.yml` and `actions-lock.yml` get `concurrency` with a group per ref and `cancel-in-progress: true`: they run
    only on pull requests, so a new push cancels the older run of the same pull request.
  - `release.yml` sets `permissions: {}` at the workflow level and `contents: write` on the `release` job, which
    creates the release.
- `release.yml` is written by hand: `dist-workspace.toml` has no `ci` key, so dist never writes or checks it, and the
  edit needs no dist setting (`dist plan` passes).
- No `uses:` line changed, so `actions.lock` is unchanged.

## Options not chosen

- `aqua:rhysd/actionlint` (the previous version of this PR): the same upstream binary as the short name, with the
  release checksum and attestation checked. Not chosen because upstream is inactive; a needed fix (for example a new
  runner label) would only land in the fork.
- `github:rhysd/actionlint`: the same upstream binary, checked only against the GitHub digest, and the same inactive
  upstream.
- Exclude the new rules with `.github/jactionlint.yaml`: each finding had a fix that is right for these workflows, so
  no exclusion was needed.

## Unverified

- CI (mise 2026.12.0, pinned in the workflows) was not run from here; the install and check were tested with mise
  2026.11.4 on macOS arm64.
- The timeouts and the concurrency groups take effect only on GitHub; they were checked only by jactionlint. A spec run
  that is much slower than the recorded ones (for example a slow runner) could still reach the 40 minutes of `verify`.
- Future jactionlint releases may add rules that fail the workflows; the version is pinned, so that shows up only when
  the pin is raised.
