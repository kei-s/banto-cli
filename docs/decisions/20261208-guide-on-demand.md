# Guide text that depends on the case comes from bnt output

Date: 2026-12-08. PR: #<n>

## Context

A guide in `share/docs/` that a role loads by memory import is sent again on every turn of that role's session. A
measurement (2026-11-22 to 12-06, backlog B42) found parts of these guides that hold the text of several cases, when
`bnt` already decides which case applies and prints a line that says so.

- banto: `share/docs/banto.md` "How to ask" (about 3,400 B) held the steps of both ways to ask the user: the dialog way
  (AskUserQuestion, `bnt show <ID> --answer-line`) and the ledger way (`bnt ask --ref <ID>`). The `How to ask (config
  [ask]):` line of the banto's inbox already chose one (from whether the registered banto is an SDK conversation and
  `[ask] channel`). The ledger way was used in 21 of 22 banto sessions, the dialog way in 3 of 22. A banto session has a
  median of 174 turns.

## Decision

- When a guide holds the text of several cases and `bnt` already decides the case, `bnt` prints the text of only that
  case where it prints the decision, and the guide keeps one line that points to that output plus the rules shared by
  every case.
- banto: `Config::ask_style_line` (the `How to ask (config [ask]):` line of `bnt inbox`, shown when a question or final
  is in inbox) prints, under that line, the steps of only the chosen way.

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

## Options not chosen

- Keep both ways in the guide: every banto turn carries about 2,300 B that only one surface uses.
- Move the text to `bnt help ask`: the banto would have to know when to read it; inbox already prints the choice at the
  moment the banto asks.
- Decide the way again in the guide (for example "if you are an SDK banto"): the banto cannot see the ledger's
  `convs` or the config, so it would guess; bnt decides the way, not the banto.

## Unverified

- That a banto follows the inbox lines as well as it followed the guide text; only the next banto sessions show it.
- The saving per session in tokens (bytes: `wc -c share/docs/banto.md` 20,643 before, 18,331 after).
