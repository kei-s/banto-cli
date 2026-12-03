# Waits are told in the background form, and workers' background waits get the long limit

Date: 2026-12-03. PR: #34

## Context

`bnt wait` without `--timeout` is the foreground form: its limit is `wait::TIMEOUT_S` (100 seconds), and when nothing
comes it returns empty ("Not yet: nothing came"). Several lines of `bnt next`, `bnt help` and other `bnt` outputs still
told an agent to run `bnt wait` with no `--timeout` (the verify step that is running, `wait --verify` and
`wait --integration` after exit 16, the step after `bnt worker` and `bnt reviewer`, `wait --pr --message`, and the
foreground sentence in `bnt help worker` and `share/docs/lead.md`).

Only a lead's wait without `--worker` with `--timeout` of at least `wait::BG_TIMEOUT_S` (1800) got the long limit
(86400 s), so a worker's or reviewer's `bnt wait --timeout 1800` still returned empty every 1800 seconds, and the empty
return told them to use that same form.

In real logs an empty foreground wait came 3 times in 168 sessions. This is a cheap clean-up, not a big fix.

## Decision

- Every line that tells an agent to wait gives the background form: `bnt wait [<args>] --timeout 1800` once with Bash
  run_in_background. One function writes it (`wait::bg_step`); the guides, `bnt next` and the step lines of the
  outputs call it.
- `wait::limit` decides the limit of a wait in one place. A background wait (an explicit `--timeout` of at least
  `BG_TIMEOUT_S`) gets the long limit (`wait::LONG_MAX_S`, renamed from `LEAD_MAX_S`) for a lead without `--worker`, a
  worker and a reviewer (`wait::gets_long`).
- Only a lead's background wait runs a refused step again from inside the wait (the gate's worker step, a verify whose
  slot is reserved), as before. A worker's background wait returns on the reservation and the worker runs its verify
  again itself.
- A lead's `--worker` wait keeps the given limit: it waits for one worker's terminal, and its return at the limit lets
  the lead look at that worker again (the long wait without `--worker` already watches every worker).
- The banto does not get the long limit: no guide or output tells the banto to run `bnt wait` (deliveries and the
  watcher wake it), so no caller needs it. Its empty return says only `bnt wait again`, not the background form that
  would still return empty for it.
- The foreground form still works when typed by hand, and the PreToolUse rule for `bnt wait … &` stays.

### Guide changes

- `share/docs/lead.md`: the sentence about the foreground form is removed, so the guide gives only the background form.
- `share/docs/lead-workers.md`: "wait with the next `bnt wait`" names the background form instead. The guide line is
  needed because a lead reads it when it decides by itself to wait for a worker's background work; `bnt next` shows the
  same form when it is the step, but this choice (keep waiting rather than act on the worker) is the lead's judgment, so
  it cannot be a command, a hook or a check.

## Options not chosen

- Remove the foreground form from the CLI: a person who types `bnt wait` by hand wants it to return soon.
- Make every wait long, the foreground one too: a foreground Bash call would hit the Bash tool limit.
- Add the Quint property `NoEmptyWake` (no wait returns empty while the agent waits in the background): the models do
  not hold the length of a limit or who gets it (a wait at its limit is one step any time), and the empty returns were
  rare. Add it later if empty returns come back.

## Unverified

- That agents follow the background form in every case (only the lines they read changed).
- A worker's or reviewer's background wait that runs for hours: the long limit is tested through `wait::limit`, not by
  a `bnt wait` that runs 1800 seconds (no test hook shortens the limit).
