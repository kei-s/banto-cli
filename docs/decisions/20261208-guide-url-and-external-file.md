# Guide: absolute URLs and --external-file for rework and briefs

Date: 2026-12-08. PR: #<n>

## Context

`--external-file <path>` wraps someone else's text (an issue body, a log, a message) as external text (from:
user-paste) and records the wrap for the job, but only the banto had it (`start`, `queue add`, `post request`). A lead
that copied a review comment into a rework, or an issue body into a brief's NOTES, could only paste it as its own
words, so the worker read it as the lead's instructions (backlog B13).

## Decision

- `bnt post rework <task> --external-file <path>` reads and wraps the file before the ledger is opened (a missing or
  non-UTF-8 file is refused with nothing written), appends the wrap after the body (after the existing `rewrap_for` of
  the body), and records it for the job. It cannot be used with `--from-pr` (bnt builds that body itself).
- `bnt worker <task> --external-file <path>` reads and wraps the file the same way and puts the wrap right after the
  brief text in the worker's start text, and records it for the job. The brief file on disk does not change (it stays
  what the lead wrote and what the checks read). Only that launch carries it; a relaunch without the flag does not.
- Both reuse `load_external_file`, `append_external` and `record_wraps` in `src/external.rs`; there is no new wrap
  format. The usage texts and `bnt help` list the flag for both commands.

### Guide changes

- `share/docs/lead-workers.md` (rework): one line: someone else's text copied into a rework goes in a file passed with
  `--external-file <path>`.
- `share/docs/lead-start.md` (briefs): one line: someone else's text that would go into NOTES goes in a file passed
  with `bnt worker <task> --external-file <path>`.
- Why not a command, hook or check: whether a line of the lead's text is someone else's words is a judgment. bnt
  already wraps lines that copy external text it printed itself (`rewrap_for`), but text the lead got from elsewhere
  (a review comment it read, an issue it fetched) has no record to match. The flag is the command; the guide only
  tells the lead when to use it.

## Options not chosen

- Write the wrap into the brief file: the brief is the lead's text that `briefcheck` reads, and a rewrite would change
  its sha and mix bnt's output into it.
- Keep the wrapped text with the task so a relaunch gives it again: more state for a case no caller needs yet; the
  lead can pass the flag again.

## Unverified

- Whether leads use the flag without a check that pushes them to it.
