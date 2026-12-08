# Ask questions keep their decision's parts; decisions are written for a reader outside the job

Date: 2026-12-08. PR: #<n>

## Context

The answer card of the UI shows an ask from its `questions[]`. A question built from a decision of a message (`ask
--ref`) had only the joined `question` line and a `header` cut to 12 characters, so the card could not show the
title, what to decide, the reason, what happens if not chosen and the approval kinds apart. Reading them from the ref
message does not work when the message is answered or withdrawn, when the job is handed off, or when there is no ref.
Also, leads wrote decisions with task names, backlog ids (B12, P1) and ledger terms, which the user cannot read
without knowing the job's flow.

## Decision

- `ask::Question` keeps the parts of the decision it was built from in the ask row: `title` (trimmed, not cut to the
  header limit), `decide`, `recommend`, `reason`, `if_not`, `approve` (the decision's approval kinds), and the
  optional `undo` and `unverified`. Each key is left out when empty, and old ask rows without them still parse.
  Declaration and free questions have none of them. `question`, `header`, `options` and `recommend_index` keep their
  values (answers still match on `question`).
- They show in `questions[]` of every ask object (`ask::ask_json`: `status --json`, `show <job> --json`, `show a<N>
  --json`, `ask list --json`) and stay after the ref message is answered or withdrawn. `jsonout::JSON_VERSION` stays 4:
  only keys are added (machine-codes.md "Version rules").

### Guide changes

- `share/docs/lead-decision.md`: the bullet on writing for a reader who has not followed the job now names backlog ids
  and ledger terms as internal words, and asks to say in plain words what changes for the user with each option. It
  replaces the old bullet instead of adding a second one. Whether a text is plain language for the user is a judgment;
  a command, hook or check could only ban a fixed list of words, and the internal words change with every job.

## Options not chosen

- Raise `JSON_VERSION`: only keys are added, and a raise would block the UI readers until they accept the new version.
- Read the parts from the ref message when the JSON is built: breaks when the ref is closed, handed off or missing.

## Unverified

- How the UI shows the new keys.
