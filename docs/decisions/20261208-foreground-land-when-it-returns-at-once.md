# Run land in the foreground when bnt knows it returns at once

Date: 2026-12-08. PR: #<n>

## Context

`bnt next` told the lead to run `bnt land --timeout 1800` with Bash run_in_background in every phase that land runs.
In real lead logs, 23 of 40 such background runs returned within 2 minutes (the final draft 8 times, automerge enable 6
times, `Stopped: pr-text` and others). When a background land returns, it wakes the lead for one more turn; 8 times it
returned before the lead had even closed its turn. In some steps land does not wait at all, and the ledger already shows
it before land starts.

## Decision

- One plain function, `guide::land_run`, decides from the ledger how the lead runs land for a step (`guide::LandRun`):
  - Foreground (`bnt land` with no `--timeout`, no run_in_background) where land ends or stops without waiting:
    - merge-base (`Act::ToBase`): land runs `bnt merge --to-base`, then the job is merged and land ends;
    - approved (`Act::Enable`): land runs `bnt automerge enable`; with auto-merge on it then stops with `hold` at once;
    - final-ready (`Act::Integrate`) once the last integration verify passed and started after the last task merge:
      land does not run it again; it syncs, creates the PR (or stops for its text) and ends with the final draft.
  - Background everywhere else (workers running, verify running, the PR wait, the merge-wait phase).
- `bnt next` uses it for the Next of those phases, and land's `Stopped: pr-text` uses it for the run with
  `--title` and `--file` (that stop comes only after the integration verify passed, so it is the foreground form). Its
  option 1 then says only "the Next below", since the Next itself runs land again.
- A foreground land keeps to the foreground limit (`wait::TIMEOUT_S`, 100 seconds) as before. If it must still wait
  (the serial merge path after automerge enable, a base that moved so sync runs VERIFY), it returns with `Not yet: `
  and the background form, so no wait in the foreground is longer than today's foreground limit.
- The PreToolUse hook already allows a foreground `bnt land` (it denies only `bnt land … &`).

### Guide changes

`share/docs/lead.md` (Waiting) gets one bullet: run land in the foreground when `bnt next` says so, and why. The Next
line already gives the form; the bullet is there because the line above it says to run land in the background "as
`bnt next` says", and a lead that remembers only that line would put the foreground form in the background again. A
check cannot see which form the lead picks before it runs.

## Options not chosen

- Make merge-wait with auto-merge on a foreground step too (land reads the PR once and stops with `hold`): the brief
  keeps merge-wait as a waiting phase; left for a later change.
- Ask the lead for the PR title and body in the final-ready Next before the first land, so `Stopped: pr-text` never
  happens: it needs the pr-create ask and the remote in `lead_step`; the stop now costs no extra turn.
- Make land return at once by itself in these steps: it already does; the lost turn came from the background form.

## Unverified

- How often the serial merge path makes a foreground land of approved wait its full 100 seconds.
- The new count of instant background returns in real lead logs.
