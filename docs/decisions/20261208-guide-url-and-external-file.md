# Guide: absolute URLs and --external-file for rework and briefs

Date: 2026-12-08. PR: #<n>

## Context

`--external-file <path>` wraps someone else's text (an issue body, a log, a message) as external text (from:
user-paste) and records the wrap for the job, but only the banto had it (`start`, `queue add`, `post request`). A lead
that copied a review comment into a rework, or an issue body into a brief's NOTES, could only paste it as its own
words, so the worker read it as the lead's instructions (backlog B13).

Leads and the banto often wrote links as `#12`, `/pull/12` or `reports/x.md`. The user reads them on a phone and cannot
tap them, and asked for absolute URLs in the text (backlog B11).

## Decision

- `bnt post rework <task> --external-file <path>` reads and wraps the file before the ledger is opened (a missing or
  non-UTF-8 file is refused with nothing written), appends the wrap after the body (after the existing `rewrap_for` of
  the body), and records it for the job. It cannot be used with `--from-pr` (bnt builds that body itself).
- `bnt worker <task> --external-file <path>` reads and wraps the file the same way and puts the wrap right after the
  brief text in the worker's start text, and records it for the job. The brief file on disk does not change (it stays
  what the lead wrote and what the checks read). Only that launch carries it; a relaunch without the flag does not.
- Both reuse `load_external_file`, `append_external` and `record_wraps` in `src/external.rs`; there is no new wrap
  format. The usage texts and `bnt help` list the flag for both commands.
- `bnt post question|final|info` from a lead prints one warning line on stderr when the body has a relative link: a
  markdown link target that is not `http(s)://` or an absolute path, or a bare word that starts with `reports/` or
  `briefs/`. The post is not refused. Lines inside an external text wrap are not looked at. The detection is one plain
  function, `langcheck::relative_links`, next to the language-slip check.

### Guide changes

- `share/docs/lead-workers.md` (rework): one line: someone else's text copied into a rework goes in a file passed with
  `--external-file <path>`.
- `share/docs/lead-start.md` (briefs): one line: someone else's text that would go into NOTES goes in a file passed
  with `bnt worker <task> --external-file <path>`.
- Why not a command, hook or check: whether a line of the lead's text is someone else's words is a judgment. bnt
  already wraps lines that copy external text it printed itself (`rewrap_for`), but text the lead got from elsewhere
  (a review comment it read, an issue it fetched) has no record to match. The flag is the command; the guide only
  tells the lead when to use it.
- `share/docs/lead-decision.md`: one line: write every URL or file the user should open in full (a full GitHub URL,
  an absolute path).
- `share/docs/banto.md`: the same line for the banto's own lines to the user.
- Why not only the check: the check sees only clear cases (`reports/`, `briefs/`, markdown link targets). A `#12` or a
  path to another folder can also be a plain word, so a check that refused them would block good posts, and the
  banto's own lines to the user do not go through `bnt` at all. The guide gives the rule; the check catches the
  common slips of a lead.

## Options not chosen

- Write the wrap into the brief file: the brief is the lead's text that `briefcheck` reads, and a rewrite would change
  its sha and mix bnt's output into it.
- Keep the wrapped text with the task so a relaunch gives it again: more state for a case no caller needs yet; the
  lead can pass the flag again.

- Refuse a post with a relative link: a false positive (a path that is only mentioned, not meant to be opened) would
  block a post the user needs.
- Rewrite `reports/x.md` to the absolute path in bnt: bnt would change the lead's text after it was written, and the
  right base folder is not always the job's folder.
- Also warn on `#<n>` and `/pull/<n>`: `#<n>` is also a backlog or heading word, and `/pull/<n>` looks like an
  absolute path; both would give many false warnings.

## Unverified

- Whether leads use the flag without a check that pushes them to it.
- Whether the warning is enough for leads to write absolute links, and how often it fires on paths that were only
  mentioned.
