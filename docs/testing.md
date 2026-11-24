# Testing

The rules are in the Tests section of `AGENTS.md`. This file says how the integration tests do it.

## Where the tests are

- Unit tests sit next to the code (`#[cfg(test)] mod tests`). They test one function's decision with typed inputs.
- Integration tests are the files in `tests/`. Each file is one test binary that runs the real `bnt` binary
  (`env!("CARGO_BIN_EXE_bnt")`) and looks at what a user sees: stdout, stderr, the exit code, values read back from the
  ledger, and what a fake tool received.
- `tests/common/` is shared by every test binary (`mod common;`). A helper that no test binary uses is deleted; a
  helper that only some binaries use carries `#[allow(dead_code)]`.

## The sandbox

`common::Sandbox` is one throwaway HOME under `CARGO_TARGET_TMPDIR`, removed on drop. `Sandbox::cmd()` starts from
`Command::env_clear()` and sets only:

- `HOME` (the sandbox) and the state root (`<sandbox>/root`), so a test never opens the real ledger or config
- `TZ` fixed to one zone; expected times are written in that zone (`TEST_TZ_OFFSET_MS`)
- the fake tools below, pointed at paths in the sandbox (or at paths that do not exist), so a test that forgets a
  fake cannot reach the real tool on `PATH`
- fixed values for the settings that depend on the machine (the load gate, the lead limit)
- `GIT_CONFIG_*` that stops git from guessing a name and email; test repositories set them locally (`init_repo`)

`Sandbox::seeded()` adds one job, its bound lead and a registered banto. `banto()`, `lead()`, `worker()` and `dev()`
add the variables of each role.

## Fake tools

`common::Tool` lists the external tools and is the one place that names the environment variable through which `bnt`
finds each of them (`Tool::Hc.var()`, `use_tool(cmd, Tool::Gh, path)`).

| tool | fake | what the test reads back |
|---|---|---|
| hc | `fake-hc.sh` (`Sandbox::hc`, `with_hc`); `hc-wrap.sh` adds the parent fields of `get` | `hc-calls.log` (`hc_calls`), `hc-sent.log` (`sent`) |
| claude | `fake-claude-plugin.sh` (the default; plugin commands only) or a test's own script | `claude-calls.log` |
| gh | `fake-gh.sh` | `gh-calls.log` |
| herdr-app | `fake-herdr-app.sh` (`Sandbox::herdr_app`) | `herdr-calls.log` |
| the Agent SDK host | `fakehost::FakeHost` (a unix socket served by a test thread) | `inputs()`, `holds()` |

A test sets the state a fake answers with through files in the sandbox (`set_status`, `set_input`, `set_labels`, ...).
These files are replaced by a rename (`swap_in`), so a fake never reads a half-written file.

The fakes find their directory from their own path instead of embedding the sandbox path: macOS checks a new
executable by its content on its first run, and a script whose text changed with every test would wait about 0.2 s
each time. `tests/cli.rs` checks that the fakes hold no sandbox path.

## The SDK host tests

`sdk-host/test/*.test.ts` run with `node --test` (`mise run sdk-test`; node runs them by type stripping, then
`tsc --noEmit` checks the types). Each test is a top-level `test('<name>', …)` without `describe`, so a test name can
be found with `git grep`. The helpers are in `sdk-host/testlib/helpers.ts` (outside `test/`, so they are not run as
tests):

- `rig()` starts a host in a throwaway HOME and state root with a fake query (`FakeQuery`: the test resolves the login,
  emits SDK messages and pulls the inputs passed to claude) and a fake `BANTO_BIN` that appends its arguments to a
  `calls` file (`bntCalls()`). The real claude, `bnt` and the Agent SDK API are never called.
  `rig().queried` rejects when the host ends before it calls query, so such a test fails instead of waiting;
  `node --test --test-timeout` in `mise run sdk-test` fails any other test that would wait forever.
- `request()`, `eventsUntil()` and `eventsNow()` talk HTTP over the host's unix socket; the types of the bodies and the
  event lines come from `src/host.ts` (`StateJson`, `EventLine`).

`scripts/sdk-deps` prepares `node_modules`. On macOS it runs `npm ci` once per key (the lockfile, `node --version` and
`uname -sm`) in `~/Library/Caches/banto-cli/sdk-node_modules/` (or under `XDG_CACHE_HOME`) and copies it to the
worktree as an APFS clone (`cp -cR`), so worktrees do not each hold a copy. Elsewhere it runs `npm ci` in the worktree.
The cache keeps the two newest keys and may be deleted.

The host reads `BANTO_BIN` (default `~/.claude/banto/bin/bnt`), `BANTO_ROOT`, `BANTO_SDK_LINGER_MS` (how long the
socket stays open after the end; default 1000) and, in `bin/bnt-sdk-host`, `BANTO_NODE_BIN` (else the `node-path` that
`bnt-install` writes, else node on `PATH`).

## Waiting

Do not sleep for a fixed time. Wait for something the code writes:

- `Sandbox::wait_until` polls a condition (a ledger row, a log line) up to a limit
- `wait_redelivers_done` waits until every redelivery child has committed its record
- `assert_watch_stays_quiet` waits for the watcher's lock and its hc events subscription, then only for one round

## Checking that a test can fail

A test is added or changed only when it fails with the change put back. After changing a test, break the behavior it
looks at in `src/` once (for example remove a state transition) and check that the test fails, then put `src/` back.
