# Local checks run only the lines of spec/expect.txt a change touches

Date: 2026-12-03. PR: (this PR)

## Context

`scripts/spec-changed` (docs/decisions/20261202-spec-changed.md) picked whole models: every line of
`spec/expect.txt` of a picked model ran in `scripts/spec-verify`. In a request that touched Mail, Slots and Approval
(the change of PR #16), that was 65 lines; Mail alone took over 15 minutes, and the local integration check took 30 to
45 minutes, over the 1200-second limit of a check. A local check that may take 20 minutes or more needs a way around
it before it starts. `.github/workflows/spec.yml` still checks every line on each pull request.

Also, `scripts/spec-verify` gave its own port to the Apalache server only on the `*Base` lines. `quint verify
--backend tlc` starts that server too, on the fixed port 8822, so two runs at once failed with "Address already in
use" on the TLC lines.

The time of each line, from the seconds `spec-verify` prints in the `spec` runs 46916912163, 46911815425 and
46904435733 on GitHub (2026-12-02; the largest of the three): every line together 2883 s; per model Mail 1153 s,
Approval 831 s, Slots 438 s, Wake 232 s, Handoff 145 s, JobLife 84 s. A few lines take most of it: ApprovalAll 518 s,
MailLeadRead 369 s, MailWorkerRead 226 s, SlotsTwoBase 203 s; most broken variants take 8 to 15 s. Lines run here
took about the same (MailBase 38 s, MailLeadWait 85 s, SlotsBase 73 s, against 35 s, 94 s and 82 s on GitHub). The
steps of `mise run spec` of one model took 10 s to 53 s here (Mail 32 s, Slots 12 s, Approval 35 s, Wake 53 s,
JobLife 10 s, Handoff 15 s; 157 s for all six).

## Decision

`scripts/spec-changed` keeps choosing the models for the steps of `mise run spec` as before (cheap), and now chooses
the lines of `spec/expect.txt` for `spec-verify` by these rules. `--list` prints each chosen line
(`<module> <instance> <result>`) with why; a run passes their instance names to `scripts/spec-verify`. The change is
the diff from the merge base of the base and HEAD to the working tree, plus untracked files.

1. A changed line of `spec/expect.txt` (old or new) picks that line. A line that went has nothing to check.
2. A changed `spec/<M>.qnt`: each changed line (old side and new side of the diff) belongs to the module it is in, or
   to the next module when it is between two (the comment above a module is that module's). This follows how the
   models are written: the model is the module `<M>`, and each instance is a module of its own after it that
   imports `<M>`.
   - A change only in instance modules picks the lines of those instances.
   - A change in the module `<M>` (or after the last module) is a change to the shared part: it picks only the
     `*Base` lines of M (the inductive check of the safety properties). The `pass` lines, the broken variants and the
     `# today:` lines are left to `spec.yml`.
   - When the shared part changed, the instance modules the change touched pick nothing more. A new `const` of the
     model changes the import of every instance (PR #16 changed all of them), so the instance rule would pick every
     line again. Rule 1 still picks the lines of new or changed variants.
3. A changed code file that only a glob of `spec/map.txt` matches picks no line: the model and its lines did not
   change, so `quint verify` gives the same result. The steps of `mise run spec` of its model still run (under a
   minute).
4. A change to the spec tooling, or a base it cannot compare with: as before, the steps of `mise run spec` for every
   model and no line.

The time under these rules, with today's line times and the spec steps measured here:

- (a) A change like PR #16 to the shared parts of Mail, Slots and Approval: the `*Base` lines MailBase 35 s, SlotsBase
  82 s, SlotsTwoBase 203 s, ApprovalBase 30 s (350 s), plus the new lines rule 1 picks. PR #16 added MailLandWait
  (178 s in its own `spec` run 46848627201), MailLandBlocksOnSync (21 s), MailLandMarksEarly, SlotsLandSlot and
  SlotsLandHandsBack (8 s each). The `pass` lines of Mail and Slots are about 2.9 and 1.5 times slower today than in
  that run, so the estimate is 520 s, 61 s, 14 s, 12 s and 12 s (619 s). With the spec steps of the three models (79 s):
  about 1048 s, under 1200 s.
- (b) A change to the shared part of every model at once: the `*Base` lines of all six (MailBase 35 s, WakeBase 28 s,
  JobLifeBase 25 s, ApprovalBase 30 s, HandoffBase, HandoffTermBase and HandoffSwapBase 60 s, SlotsBase and
  SlotsTwoBase 285 s; 463 s), with the spec steps of all six (157 s): about 620 s, under 1200 s.

On PR #16's own branch (`--list` on a copy of its diff) the rules pick its `*Base` lines and its five new lines; the
old rules picked 65 lines.

`scripts/spec-verify` now passes `--server-endpoint` with the port of the run to every line, the TLC lines too.

## Options not chosen

- A third column of instances in `spec/map.txt` (code file to instances): the code a broken variant stands for is
  the shared code of the model, so most files would list every instance; the map would grow and need its own check.
- Whole models as before: 65 lines and 30 to 45 minutes for the change of PR #16.
- The `*Base` and the `pass` lines for a shared change: with today's line times, a shared change to Mail and Slots
  picks 1171 s of lines (MailLeadRead 369 s, MailWorkerRead 226 s, SlotsTwoBase 203 s and others), with the spec steps
  about 1215 s, over 1200 s; with Approval too (ApprovalAll 518 s), about 30 minutes.
- Instance names that appear in the changed hunks: the instance modules are long imports of the same constants, so a
  hunk shows the constant, not the instance name; the module a line is in is as simple and does not miss.
- A time budget (pick lines until a number of seconds): the times change with the models and the machine, and the
  choice would no longer be the same on each run.

## Unverified

- That the bounded properties (the `pass` lines) and the broken variants still hold or break after a shared change;
  `spec.yml` checks them before a merge.
- The times of the new lines of a change like PR #16 with today's models (estimated above from the ratio of the
  `pass` lines, not measured). A change that adds a new `pass` line as heavy as MailLeadRead to several models can
  still go over 20 minutes.
- The times of the lines on other machines, or with other checks running at the same time.
