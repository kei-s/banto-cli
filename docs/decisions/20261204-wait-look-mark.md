# A look at a wait reads the wait's mark, not the wait lock

Date: 2026-12-04. PR: #57

## Context

Since [20261203-deliver-send-atomic.md](20261203-deliver-send-atomic.md), a share of the wait lock
(`locks/wait-<job>-<recipient>`) means "a delivery pushes now": `wait::begin_wait` tries the lock, then a share, then
the lock again, and returns `Begin::Sending` (`Came::Sending`, exit 16) when a share stays held. But
`wait::waiting_for_message` (the Stop hook in src/hook.rs, the lost-wait check in src/deliver.rs, and the tests that
wait for a wait to hold its lock) also took a share of the wait lock, for the instant of one flock call. A `bnt wait`
or `bnt land` that began in that instant returned `Came::Sending` with no delivery running.

It happens. A probe (not committed: it loads the machine) ran the real `waiting_for_message` in a tight loop in one
thread while the lead ran `bnt wait --timeout 0.03` 1000 times with no delivery: 15 of the 1000 waits printed
"a delivery was handling your unread messages" (macOS, debug build). With this change: 0 of 1000.

## Decision

A wait for messages holds a second file, its mark `locks/wait-<job>-<recipient>.mark`, together with the wait lock,
and a look reads the mark instead of the wait lock.

- `begin_wait` and `try_wait_lock` take the mark (an exclusive flock) right after they take the wait lock
  (`WaitLock` holds both; the mark goes first when it drops). Only the holder of the wait lock takes the mark, and a
  look shares the mark only for the instant of one flock call, so the wait takes the mark with a blocking flock: it
  waits at most for that instant. No retry loop.
- `waiting_for_message` tries a share of the mark. It is true while a wait holds it, as before. It never shares the
  wait lock, so a share of the wait lock is again only a delivery's (`wait::SendHold`).
- Deliveries (`wait::share_wait_lock`) and the meaning of every caller of `waiting_for_message` do not change. In the
  instant between the wait lock and the mark, a look reads "no wait", the same as a look made just before the wait
  began.

spec/Mail.qnt does not change: `AgentStop` and `DeadWaitFound` already read `wlock` in one step without a share, and
`WaitStart` takes `wlock` in one step; the code now matches that.

`scripts/latency` (20 runs each, debug build, the same machine), before and after:

- before: L1 median 680 ms, p90 689; L2 682, 696; L4 2685, 2702; L5 707, 731
- after: L1 median 683 ms, p90 690; L2 681, 691; L4 2681, 2698; L5 709, 724

## Options not chosen

- `begin_wait` tells a delivery's share from a look's share by another sign (the delivery lock, a send file): when it
  finds a look's share it still cannot take the wait lock without waiting for it or going on without the lock (then
  deliveries push while it waits).
- The look queries the lock without taking it (`fcntl` `F_GETLK` on a record lock held by the wait): a record lock goes
  when the process closes any fd of that file, and a process does not see its own locks; flock on Linux and macOS does
  not offer such a query.
- A test that holds a share long to stand in for the look: a share held by the test is a delivery's share to
  `begin_wait`, before and after this change, and the look's instant cannot be held from outside without a seam in
  production code. No test was added; the probe above is the evidence.

## Unverified

- The probe ran on macOS only; on Linux the race and the fix are argued from flock semantics, not run. Turning a share
  into the lock (flock from shared to exclusive) in `begin_wait` was likewise checked on macOS only.
- A look that is stopped (for example, by a signal) while it shares the mark makes a wait that begins then wait for it.
