# The workflows run on GitHub-hosted runners, only while the repository is public

Date: 2026-12-01. PR: none (stage 26 of the staged build, committed to main)

## Context

All four workflows (`ci.yml`, `spec.yml`, `actions-lock.yml`, `release.yml`) ran on a self-hosted runner on the
owner's machine (docs/decisions/20261125-release-with-dist.md, 20261126-quint-spec.md, 20261130-stage-21.md). That
runner was never registered, and the repository is about to become public. A public repository should not offer a
self-hosted runner to the workflows of pull requests, and the standard GitHub-hosted runners are free for public
repositories. For a private repository they are billed by the minute, macOS at a higher rate than Linux.

This record replaces the runner part of the three records above; the rest of them stays.

## Decision

### Runner of each job

`bnt` is built and tested only for macOS (`aarch64-apple-darwin`, the one target of `dist-workspace.toml`). A job that
builds or runs `bnt` runs on macOS; the others run on ubuntu, where a minute costs less and the queue is shorter.

| workflow | job | runner | why |
|---|---|---|---|
| `ci.yml` | `ci` | `macos-15` | `mise run ci` builds and tests `bnt` (clippy, nextest, test-e2e) and runs `scripts/scan` and `scripts/sdk-deps`, written for macOS first |
| `spec.yml` | `spec` | `ubuntu-24.04` | quint (node), Java and the scripts only; no step builds `bnt`. `scripts/check-spec-map.sh` and `scripts/spec-verify` already say they run with ubuntu's `sh` (dash) |
| `actions-lock.yml` | `verify` | `ubuntu-24.04` | `gh actions-lock --verify` only reads GitHub; the ubuntu image has `gh` |
| `release.yml` | `release` | `macos-15` | `dist build` makes the `aarch64-apple-darwin` archive and `scripts/release-smoke` runs it |

- `macos-15` is the arm64 (Apple silicon, M1) macOS 15 image of the standard runners; `macos-15-intel` is the x64 one.
  `ubuntu-24.04` is x64. Both names carry a version, not `-latest`, so an image change is a change in this repository.
  Source: "Supported runners and hardware resources",
  https://docs.github.com/en/actions/reference/runners/github-hosted-runners
- `ci` stays one job. Splitting lint, sdk-test, spec and scan off to ubuntu would build the Rust code twice (clippy
  on ubuntu, the tests on macOS) and still need macOS for most of the time. The job name `ci` is unchanged, so the
  check that the protection of main requires stays `ci`.
- `.github/actionlint.yaml` is removed: it only declared the label of the old runner, and actionlint knows the
  GitHub-hosted labels.

### Only while the repository is public

Every job has

```yaml
if: ${{ !github.event.repository.private }}
```

- `github.event` is the full webhook payload of the event that started the run (the `github` context,
  https://docs.github.com/en/actions/reference/workflows-and-actions/contexts). The `repository` object of the
  `push` and `pull_request` payloads has the boolean `private`
  (https://docs.github.com/en/webhooks/webhook-events-and-payloads). In a private repository the expression is
  `false`, so the job is skipped and takes no runner; in a public one it is `true`, so the job runs with no change to
  the workflows.
- `jobs.<job_id>.if` is checked before the job is sent to a runner; a skipped job reports success
  (https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/control-jobs-with-conditions).
  While the repository is private, a required check `ci` is therefore skipped and does not hold back a merge.
- Billing: standard GitHub-hosted runners are free for public repositories; private repositories use the included
  minutes, then pay (https://docs.github.com/en/billing/concepts/product-billing/github-actions).

### What the old runner needed

- Removed: the `XDG_CACHE_HOME=${RUNNER_TEMP}/cache` step of `ci.yml`. It kept QUINT_HOME and the node_modules cache of
  `scripts/sdk-deps` out of the runner user's home on a machine that kept it between jobs. A GitHub-hosted runner is
  a new machine for every job, so the defaults under `~/Library/Caches` are thrown away with it.
- Kept: the same step in `spec.yml`. On ubuntu the default of QUINT_HOME would be `~/Library/Caches/banto-cli/quint`
  (mise.toml), and the step gives the `actions/cache` path a fixed place.
- Removed: `XDG_DATA_HOME` of the `gh actions-lock` step. It kept the extension out of the runner user's data folder.
- Kept: the `user.email` given through `GIT_CONFIG_*` in `ci.yml`. A GitHub-hosted runner has no `user.email` either,
  and `scripts/scan` checks it.
- `scripts/scan` no longer lets the runner labels and settings appear only under `.github/`: there is no personal
  runner label left. The check for runner words (`self-hosted`, the runner key) is removed, and the machine name check
  now covers `.github/` too.

### Caches

- `jdx/mise-action` with `cache: true` in `ci.yml` and `spec.yml`: a new runner would otherwise download every tool of
  mise.toml (Rust, Java, node, quint, the scanners) on each run. Its key has the platform and the hashes of mise.toml
  and `install_args`, so the macOS `ci` and the ubuntu `spec` do not share one. It needs no new action.
- `release.yml` keeps `cache: false`: the release takes its tools from their sources, not from a cache that other
  runs wrote.
- The quint folder (Apalache and the evaluator) stays in `actions/cache` in `spec.yml`, as before. `ci.yml` runs
  `mise run spec`, which needs only the evaluator, and does not cache it.
- No cache for `target/` (a Rust cache action) and for the node_modules of `scripts/sdk-deps`: each would add an
  action to `actions.lock` for a gain not measured yet, and `npm install` of sdk-host is small. Add one when the run
  times show it is needed.
- `actions.lock` does not change: no action is added.

## Options not chosen

- Keep the self-hosted runner: the owner's machine would run the workflows of pull requests from anyone once the
  repository is public, and the runner has to be registered and kept up.
- Larger runners (more CPUs and memory, arm64 Linux sizes): billed by the minute even for public repositories, and
  need a team or enterprise plan.
- `ci` on ubuntu: `bnt` is built only for macOS, so the tests would test a target that is not shipped.
- `if: github.repository == '<owner>/<repo>'` or a repository variable: the first runs in a private repository too;
  the second needs a setting changed by hand when the repository becomes public.

## Unverified

- No workflow has run on a GitHub-hosted runner: nothing was pushed, and the repository is private, so every job is
  skipped. What was checked: actionlint, and `mise run ci` locally on macOS.
- On ubuntu: the Linux builds of the tools in `spec.yml` (`node 26.13.1`, `java temurin-21.0.13+9.0.LTS`, quint
  0.34.0 from npm) were not installed; mise names Linux builds for them, but this was not run. `scripts/spec-verify`
  with `JVM_ARGS=-Xmx2g` was not run on the ubuntu image (16 GB memory).
- On `macos-15` (3 CPUs, 7 GB memory): `CARGO_BUILD_JOBS` of mise.toml becomes 1 there (floor(7 / 4)), so the build
  is slower than on a bigger machine. How long `mise run ci` takes there, and whether the tests that start processes
  behave the same, is not measured.
- That the `ci` check shows as skipped (and passes) in the protection of main while the repository is private comes
  from the docs only.
- The mise-action cache key and its restore on a new runner come from its `action.yml` (v5.2.8), not from a run.
