# Make the banto's guide shorter and move the ask-rules table out

Date: 2026-12-06. PR: #104

## Context

`share/docs/banto.md` is loaded by memory import (`@banto.md` in the banto home's instructions file, copied by
`src/handoff/home.rs`) into every banto session and is sent again every turn. A measurement over the job reports of
2026-11-22..12-06 (1,412 sessions) found:

- banto.md was 27,204 B, about 6,800 tokens per session, and a banto session has a median of 174 turns.
- `## Decisions` was 20.1 KB of it. The start arguments (807 B), "Parallel or serial" (2,529 B) and the queue bullet
  (1,238 B) repeat `bnt help start` and `bnt help queue`; `bnt start` refuses bad arguments with exit 2 and a Fix line,
  and the banto ran `help start` in 15 of 22 sessions.
- `## When bnt does not work` (2,789 B) was used in 1 of 22 sessions (`bnt-rollback`).
- The ask-delete and UI-answer bullets (about 1,000 B) were used in 1 of 22 sessions.
- `share/docs/ask-rules.md` (13,179 B) is not loaded by anything, only linked. Its table of what bnt stops and what it
  only requests is 10,086 B. `## Always ask` (1,551 B) repeats SessionStart and `bnt help ask-rules`.

## Decision

Move text that a command already prints, or that is read rarely, out of banto.md and ask-rules.md. bnt's behavior does
not change, except that `bnt help stuck` names the new recovery guide.

### Guide changes

- `share/docs/banto.md`, `## Decisions`: the start arguments, "Parallel or serial" and the queue bullet become one line
  that sends the banto to `bnt help start` and `bnt help queue`. Why: those commands print the same rules, and
  `bnt start` and `bnt queue add` refuse bad arguments with exit 2 and a Fix line. One more line keeps what the two
  helps do not say: `bnt branch-rule` before `--branch`, `--mcp` and `--artifact` cannot be added later, `--surface`,
  and that jobs that touch only `~/.claude`, and merges and installs of the same repo, may run side by side while a production deploy outside
  `scripts/install.sh` and its rollback are serial. The declaration-info bullet now points to `bnt help start`
  instead of the removed "Parallel or serial".
- `share/docs/banto.md`, the ask-delete bullet: shortened to one line. The question body of `bnt ask-delete` already
  carries the block, the size, the reason, the options and "Approval: none", but it does not say that the banto never
  runs the block.
- `share/docs/banto.md`, the UI-answer bullet: shortened to one line. bnt prints nothing to the banto when the user
  answers on the UI (the answer is done and not in inbox), so the banto still needs that line.
- `share/docs/banto.md`, `## When bnt does not work`: the steps move to the new shipped guide
  `share/docs/banto-recover.md` (`names::BANTO_RECOVER_DOC`, installed next to banto.md by `src/bundle.rs`).
  banto.md keeps one line that says to read it with cat, and `bnt help stuck` names it too. Why a separate file: the
  steps are read only when bnt is broken, so they cannot be a command's output, and they do not need to be in every
  turn.
- `share/docs/ask-rules.md`: the table `## What bnt stops with a mechanism and what it only requests` moves to
  `docs/contributing/ask-rules-enforcement.md` (not shipped); ask-rules.md keeps one line that points to it for
  people who build bnt. Why: it is a record of where the holes are, used when building bnt, not a rule an agent
  follows. Under `## Always ask`, the lines that `bnt help ask-rules` prints (removing an item in the config, what a
  removed item does, the list wins over CLAUDE.md, approval is only an answer with `--approve`) are dropped, and the
  first line says the command prints them.
- `share/docs/worker.md`, the first bullet of `## Don't`: it pointed workers to the ask-rules table, which is no
  longer shipped. It now says to keep yourself the rules that bnt does not stop by a mechanism. Why: the table is for
  people who build bnt; the worker needs only the rule, not the list.
- `src/delegate.rs`: `share/docs/banto-recover.md` joins `share/docs/banto.md` in the delegation approval core, so a
  change to the moved recovery steps still cannot pass by delegation.

## Options not chosen

- Keep the moved text and only shorten the wording: saves little; the rules would still be in two places.
- Embed the recovery steps in the binary: they must be readable when the binary is broken.
- Copy `banto-recover.md` into the banto home next to banto.md: not needed; it is read with cat from the installed
  place, and `bnt-rollback` restores every installed `*.md`.

## Unverified

- Whether the banto reads `bnt help start` before a start as often as it needs to without the text in banto.md
  (the measurement saw it in 15 of 22 sessions).
- The token saving in real sessions (banto.md went from 27,204 B to about 20,600 B in this change).
