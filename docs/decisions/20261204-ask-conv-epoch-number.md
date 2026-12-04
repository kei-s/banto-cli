# The ask conv epoch is a number

Date: 2026-12-04. PR: #<n>

## Context

`bnt ask --conv` marks an ask with the banto's Agent SDK conversation. The mark (`asks.conv`, the `conv` key of the ask object in `status --json`, `show a<N> --json` and `ask list --json`) held the conversation's generation as a string (`"3"`), while the `epoch` of the `convs` rows (`convs[]` of `status --json`) is a number (`3`). A reader that reads both had to compare a string with a number, or convert one of them, to tell whether an ask belongs to the current generation of the conversation.

## Decision

- `ask::ConvMark.epoch` is `i64`, the same type as `sdk::Conv.epoch`, and `bnt ask --conv` writes it into `asks.conv` as a JSON number.
- The JSON shape version (`jsonout::JSON_VERSION`) goes from 3 to 4: the rule in `docs/reference/machine-codes.md` raises `json` when the type of a value changes.
- Old rows whose `asks.conv` holds the epoch as a string are read at the boundary: the deserializer of `ConvMark` takes a number or a string of digits and gives an `i64`. There is no ledger migration; the old rows stay as they are and show the number in JSON. Only one path reads the column.

## Options not chosen

- Keep the string and document it: the mismatch with `convs[].epoch` stays, and every reader converts.
- A number without a version bump: a reader that matched on the string would break silently, against the version rule.
- A ledger migration (a minor schema step) that rewrites the old rows: more code (a migration and its test) for the same result as reading both forms once in the deserializer.

## Unverified

- Readers of the JSON outside this repository (the UI) have not been checked against `json` 4.
