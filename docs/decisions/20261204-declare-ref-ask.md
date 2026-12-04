# Build the ask of a declaration info from its two answers

Date: 2026-12-04. PR: #65

## Context

`ask::put` takes a declaration info to the banto as the ref of an ask (`message::is_declare`), and PR #64 added an
alarm for an answered ask on one that the banto does not relay (`docs/decisions/20261204-declare-ask-alarm.md`). But
`bnt ask --ref` built the questions only from the decisions of the message. An info stores none, so `bnt ask --ref
<declaration info>` stopped with exit 2 ("has no decisions"), and an SDK banto on the ledger channel could not put the
ask the guide tells it to put. The relay line had the same gap: `ask::answer_line` gives `--choice`, which `post
answer` refuses for a message without decisions.

## Decision

- `bnt ask --ref <declaration info>` puts one ask with one question: the job naming (the same head as other asks)
  and the first line of the info, the options `names::DECLARE_ANSWERS` ("continue", "hold and end") and the "later"
  option when `[ask] later_option` is on. No recommendation: the banto judges by "Parallel or serial" in its guide.
- The answer is relayed with the chosen word as the body: `printf '%s' '<word>' | bnt post answer <ID>`
  (`ask::declare_answer_line`). The head of inbox and `bnt show <ID> --answer-line 1=<k>` give this one line.
- The hints of `bnt inbox` and `bnt done` take the two words from the same constant.
- No approval: the relay line has no `--approve`, and `needs_approval` stays false (no decisions).

## Options not chosen

- (B) Refuse a declaration info in `ask::put` and drop the ref path for it. PR #64 added an alarm for unrelayed asks
  on declaration infos, and the banto guide lets the banto put ledger asks with `--ref`. B would leave a banto on the
  ledger channel no ref ask for a declaration it wants the owner to decide: no withdraw when the info closes, and no
  basis for an approval.
- (C) Store decisions on `post info --declare`. The declaration infos that `bnt` posts itself (a declare that widens
  the scope) would need a migration or a second path.

## Unverified

- The relay was checked with the inbox line through the test binary, not with a real SDK banto and the UI cards.
