# Test sandboxes live outside the repository

Date: 2026-12-01. PR: #?

## Context

`common::Sandbox` and the prepared directories of `common::template` were made under `CARGO_TARGET_TMPDIR`, which is
`target/tmp` inside the repository. git run inside a test (by `bnt` or by the test itself) walks up from the sandbox and
finds the outer clone. It then reads that clone's refs and config. A local clone whose `refs/remotes/origin/HEAD` still
named a branch that no longer exists on origin made a lifecycle test fail only on that machine; CI has a fresh clone
and passed.

## Decision

- One function, `common::test_tmp()`, gives the base of every throwaway folder of the tests: a folder in the system
  temp folder (`std::env::temp_dir()`, canonicalized once so macOS `/var` and `/private/var` paths compare equal),
  named `bnt-test-<hash of the target dir>`. It is the same for all runs of one checkout, so templates are reused within
  a run and their key-based cleanup still removes old keys; two checkouts do not share it.
- `Sandbox::new` and `template` use it. A sandbox is still removed on drop.
- A test checks that `git rev-parse --git-dir` fails in a fresh sandbox.
- `docs/contributing/testing.md` says where the sandbox lives.

## Options not chosen

- Keep the sandboxes in `target/tmp` and set `GIT_CEILING_DIRECTORIES` on every test command: every command builder
  (also the ones a test makes by hand) would have to remember it, and a missed one finds the outer clone again.
- A new folder per run (for example by `NEXTEST_RUN_ID`): old runs' templates would never be removed.

## Unverified

- Systems whose temp folder is itself inside a git repository; then the test above fails and says so.
