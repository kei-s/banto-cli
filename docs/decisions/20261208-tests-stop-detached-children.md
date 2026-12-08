# Tests stop the detached children of bnt when they end

Date: 2026-12-08. PR: #<n>

## Context

`20261208-clean-up-test-temp-dirs.md` left this open: a full `mise run test` left about 20 sandboxes in the base of
`common::test_tmp()` that a process had written into after the Sandbox's drop. A run with the cleanup of dead test
folders turned off and a log of each drop found 23 such sandboxes, all from tests whose last `bnt` command started a
detached child (`sys::spawn_detached`, its own process group, not waited for):

- `bnt start` and `bnt queue … start` posts the brief to a lead that is working, so `deliver::deliver_posted` hands
  the recheck to `bnt hook redeliver --delay-ms 3000`. The test ends within those 3 seconds; the child opened the
  ledger, the drop removed the folder, and the child then made `root/locks/` again (`deliver-…`, `wait-…`) and called
  the fake hc (`hc-calls.log`). 21 of the 23 (the `start_*` tests in lifecycle and surface, `queue_add_*`,
  `pause_blocks_start_until_resume`, `shared_owner_is_first_declarer`, `sdk_lead_gets_artifact_only_when_asked`), plus
  `queue_cancel_hides_from_list_and_next_and_refuses_start` (`hc-sent.log`).
- `watch_and_tick_wake_for_the_same_reasons`: the watcher started `bnt hook held-pr` (`heldpr::spawn_read`), which
  wrote `root/locks/held-pr` after the drop.

The test did not know these children existed: they leave the caller's process group on purpose, so neither the test's
wait for the `bnt` command nor `Bg`'s kill reaches them.

## Decision

- `sys::spawn_detached`, the one place where `bnt` starts a detached child, takes the `Env` and, when
  `BANTO_CHILD_LOG` (`names::CHILD_LOG`) is set, appends the child's pid to that file (one write per line). The pid is
  also the number of the child's process group (`Detach::Group` and `Detach::Session` both make it the leader).
- The log is not behind `BANTO_DEV=1`, unlike the test doors: it changes nothing `bnt` does, only records pids, and
  the tests run without `BANTO_DEV=1` by default (a test checks that `bnt dev` needs it).
- `Sandbox::cmd` (and the e2e stage) sets it to `<sandbox>/children.log`. The drop of `Sandbox` sends TERM to every
  group in the log that is still there, waits until they are gone (up to 10 seconds), sends KILL to the rest, removes
  the folder, and fails the test (when it is not already failing) if a group is left. `cached_sandbox` does not copy
  the log of the build into the template.

## Options not chosen

- Wait in the drop until each child ends by itself: the recheck waits 3 seconds, so every test that posts to a working
  lead would last 3 seconds longer, and children with no end mark (held PRs, verify) would need one each.
- Set `BANTO_DEV=1` in every Sandbox command so the log can be a test door: tests would no longer run `bnt` as it runs
  for users by default.
- Find the children by their environment (`ps e`, `/proc/<pid>/environ`): different on macOS and Linux.
- Make the children stop when their state root is gone: it would hide the leak, not end it (the child still runs past
  the test), and it changes how `bnt` behaves for users.

## Unverified

- A group whose leader ended can get its number reused by an unrelated process during the same test; the drop would
  then signal that group. A test lasts seconds, so this needs pid numbers to wrap that fast.
- Commands that tests build without `Sandbox::cmd` (a few tests start `bnt` by hand) do not log their children.
