# actionlint comes from upstream through the aqua backend

Date: 2026-12-02. PR: #?

## Context

`mise.toml` asked for the short name `actionlint`. mise deprecated that registry entry on 2026-10-05
(jdx/mise #13960, commit 5b57299abf): the entry now says "jactionlint is an actively maintained fork of actionlint with
upstream fixes merged. Run `mise use jactionlint` instead." The entry still works and still resolves to its first
backend, `aqua:rhysd/actionlint`; it only gained the notice. The reason given in the PR is that upstream
(rhysd/actionlint) is not active: its last release is 1.7.12 (2026-03-30) and users ask for a status in rhysd/actionlint
#719.

`docs/decisions/20261201-stage-32-ci-mise-lockfile.md` named the `jactionlint` fork that mise suggests as "a change of a
dependency, for a separate change". This is that change.

What was compared (2026-12-02, mise 2026.11.4 on macOS arm64):

- `jactionlint` (jdx/jactionlint, MIT, by the maintainer of mise): a new project (created 2026-10-05), a release about
  every week (2.7.0 on 2026-11-28). Version 2 is a larger tool: security and policy rules, `run` and `update` commands.
  The command is `jactionlint`, not `actionlint`. Version 2.7.0 on the workflows of this repository exits 1 with 9 new
  findings (`missing-timeout` 6, `concurrency-limits` 2, `excessive-permissions` 1).
- `aqua:rhysd/actionlint`: the upstream release archive, checked against the release checksum file and, for 1.7.11 and
  later, the GitHub artifact attestation of the upstream release workflow (aqua registry
  `pkgs/rhysd/actionlint/registry.yaml`). This is the same backend the short name used.
- `github:rhysd/actionlint`: the same upstream archive, checked against the digest GitHub gives for the asset.

Both upstream options install 1.7.12 and pass on the workflows of this repository.

## Decision

- `mise.toml` asks for `"aqua:rhysd/actionlint" = "1.7.12"`: the same upstream binary and the same backend as before,
  named directly so that it does not depend on the deprecated registry entry.
- The command stays `actionlint`, so the `lint` task, `AGENTS.md` and `scripts/test-changed.map` do not change.
- No workflow changes.

## Options not chosen

- `jactionlint`: a different maintainer and a much larger tool than this repository needs. Its new rules fail the
  current workflows, so the switch would also need workflow changes or a config file; that is a policy choice, not a
  backend switch. Worth looking at again if upstream stays inactive and a needed fix (for example a new runner label)
  only lands in the fork.
- `github:rhysd/actionlint`: the same binary, but it checks only the GitHub digest; aqua also checks the release
  checksum file and the attestation, and it is the backend the short name already used, so nothing else changes.
- Keep the short name `actionlint`: it works today, but mise warns and the entry may be removed later.

## Unverified

- CI (mise 2026.12.0, pinned in the workflows) was not run from here; the install was tested only with mise 2026.11.4
  on macOS arm64. The aqua backend and its checks are the same that CI already used through the short name, so no
  change is expected.
- That mise checks the attestation of the aqua entry in this setup: the install passed, but which checks ran was not
  traced.
- How long upstream stays without releases; the bundled data of popular actions in 1.7.12 is from March 2026.
