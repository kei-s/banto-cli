# A decision that says nothing about approval has approve null

Date: 2026-12-04. PR: (this PR)

## Context

The decisions JSON that `bnt` stores in `messages.decisions` and prints (`show <message ID> --json`,
`open_messages[].decisions` of `status --json`) had `"approve": []` both for "- Approval: none" and for a decision with
no Approval line and no `--approve` in its options. A UI that reads this JSON guesses the approval from the body text
when `approve` is empty. With English words that guess misses, and the UI cannot tell "the author said none" from
"the author did not say".

## Decision

`Decision.approve` in src/decisions.rs is `Option<Vec<String>>`:

- "- Approval: none" (or "- 要る承認: なし") is `Some([])`, printed `"approve": []`.
- An Approval line with values, or `--approve X` in an option without an Approval line, is `Some([...])` as before.
- No Approval line and no `--approve` in any option is `None`, printed `"approve": null`.

Readers inside the crate (delegate offer and check, ask, context, the answer line, the answer warnings) read it through
`Decision::approvals()`, which gives `[]` for `None`, so their behavior does not change. Old ledger rows with `[]` or
without the key still parse (`#[serde(default)]`; a missing key now reads as null).

## Options not chosen

- A separate field (`approve_written: bool`): two fields that must agree; an `Option` makes the wrong pair impossible.
- Keep `[]` and let the UI parse the body: the guess is what fails today.

## Unverified

- The UI that reads the JSON is not in this repository; that it treats null as "not written" is not checked here.
- Old rows without the `approve` key now print `null` instead of `[]`; a reader outside `bnt` that expected an array
  for them is not checked.
