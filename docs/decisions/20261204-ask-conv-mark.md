# Mark an ask with its conversation bubble (`bnt ask --conv`)

Date: 2026-12-04. PR: (this PR)

## Context

The UI reads asks from `bnt` only: `open_asks[]` of `status --json`, `ask` of `show a<N> --json` and
`asks[]` of `ask list --json`. It answers an ask on a card. To also show the answer field under the question in the
banto's conversation, it needs to know which bubble of which conversation the ask came from. `bnt` did not record it.

The same feature exists in a sibling tool of this project. On a real Agent SDK host there, the uuid of the turn's
last text was the question's row when the banto wrote the question text before the ask, and the tool call's row when
the ask came first.

## Decision

- `bnt ask --conv [<uuid>]` (with `--ref <ID>` and with `--question`; the flag name is `names::ASK_CONV_FLAG`) stores
  a mark `{"term", "session_id", "epoch", "uuid"}` (all strings) as JSON in the new nullable column `asks.conv`.
  Ledger SCHEMA 1.12 (a minor step that adds the column); the JSON version does not change (a key is added).
- term, session_id and epoch come from the registered SDK banto conversation (`ask::banto_sdk_conv`). Exit 5 when
  there is none, when its session is not the caller's session, or when its host answers `GET /state` with another
  `session_id`. The mark is never dropped silently.
- A bare `--conv` takes `turn.text_uuid` of the host's `GET /state`, else `turn.assistant_uuid`; with neither (or no
  answer) it is exit 5 with the fix `bnt ask … --conv <uuid>`. A given uuid is checked for the 8-4-4-4-12 hex form
  (exit 2) and needs no turn from the host.
- A rerun of the same ask keeps the first ask's mark.
- Every ask JSON has the key `conv`: the mark, or `null`.
- The host side (task host-turn, `sdk-host/`): `/state` gains `turn = {input_id, assistant_uuid, text_uuid}`. The host
  resets it when it passes an input and sets it from top-level assistant messages; `text_uuid` only from messages
  with non-blank text.

### Guide changes

`share/docs/banto.md` gets one line under the ledger ask: write the question text first, then run `bnt ask … --conv`
in the same turn. Which bubble a bare `--conv` marks depends on what the banto wrote earlier in its own turn; `bnt`
cannot order the banto's text and its tool calls, and a hook cannot tell whether the text before the call was the
question. So it stays a guide line; the parts that can be checked (the session, the host, the uuid form) are checks in
the command.

## Options not chosen

- Mark every ask of an SDK banto automatically, without the flag: an ask run before its text would be marked on the
  tool call, and there would be no way to give the uuid or to leave the mark out.
- Store only the uuid: the UI could not tell which conversation and generation the bubble belongs to after a handoff
  or a restart of the banto.

## Unverified

- That the uuid matches the question bubble on a real host in this repository: measured only in the sibling tool. The
  tests here use the fake host in `tests/common/fakehost.rs`.
