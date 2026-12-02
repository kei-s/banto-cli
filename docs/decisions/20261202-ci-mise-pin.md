# CI pins mise to 2026.12.0, and the spec jobs install only their tools

Date: 2026-12-02. PR: (this PR)

## Context

CI runs failed in `mise install` with a sha256 mismatch on tools such as cargo-deny, cargo-dist and actionlint, and
the actual sha256 was different each time. The cause: github.com sometimes answers a release download with a cached
302 whose signed link has expired. `release-assets.githubusercontent.com` then answers with status `618 jwt:expired`
and a small HTML page (431 bytes). mise 2026.11.16 and older take that status as success, keep the page as the file,
and then fail its checksum. mise 2026.12.0 retries a status outside 100-599 like a 5xx (jdx/mise #16283) and prints
the real error (jdx/mise #16290).

In `spec.yml` every one of the mismatches on Linux happened while `mise exec` installed, on its own, the tools of
`mise.toml` that the spec jobs do not use (rust, cargo-dist, cargo-deny and others). In `models` the failure came from
`sh scripts/quint-evaluator`. In `verify` it was hidden: the step ran
`echo "version=$(mise exec -- quint --version)"`, the failure inside `$(...)` was lost, and the cache key of Apalache
became `quint--Linux-X64`.

## Decision

- Every `jdx/mise-action` step in `ci.yml`, `spec.yml` and `release.yml` sets the input `version: 2026.12.0`. The
  `uses:` lines do not change, so `.github/workflows/actions.lock` does not change.
- The `models` and `verify` jobs of `spec.yml` set `MISE_AUTO_INSTALL: "0"`, so `mise exec` and `mise run` there use
  only the tools of `install_args` (node, java, quint) and do not download the others. What these jobs run
  (`scripts/check-spec-map.sh`, `scripts/quint-evaluator`, the `spec` task, `scripts/spec-verify`) needs only those
  tools and what the ubuntu runner has (sh, git, gh, tar). The `ci` job needs every tool of `mise.toml`, so it does not
  set it.
- The step "the version of quint" in `verify` puts the version into a variable on its own line and checks it is not
  empty, so a failed or empty `quint --version` fails the job.
- The step in `ci.yml` that runs the install once more after a failure
  (`docs/decisions/20261201-stage-32-ci-mise-lockfile.md`) stays as it is.

## Options not chosen

- No pin: mise-action takes the latest mise whose release is old enough (`minimum_release_age`), which picks 2026.12.0
  after 2026-12-02T07:13Z anyway. But nothing then holds that version, and a later release could change the behavior.
- A retry of the whole step in `spec.yml`: the failure is in a later `mise exec`, not in the mise-action step, so a
  retry of that step does not cover it.
- A `mise.lock`: the expected checksum was already right; the downloaded file was wrong.

## Unverified

- That the retry of mise 2026.12.0 recovers from a 618 answer on GitHub-hosted runners: it has not been seen in a
  run yet.
