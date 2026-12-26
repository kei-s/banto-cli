Superseded by 20261227-checks-right-before-merge.md (only the optional `## Readers` section of a final; the rest stays)

# A final carries Work and Checks, and show gives its sections as data

Date: 2026-12-07. PR: #117

## Context

The owner reads a final on the answer card of a separate web UI, which reads `bnt show <message id> --json`. The owner
said that someone who does not know the job's history must be able to judge from the card alone, and asked for the
whole card (request, history, work, checks) as structured data. The UI builds "request" and "history" from the job's
messages already. "Work" (what was changed) and "checks" (how it was checked, and what was not) existed only as prose
somewhere in a final, if at all.

## Decision

- A final body has two new required sections, `## Work` and `## Checks`, each a list of `- ` items (at least one).
  The order is: the decisions, `## Work`, `## Checks`, optional `## Readers`, optional `## Next candidates`,
  `## History`. The headings are English only (`names::WORK_HEAD`, `names::CHECKS_HEAD`). `bnt post final` refuses a
  body without them, or with one of them empty, the same way as a body without `## History`. `bnt post question`
  accepts them but does not need them. Bodies already in the ledger are not checked again.
- `bnt show <message id> --json` gives `message.sections`: `work`, `checks`, `next_candidates` (`title`, `why`, `job`)
  and `history`, each the top-level `- ` items of the section (an indented line joins its item; a missing section is
  `[]`). One function reads them (`decisions::sections`). Only this command has the key, and `JSON_VERSION` stays (keys
  are only added).
- The final draft of `bnt land` fills `## Work` (one item per merged task with the GOAL of its brief) and `## Checks`
  (the last VERIFY of each merged task and of the integration, with passed or failed). After an answer from the banto
  to an earlier question or final of the job, the first `## History` item is a placeholder for what changed after that
  answer.
- A decision may have two optional fields, `- Undo:` (whether and how the choice can be undone) and `- Unverified:`
  (what was not checked for it); the Japanese names `戻し方` and `未確認` are read too. They are stored in the decisions
  JSON as `undo` and `unverified` (`null` when not written and for older messages).
- `tasks[]` of `bnt show <job> --json` gets `goal`: the GOAL of the task's brief, read with the same reader as
  `bnt worker` and the land draft (`guide::brief_goal`); `null` when the brief cannot be read. `status --json` does not
  read briefs.
- The other task of this job: `bnt ask show a<N> --json` of a question gives the decision fields (title, decide,
  recommend, reason, if_not, approve).

### Guide changes

- `share/docs/lead-decision.md` gets one line on `- Undo:` and `- Unverified:` (write Undo when the choice is hard to
  undo or the undo is not obvious), and three rules: write every decision, Work, Checks and History item for a reader who
  has not followed the job; Work says what changed and why, Checks says what was checked and what was not (and the
  order of the sections); after an answer, the first History item says what changed in response to it.
- Why it cannot be a command, a hook or a check: whether a sentence is plain enough for a reader who does not know the
  job needs judgment. The sections themselves are enforced by `bnt post final`, and the draft of `bnt land` fills them
  from the ledger.

## Options not chosen

- Parse "work" and "checks" from the free prose of the history in the UI: fragile, and the UI would depend on wording.
- Store the sections in new ledger columns at post time: needs a schema change; parsing the body at show time gives the
  same data for every final that has the sections, and old finals give `[]`.
- Japanese headings for the new sections: more forms to read for no need; the headings are type words.

## Unverified

- How the UI shows the sections (it is in another repository).
