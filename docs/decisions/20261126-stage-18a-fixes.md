# Small fixes of stage 18a: reviewer restart, failed DONE, body stdin, hc check wait

Date: 2026-11-26. PR: none (stage 18a of the staged build, committed to main)

## Context

Four faults were found in use, each in a place that `bnt` has today:

1. `bnt reviewer <task>` after a rework left a reviewer of the earlier round alone when hc said it was working. Its
   report is then refused as a report for an earlier attempt, so the lead waits for a report that never comes.
2. A worker could deliver `STATUS: DONE` with a VERIFY log whose exit was not 0. The lead read DONE and went on to
   verify and merge a change whose checks had failed.
3. `ctx::read_body` read stdin whenever it was not a terminal. Claude Code's Bash tool gives a command a socket on
   stdin and never closes it, so `bnt reopen <job>` (or any command with an optional body) run without a body from
   that tool waited forever, with the ledger open.
4. The start check of hc (`hc --version` and `hc schema`) had a limit of 2 s. Right after hc is replaced the machine is
   often busy; a slow answer was taken as a broken hc and every command stopped. Tests with the fake hc failed the
   same way under load.

## Decision

- **Reviewer of an earlier round.** `bnt reviewer <task>` stops, removes and relaunches a reviewer of an earlier round
  (a worker report came after it was launched) even while it is working. A working reviewer of the current round is
  still left alone, and `--again` still stops only a reviewer that is not working. The work of the earlier reviewer
  is about a change that no longer exists, so stopping it loses nothing. The guide line of `bnt help reviewer` says so
  (`src/guide.rs`; the guides in `share/docs/` are not changed).
- **DONE with a failed VERIFY.** `bnt report --verify-log <log>` refuses (exit 5, nothing posted) a report whose
  `STATUS:` is DONE when the log's exit is not 0 and the brief's `NONZERO:` is a failure (a missing or unreadable
  brief counts as a failure). `BLOCKED`, `NEEDS_CONTEXT` and `NONZERO: artifact` pass. The fix says to fix and report
  again, or to write BLOCKED with the reason in `## QUESTION`. It is a check, not guide text: the worker reads the
  refusal at the moment it would make the mistake.
- **Body stdin.** A body is read only from a pipe (FIFO), a regular file or `/dev/null` (it reaches EOF; `/dev/null`
  is empty, so no body). A terminal, a socket or another device is not read: `read_body` is a usage error (exit 2)
  whose fix shows `cat body.md | ...` and `... < body.md`, and `read_body_opt` is no body. A socket is not read
  because nothing tells whether its writer will ever close it; a body that someone means to pass always comes through
  a pipe or a file. The type is read with `std` (`metadata` of a copy of fd 0), without `unsafe`. The hook input
  (`hook::read_input`) still reads a socket: Claude Code passes the hook input on a socketpair and closes it after
  writing.
- **hc start check.** The limit is 10 s, the same as `hc run` and `hc keys`. The check runs once per real file and
  mtime of hc, so the long limit only matters when hc really hangs. `BANTO_HC_CHECK_TIMEOUT_MS` (an integer of 1 or
  more) replaces it; the tests, the scenario tests and the checks of `bnt self install` with the fake hc set 30 s.

Also in this stage, as smaller choices (in the commit messages): the ask wake notice and the banto's inbox name every
answered ask that is not relayed; the "not asked" lines and the refusal fixes the banto reads name only what the
banto does and follow `[ask] channel`; the message marks of the JSON are read once per job; `scripts/test-changed`
runs the scenario tests when they change.

## Options not chosen

- Keep the old order (a working reviewer always left alone) and tell the lead to use `--again`: `--again` also does
  nothing while the reviewer is working, so the lead had no way out but to wait.
- Warn instead of refusing DONE with a failed VERIFY: a warning is read after the report is posted, when the lead
  already acts on DONE.
- Read a socket with a time limit: any limit is either too short for a slow writer or makes every call from Claude
  Code's Bash wait that long.
- `libc::fstat` for the stdin type: it needs `unsafe` and a new direct dependency; `std` gives the same answer.
- A longer limit only in tests: the false refusal also happens in real use, right after hc is replaced.

## Unverified

- Codex roles: the reviewer restart and the DONE check do not depend on the agent (they read the ledger and hc). Which
  stdin codex gives a shell command was not checked with a real codex; a pipe, a file or `/dev/null` behaves as before,
  and a socket now gets no body instead of a wait.
- Whether 10 s is enough on the busiest machines was not measured; it is the same limit as the other hc calls.
