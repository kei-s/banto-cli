# A bare `ask --conv` marks only the text of the turn

Date: 2026-12-06. PR: #TBD

## Context

A bare `bnt ask … --conv` asks the SDK host for the current turn (`sdk::host_turn`) and marks `turn.text_uuid`, the
last assistant message with text. When the turn had no text yet, it fell back to `turn.assistant_uuid`, the assistant
message of the tool call. A banto that ran `ask --conv` before it wrote the question text got that fallback, and the UI
showed the answer field under the tool call instead of under the question.

## Decision

- `conv_mark` (`src/ask.rs`) takes only `turn.text_uuid` for a bare `--conv`. With no usable `text_uuid` it fails with
  exit 5 (`Code::Guard`) and puts nothing in the ledger. Its Fix line says to write the question text in the reply
  first, then run the same ask again.
- The mark is still never dropped: the ask is refused, not put without the mark.
- `--conv <uuid>` is not changed. The host and `src/sdk.rs` are not changed; `turn.assistant_uuid` stays in the host's
  answer but `bnt ask` does not read it.

### Guide changes

- `share/docs/banto.md`, the `--conv` line under "How to ask": drop "an ask run before the text marks the tool call
  instead"; say that a bare `--conv` marks the last text of the turn and refuses with exit 5 when the turn has no text
  yet (write the question text, then run it again).
- Why it cannot be a command, a hook or a check: the command now refuses the wrong order itself. The guide only says
  how to read that refusal, so the banto does not take the exit 5 for a broken host.

## Options not chosen

- Keep the fallback to `turn.assistant_uuid`: the answer field shows in the wrong place, which is the fault this fixes.
- Put the ask without the mark when the turn has no text: breaks the rule that the mark is never dropped silently.
- Wait in `bnt ask` until the turn has text: the text never comes while the tool call waits, so it would only time out.

## Unverified

- How the real UI shows the answer field after the banto writes the text and runs the ask again (checked only with the
  fake host in `tests/sdk.rs`).
