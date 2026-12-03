# Fixes for five problems of a dry run (issue #18)

Date: 2026-12-03. PR: (this PR)

## Context

A dry run found five problems (issue #18):

1. In a job of kind scratch or external, the lead's `bnt verify <task>` ran VERIFY in the empty `jobs/<job>/wt/<task>`
   folder, so it failed where the worker's check had passed.
2. `WAVE: 0` in a brief was refused with `WAVE: takes an integer 1 or more (0)`, but the template in
   `share/docs/brief.md` did not say the range, nor that a brief without `WAVE:` is wave 0.
3. The help did not say when `--approve discard` is needed, while it did for merge, install and pr.
4. `bnt start` ended with exit 5 after 40 seconds when Claude Code quit at its trust prompt, and nothing recorded why.
5. `bnt reopen` refused a lead terminal in which only a shell was left (exit 4, "live"), and a wake-up notice was typed
   into that shell as a command.

## Decision

1. For jobs of kind scratch or external, `bnt verify <task>` (lead and worker) runs VERIFY with cwd `jobs/<job>`
   (`verify_dir` in `src/workers.rs`, called from `verify_in` in `src/workercmd.rs`). Kinds repo and machine keep the
   worktree.
2. `WAVE: 0` is still refused. The error and the format fix say that no `WAVE:` is wave 0, and the template line of
   `share/docs/brief.md` says the value is an integer 1 or more and that no `WAVE:` is wave 0.
3. The flow approvals (`FLOW_APPROVALS` in `src/message.rs`) are now a table: the `--approve` value, the always-ask
   item that makes the commands require it (none for install: always required), the commands that check it, and what
   it lets through. `bnt help ask-rules` prints an "Approvals" section from this table, so a new approval cannot be
   left out of the help again. discard: needed for `bnt cleanup --discard` of a task not merged when data-delete is in
   the always-ask list, and it cannot go with other approvals. The table row of `share/docs/ask-rules.md` names the
   `--approve` value next to each command.
4. While `bnt start` waits for the agent, when the agent's quit words are on the screen (`TrustPrompt::quit_mark`;
   Claude Code "isn't trusted"), the wait ends at once and types nothing more. The exit-5 error says what was last
   seen (trust-dialog, agent-gone or other) and the hand step to trust the folder, and an events row (op
   `boot-stuck`: what was seen, the last hc state, the message and a screen tail of at most 300 characters) is
   written. The 40-second limit is unchanged.
5. `bnt reopen` decides by the live agent (`hc::presence`): Shell only with evidence (the trust quit mark, or the last
   non-empty line is a shell prompt with no Claude Code frame); otherwise Agent, and reopen refuses with exit 4, whose
   Fix line now says `hc kill <term>` and then reopen. A Shell terminal is killed and removed after the reopen
   transaction and rebuilt. Delivery types into the terminal only when the input box is on the screen; a missing box
   or a failed `hc read` gives `Delivery::Deferred` (the existing word). SDK leads and codex keep the old behavior.

Spec: no model changed. Only the folder of the VERIFY command changed (1); the approval logic is the same and only the
help is generated (3); Mail.qnt's push already requires a live agent and JobLife.qnt's live means the lead can act,
so only comments changed (5). No K was raised.

### Guide changes

- `share/docs/brief.md` (problem 2): the template line `WAVE:` is replaced, not added. The template is what the lead
  reads before writing a brief; `bnt worker` already checks the value, and the template is the only place that tells
  the range before the check refuses it.
- `share/docs/ask-rules.md` (problem 3): the existing table row of the enforced approvals names `--approve merge`,
  `--approve pr` and `--approve discard` (and that discard cannot go with others) next to the commands. The check is
  already a command (`bnt cleanup --discard` and the others exit 5, `bnt post answer` refuses discard with another);
  the row is the table of what bnt enforces, and the full list comes from `bnt help ask-rules`.

## Options not chosen

1. A brief-check warning on a relative path in VERIFY: it leaves the worker and the lead running in two different
   places. Fixing scratch only: external has the same fault.
2. Accepting `WAVE: 0`: two ways to say one wave.
3. Prose in each guide about discard: it can drift from the list of approvals again; the help is generated instead.
4. Deciding only by the hc status: the status is null also before Claude Code reports. Changing the keys sent to the
   trust prompt without seeing the real cause.
5. Deciding by the hc status only; a new delivery word; killing the terminal before the reopen transaction.

## Unverified

1. A worker that runs VERIFY by hand in its Bash tool still starts in `wt/<task>`.
3. Whether other guides (lead, banto) should point to the "Approvals" section of `bnt help ask-rules`.
4. Why Claude Code chose "No, exit" in the first place (possibly `down` was lost before its input was ready). codex
   has no quit mark. The screen tail is stored as is.
5. The real hc output after Claude Code exits. A Claude Code end screen left above the shell prompt counts as Agent
   (reopen refuses; the Fix line covers it).
