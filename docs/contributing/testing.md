# Testing

The rules are in the Tests section of `AGENTS.md`. This file says how the integration tests do it.

## Where the tests are

- Unit tests sit next to the code (`#[cfg(test)] mod tests`). They test one function's decision with typed inputs.
- Integration tests are the files in `tests/`. Each file is one test binary that runs the real `bnt` binary
  (`env!("CARGO_BIN_EXE_bnt")`) and looks at what a user sees: stdout, stderr, the exit code, values read back from the
  ledger, and what a fake tool received.
- Scenario tests are in `tests/e2e/` (one binary, built only with the feature `e2e`; `mise run test-e2e`, also in
  `mise run ci`). Each plays every role of one job from start to finish, reading the phase of `bnt next` before each
  step. They run with `tests/e2e/config.toml` as the config at its default place under the throwaway HOME, the default
  state root under that HOME, and the fake hc, gh and claude.
- `tests/common/` is shared by every test binary (`mod common;`). A helper that no test binary uses is deleted; a
  helper that only some binaries use carries `#[allow(dead_code)]`.

## The sandbox

`common::Sandbox` is one throwaway HOME under `common::test_tmp()` (a folder in the system temp folder, outside the
repository, so git in a test never finds the outer clone), removed on drop. `Sandbox::cmd()` starts from
`Command::env_clear()` and sets only:

- `HOME` (the sandbox) and the state root (`<sandbox>/root`), so a test never opens the real ledger or config
- `TZ` fixed to one zone; expected times are written in that zone (`TEST_TZ_OFFSET_MS`)
- the fake tools below, pointed at paths in the sandbox (or at paths that do not exist), so a test that forgets a
  fake cannot reach the real tool on `PATH`
- a fixed value for the setting that depends on the machine (the lead limit), and a long wait for the
  hc start check (`BANTO_HC_CHECK_TIMEOUT_MS=30000`), so a fake hc slowed by a busy machine does not fail a test
- `GIT_CONFIG_*` that stops git from guessing a name and email; test repositories set them locally (`init_repo`)
- `BANTO_CHILD_LOG` (`<sandbox>/children.log`): `bnt` writes there the pid of every detached child it starts (a
  redelivery waiting for its recheck, a reader of held PRs, a verify run, an SDK hand-off). The drop of the Sandbox
  stops the process groups in it that are still running (TERM, then KILL) before it removes the folder, and fails the
  test if one is left, so no child writes into the sandbox after the test

`Sandbox::seeded()` adds one job, its bound lead and a registered banto. `banto()`, `lead()`, `worker()` and `dev()`
add the variables of each role.

`REVIEW: no` of a brief counts only in a repository with a check of its own (`src/repocheck.rs`). The repo jobs of `lab()`
in `tests/worker.rs` and `tests/guide.rs` have one: `Sandbox::set_verify_full` writes it to the config.

## Temp folders

Every throwaway folder of a test is removed by the tests themselves:

- Integration tests make theirs under `common::test_tmp()`: `bnt-test-<hash of the target dir>` in the system temp
  folder, one per checkout, reused by its next run. Sandboxes, templates and install roots (`InstallRoot`) live there
  and are removed on drop. The base holds an `owner` file with its target dir; each test process removes the bases of
  other checkouts whose owner no longer exists (`common::remove_stale_bases`), with what killed tests left in them,
  and the sandboxes and install roots in its own base whose test process is gone (`common::remove_dead_test_dirs`:
  what a killed test, or a process a test left behind writing after the drop, left there).
- Unit tests in `src/` use `testdir::TestDir`: `bnt-<tag>-<pid>-<n>` in the system temp folder, removed on drop (also
  when the test fails). Declare it before anything that writes into it.
- Do not call `std::env::temp_dir()` for a new folder in a test; use one of the two above.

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
  event lines come from `sdk-host/src/host.ts` (`StateJson`, `EventLine`).

`scripts/sdk-deps` prepares `node_modules`. There is no lockfile: `sdk-host/package.json` pins the Agent SDK (a peer
dependency) and the dev dependencies, and `npm install --no-package-lock --ignore-scripts` installs them
(`sdk-host/.npmrc` also sets `package-lock=false`; `mise run lint-sh` fails when a `package-lock.json` is
tracked there). On macOS it runs `npm install` once per key (`package.json`, `node --version` and `uname -sm`) in
`~/Library/Caches/banto-cli/sdk-node_modules/` (or under `XDG_CACHE_HOME`) and copies it to the worktree as an APFS
clone (`cp -cR`), so worktrees do not each hold a copy. Elsewhere it runs `npm install` in the worktree. The cache
keeps the two newest keys and may be deleted. A new release of a transitive dependency is picked up only when the key
changes or the cache is deleted.

The host reads `BANTO_BIN` (default `~/.local/share/banto/bin/bnt`), `BANTO_ROOT`, `BANTO_SDK_LINGER_MS` (how long the
socket stays open after the end; default 1000) and, in `bin/bnt-sdk-host`, `BANTO_NODE_BIN` (else the `node-path` that
`bnt self install` writes, else node on `PATH`).

## Waiting

Do not sleep for a fixed time. Wait for something the code writes:

- `Sandbox::wait_until` polls a condition (a ledger row, a log line) up to a limit
- `wait_redelivers_done` waits until every redelivery child has committed its record
- `assert_watch_stays_quiet` waits for the watcher's lock and its hc events subscription, then only for one round

## Checking that a test can fail

A test is added or changed only when it fails with the change put back. After changing a test, break the behavior it
looks at in `src/` once (for example remove a state transition) and check that the test fails, then put `src/` back.

## Feature marks

`src/reach.rs` lists the features that are off by default (VERIFY slots, approval delegation, ...). Each needs at
least one test of its behavior with the default config, marked by the line `// reach-default: <id>` above the test
function. `tests/reach_marks.rs` fails when a feature has no mark, when a mark names an id that is not in the table,
or when the marked test sets the feature's override variable.

## Docs that name the code

`tests/docs.rs` reads `README.md`, `AGENTS.md`, `CONTRIBUTING.md`, every `*.md` under `docs/` and its subfolders, and
the shipped guides `share/docs/*.md` (not the decision records in `docs/decisions/`, which keep the names of their
time). In backticks and code blocks, it
fails on a code name (a module, `::` and an item, or `src/<file>.rs` followed by an item) that has no definition in
that file, on a repository path that does not exist, on a `bnt <command>` that `bnt help` does not list, on a
subcommand word that the usage lines of that command in `bnt help` do not give (`post` followed by a word that is not one of its kinds), and on a
`bnt help <topic>` that fails. A span is cut at `;`, `&&`, `||`, `|`, `$(` and ` -- ` first, also where the operator
sticks to a word (`2>&1;`), and a `$ ` prompt is dropped. A span whose words after `bnt` end in a colon is output, not
a command.

## Running only the tests of a change

`mise run test-changed [<base>]` (`scripts/test-changed`) runs the tests that `scripts/test-changed.map` gives for the
changed files (against `<base>`, `BANTO_VERIFY_BASE` or `origin/main`), plus `--lib` and `docs` for a change under
`src/`, and `lint-rust` or `lint-sh` for changed Rust or shell. A change under `tests/e2e/` runs `mise run test-e2e`
after them (the map name `e2e`). A file the map does not know runs everything
(`mise run ci`). The map is a guess of the tests that mostly exercise a file; `mise run ci` before a commit still runs
everything. When you add a file under `src/`, add its line to the map (`mise run lint-sh` runs
`test-changed --check-map`). `scripts/test-changed --help` prints the usage, and an unknown option stops with exit 2;
neither starts a check.

Before the tests, `test-changed` runs `scripts/scan --emails` (every author, committer and `user.email` is a GitHub
noreply address), also when it chooses no tests, so a commit with a personal email stops on the task branch.

After the tests and checks, `test-changed` runs `scripts/spec-changed` with the same base (`mise run ci` runs it too).
It runs the steps of `mise run spec` (`quint typecheck`, `quint test`, `quint run`) for the Quint models a change
touches (a changed file that a glob of `spec/map.txt` matches, a changed `spec/<model>.qnt`, or a changed line of
`spec/expect.txt`), and `scripts/spec-verify` for only the lines of `spec/expect.txt` the change touches: a changed
line; for a changed `spec/<model>.qnt`, the lines of the instances whose modules changed, or the `*Base` lines of the
model when its own module (the shared part) changed. An instance that only moves to another file (the same module text
apart from ` from "./<model>"` and the same result) picks no line. A mapped code file alone picks no line. A changed
`spec/<model>.qnt` also picks the files that import it, and a file with no `<model>Base` module is only typechecked: the
instances of the Mail model are in `spec/MailWait.qnt` and `spec/MailStop.qnt`, which import `spec/Mail.qnt`
(docs/decisions/20261227-split-mail-model-files.md), and those of the Wake model in `spec/WakeAsk.qnt` and
`spec/WakeHold.qnt`, which import `spec/Wake.qnt` (docs/decisions/20261227-split-wake-model-files.md). The
instances of the Approval model are in `spec/Approval.qnt` and `spec/ApprovalOff.qnt`, which import
`spec/ApprovalModel.qnt` (docs/decisions/20270102-auto-merge-off-when-its-ground-ends.md). A change to
the spec tooling (`scripts/spec-verify`, `scripts/quint-evaluator`, `scripts/spec-changed` or `mise.toml`) runs the
steps of `mise run spec` for every model and picks no line. `mise run spec-changed -- --list [<base>]` prints the
choice and why, and runs nothing. On GitHub Actions it is skipped: `.github/workflows/spec.yml` runs the whole
`mise run spec` and `mise run spec-verify`; run those by hand only when you need every line
(docs/decisions/20261203-spec-changed-rows.md).

`tests/spec_joblife.rs` compares `jobstate::next` with `nextOf` of `spec/JobLife.qnt` for every input, through the
fixture `spec/joblife-table.itf.json`. After a change to `nextOf`, run `sh scripts/joblife-table` and commit the
fixture; the steps of JobLife in `scripts/spec-changed` (and so `mise run spec`) fail while it is stale
(docs/decisions/20261206-joblife-conformance.md).

`tests/spec_slots.rs` replays traces of the module `SlotsTrace` of `spec/Slots.qnt` against `src/slotq.rs` with
quint-connect: three `bnt slot` parties join the queue, take or are refused a slot, reach their wait limit, finish,
and their reservations and kept seats run out. After every step it compares who holds the slot and the queue (order,
waiting, reserved, kept) with the model. It runs `quint run` at test time, so it needs `quint` on PATH (mise provides
it). The seed is fixed in the test (`seed` of `#[quint_run]`), so a failure comes back on every run: the message
names the step and the steps of the trace before it, and the two states. To sample other traces, change `seed` there
(quint-connect reads `QUINT_SEED` and `QUINT_VERBOSE` when it is compiled, not when it runs, and the fixed seed wins
over `QUINT_SEED`) (docs/decisions/20261209-slots-trace-replay.md).

`tests/spec_mail.rs` does the same for the module `MailTrace` of `spec/Mail.qnt` against `src/deliver.rs`,
`src/wait.rs` and the inbox of `src/message.rs`: one lead and one worker on fake hc terminals get three messages, which
are posted, delivered, redelivered, taken by a wait (`wait::wait`, whose lock `wait::begin_wait` takes at the wait's
start), printed and read. After every step it compares each message (not posted, not sent, sent, read) and each wait
(waiting, what it returned) with the model (docs/decisions/20261210-mail-trace-replay.md).

## The permission trial

`scripts/permission-trial/run.sh` records how the PermissionRequest hook of the real Claude Code behaves. Only a person
runs it, never a test, CI or an agent (docs/contributing/permission-trial.md).

## Guide reads

`scripts/guide-reads [--since YYYY-MM-DD] [--projects <dir>] [--guides <dir>]` measures how much of each installed
guide the banto, lead, worker and reviewer sessions read, from the Claude Code conversation logs (read only; it prints
counts and guide names, no paths or text). Run it by hand before and after a change to the size of the guides to
compare the numbers; CI does not run it. The rules it counts by are at the top of the script.
