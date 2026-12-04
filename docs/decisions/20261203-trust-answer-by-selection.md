# Answer the trust prompt by the selection on the screen

Date: 2026-12-03. PR: #46

## Context

`bnt` answered Claude Code's folder trust prompt with `hc keys <terminal> down enter`, and sent the same keys again every two rereads (about 4 s) while the prompt stayed. Measured on a real terminal on 2026-12-03 (Claude Code 2.1.335, hc 0.1.22): the prompt lists "No, exit" first and "Yes, I trust this folder" second, the cursor starts on "No, exit", down wraps (Yes, then down, is No), and number keys do nothing. Right after the prompt shows, the enter is lost (5 of 5 times) while the down works. The resend's down then moved the cursor back to "No, exit", and the next enter quit Claude Code with "Claude Code didn't start because this folder isn't trusted." (issue #18, problem 4). A later check on the same day found that the first down is often lost too: with `down enter` as the first send, 2 of 5 runs quit at once (the enter landed on "No, exit").

## Decision

- `TrustPrompt` in `src/agent/` holds a `TrustAnswer`: `Enter` (Codex: the trust choice is under the cursor from the start) or `Select { selected }` (Claude Code: `selected` is `❯ Yes, I trust this folder`, the trust choice with the cursor mark).
- For `Select`, `wait_started` sends only `down` while the screen does not show `selected`, and only `enter` when it does. A resend reads the screen again and follows the same rule; `down enter` is never sent together, so a lost enter cannot leave an extra down.
- A new selection counts as a new screen for the resend rule, so the enter goes out on the first reread that shows "Yes" selected, not two rereads later. Another down, or another enter on the same screen, waits the two rereads as before (a slow redraw must not make two downs, and an enter that took must not land on the next prompt).
- The added-folder prompt keeps `down enter` (not changed here).

## Options not chosen

- Keep `down enter` and wait longer before the first answer: the time an enter is lost is not known, and a slow machine would still lose it.
- Send `down` only once and then only `enter`: if the down is lost, enter quits on "No, exit". Reading the screen covers both lost keys.
- A number key for the choice: Claude Code ignores number keys at this prompt.

## Unverified

- That a redraw after `down` always shows within two rereads; if it does not, a second `down` moves the cursor back to "No, exit" (then the next reread sends `down` again, and enter only once "Yes" shows).
- The key sequence on a real terminal (checked only with the fake hc in the tests).
