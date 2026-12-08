# Test temp folders are removed, also those of gone checkouts

Date: 2026-12-08. PR: #119

## Context

Running the tests left folders in the system temp folder. Each banto job runs the tests in a new worktree with its own
target dir, so the base of `common::test_tmp()` (`bnt-test-<hash of the target dir>`,
`20261201-test-sandbox-outside-repo.md`) was never reused or removed after the worktree was gone: hundreds of bases,
about 9 GiB on one machine. The install roots (`bnt-release-test-*`, `bnt-self-install-test-*`) were made right in the
temp folder, so a killed test left them there. Some unit tests in `src/` removed their folder only at the end of the
test body, so a failed test left it, and the slot queue tests removed theirs before a seat's drop wrote into it again,
so every run left one `bnt-slotq-*`.

## Decision

- `test_tmp()` writes the target dir that owns the base into `<base>/owner` (written and renamed, so it is never read
  half-written). The first call in each test process then removes every folder in the temp folder named
  `bnt-test-<16 hex digits>` whose `owner` file names a path that does not exist, with all inside (also what a test
  killed by a timeout left there, since Drop did not run). A base with no `owner` file, a base whose owner exists, and
  any other `bnt-` folder are never touched.
- The first call in each test process also removes the folders in its own base whose test process is gone: the names
  `bnt-test-<pid>-…` (sandboxes) and `bnt-<name>-test-<pid>-…` (install roots) carry the pid of the test process, and a
  folder whose pid is not alive is removed. This covers a killed test and a process a test left behind that writes into
  its sandbox after the drop (a full run left about 20 such sandboxes). A reused pid only keeps a folder longer.
- `InstallRoot` (tests/common/install.rs) is made under `test_tmp()`, so the same cleanup covers it.
- The unit tests in `src/` take their folders from `testdir::TestDir` (`src/testdir.rs`, built only with `cfg(test)`):
  `bnt-<tag>-<pid>-<n>` in the temp folder, removed on drop, so also when the test panics. A test declares it before
  anything that writes into it, so it drops last.
- `docs/contributing/testing.md` says where the test folders live and how they are removed.

## Options not chosen

- A folder per run (for example by `NEXTEST_RUN_ID`): old templates would never be removed
  (`20261201-test-sandbox-outside-repo.md`).
- Removing bases by age: a long-lived checkout that has not run the tests for a while would lose its templates, and a
  base that is in use but old could be removed under a running test.
- The `tempfile` crate for the unit tests: one more dependency for what a ten-line guard does.
- Moving the unit-test folders under a per-checkout base: `CARGO_TARGET_TMPDIR` is only set for integration tests.

## Unverified

- A unit test killed by a timeout still leaves its `bnt-<tag>-*` folder; nothing removes it later.
- The sandboxes of the last tests of a run that a left-behind process wrote into after the drop stay in the base until
  the next run of the same checkout. Why those processes outlive their test is out of this change.
- The fake SDK host socket (`bnt-sdk-*.sock`) stays right in the temp folder (the socket path limit); it is removed on
  drop. The `bnt-sdk-*` folders of `mise run sdk-test` (sdk-host/testlib) are out of this change.
