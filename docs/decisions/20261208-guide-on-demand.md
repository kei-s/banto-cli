# Guide text that depends on the case comes from bnt output

Date: 2026-12-08. PR: #130

## Context

A guide in `share/docs/` that a role loads by memory import is sent again on every turn of that role's session. A
measurement (2026-11-22 to 12-06, backlog B42) found parts of these guides that hold the text of several cases, when
`bnt` already decides which case applies and prints a line that says so.

- banto: `share/docs/banto.md` "How to ask" (about 3,400 B) held the steps of both ways to ask the user: the dialog way
  (AskUserQuestion, `bnt show <ID> --answer-line`) and the ledger way (`bnt ask --ref <ID>`). The `How to ask (config
  [ask]):` line of the banto's inbox already chose one (from whether the registered banto is an SDK conversation and
  `[ask] channel`). The ledger way was used in 21 of 22 banto sessions, the dialog way in 3 of 22. A banto session has a
  median of 174 turns.
- lead: `share/docs/lead.md` is read in every lead session (406 of 406, 1.10 times each, about 2,600 tokens). Its MCP
  and Artifact bullets (about 1,500 B) matter only in a job that `bnt show` marks `MCP-ok` or `Artifact-ok`
  (`bnt mcp check` ran in 10 of 406 lead sessions). The `## Waiting` bullets for the special cases (about 1,850 B: exit
  16 while a delivery handles the messages, a free VERIFY slot, the load and free space gates) matter in about 3% of
  lead sessions (`Got: a VERIFY slot is free` 11 of 406, `Not yet: a delivery` 1 of 406). `bnt` already knows each of
  these cases when it prints its output.

## Decision

- When a guide holds the text of several cases and `bnt` already decides the case, `bnt` prints the text of only that
  case where it prints the decision, and the guide keeps one line that points to that output plus the rules shared by
  every case.
- banto: `Config::ask_style_line` (the `How to ask (config [ask]):` line of `bnt inbox`, shown when a question or final
  is in inbox) prints, under that line, the steps of only the chosen way.
- lead: `bnt next` (and the return of the lead's `bnt wait` and `bnt land`, which print the same next) prints the MCP
  steps only in an `MCP-ok` job and the Artifact steps only in an `Artifact-ok` job. `bnt wait` and `bnt land` print
  the step of a return with exit 16 while a delivery handles the messages; `bnt worker` refused at a gate (exit 12 or
  11) and land's `Stopped: gate-wait` print the background wait that runs the worker again.

### Guide changes

- `share/docs/banto.md`, "How to ask": the bullet and its six sub-bullets become three bullets. One says to follow the
  `How to ask (config [ask]):` lines of inbox and keeps the approval wording that both ways share
  (`--approve merge|discard|pr|install|<always-ask kind>`, `--approve merge,install`, `discard` alone, `pr` only with
  `pr-create`, no `--via`). One keeps the consultation without decisions (`bnt ask --job`; it is not an answer to a
  message, so inbox does not show it) and the default of `[ask] channel`. One keeps the bans (`ask answer`,
  `BANTO_ROLE=`). Why not a guide: the case decides the text, and `bnt` already decides the case (Deterministic first);
  the shared approval wording stays because a wrong `--approve` is refused only after the banto has asked.
- Moved to inbox, dialog way: `bnt show <ID> --answer-line` and `printf '%s' '<answer text>' |`, bnt adds `--approve`
  from the options and `- Approval:`, the refusal for a missing `--approve X` and the warning for a type only in
  `- Approval:`.
- Moved to inbox, ledger way: do not use AskUserQuestion and do not stop the conversation, what bnt builds for the
  question, the card answer and the one-line `post answer`, `--conv`, `bnt ask withdraw`, and exit 5 of `bnt ask`.

- `share/docs/lead.md`: the MCP bullet, its `bnt mcp check` sub-bullet and the Artifact bullet become one line that
  says `bnt next` shows those steps in an `MCP-ok` or `Artifact-ok` job. Moved to `bnt next` (`guide::allow_lines`):
  run `bnt mcp check` first, what to do on answers 1, 2 and 3, MCP writes are external-publish (ask first), workers and
  reviewers only read and raise BLOCKED for a write; the Artifact and Claude Docs tools are the lead's, briefs ask only
  for the material, sharing is external-publish.
- `share/docs/lead.md`, `## Waiting`: the bullets for exit 16 while a delivery handles the messages, the VERIFY slot
  and the gates become one line (land takes its own slot; a verify, sync or worker by hand may exit 16, 12 or 11;
  follow the Next or fix it shows). Moved to output: exit 16 of a delivery (`Next:` of land, `For these messages:` of
  the lead's wait: read inbox, then the same wait or land again); the gate (the fix of `bnt worker` exit 12 or 11 and
  the grounds and Next of `Stopped: gate-wait`: the background wait runs the worker again, a foreground wait returns
  `Got: the gate opened`). Already in output, so only dropped: `Got: a VERIFY slot is free` with its Next (the same
  verify or sync again within the seconds), the fix of verify and sync exit 16 (join the slot queue with the wait it
  shows), and `For this worker: run bnt worker <task> again` after `Got: the gate opened`. The general rules (land
  once in the background with `--timeout 1800`, the order of reading a return, no `&`, no own loop) stay. Why not a
  guide: the case decides the text, and `bnt` knows the case when it prints (Deterministic first).

## Options not chosen

- Keep both ways in the guide: every banto turn carries about 2,300 B that only one surface uses.
- Move the text to `bnt help ask`: the banto would have to know when to read it; inbox already prints the choice at the
  moment the banto asks.
- Decide the way again in the guide (for example "if you are an SDK banto"): the banto cannot see the ledger's
  `convs` or the config, so it would guess; bnt decides the way, not the banto.

## Unverified

- That a banto follows the inbox lines as well as it followed the guide text; only the next banto sessions show it.
- The saving per session in tokens (bytes: `wc -c share/docs/banto.md` 20,643 before, 18,331 after;
  `wc -c share/docs/lead.md` 10,437 before, 7,679 after).
- That a lead in an `MCP-ok` job follows the MCP lines of `bnt next` as well as it followed the guide.
