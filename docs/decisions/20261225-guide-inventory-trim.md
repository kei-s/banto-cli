# The guides hold only what bnt does not enforce or print

Date: 2026-12-25. PR: #<n>

## Context

Every guide in `share/docs/` is read in sessions of its role, and `banto.md` is sent again on every turn, so each
needless line costs tokens. An audit against an article on agent harnesses gave three points: prescribe steps only
where order or completeness matters; remove rules that a mechanism already holds; and say when delegation is worth it
(forced delegation raised cost by about 55% there). `lead-start.md` said to hand every investigation to a worker.

This goes on from 20261206-guide-size-trim.md and 20261208-guide-on-demand.md and does not undo them.

## Decision

Each bullet and paragraph of the 13 guides was put in one of four groups:

1. enforced: `bnt` or its hook refuses the wrong action, before any harm, and the refusal says the fix. Also what bnt
   does by itself, so that the role has nothing to do or decide.
2. printed: the role gets the same rule from `bnt` at the moment it needs it.
3. order or completeness matters and nothing enforces it.
4. judgment.

Groups 1 and 2 are removed, or cut to the part that is not covered. Groups 3 and 4 stay, in fewer words. A refusal with
no fix, a refusal after harm or after the user was asked, and a text that only another role gets do not count, so those
passages stay.

### Guide changes

The name in brackets is the one place relied on: the function that refuses or prints the rule. A later change that
removes that text must put the rule back somewhere.

**The delegation rule** (`lead-start.md`). "Hand investigations and reviews to workers too. Read yourself only the
reports, ..." is now: an investigation goes to a worker when it needs a worktree or runs commands that change
something, takes long, or can run beside other work; the lead does a small read-only lookup itself when it needs it for
the split, a brief, an answer or a decision, because a brief, a session and a report cost more than the lookup. Checking
a diff in depth stays with the reviewer, and code changes always go to a worker, because verify and merge check the head
of a worker's branch. Why it cannot be a command, a hook or a check: bnt does not see how long a lookup will take or
what the lead needs it for before the lead starts it, so the choice is a judgment.

The other lines added are shorter forms of lines that were there. They are in a guide because they are groups 3 and 4:
nothing in bnt can decide them today.

**All guides**: the path `~/.local/share/banto/bin/bnt` at every mention is now `bnt`, and `lead.md` and `banto.md` say
once that it means that path (the start texts of workers and reviewers say it too: `workers::worker_prompt`,
`workers::reviewer_prompt`).

**`lead.md`**

- The list of which guide belongs to which phase (`guide::lead_docs`, the `Guide: ` lines of `guide::render`)
- The language of user-facing text (`config::Config::user_lang_rule`, in the start text)
- No progress or reasoning on the screen (`config::Config::output_rule`, in the start text)
- MCP and Artifact steps are in next (`guide::allow_lines`)
- What land runs, `--timeout 1800`, and when to run it in the foreground (`guide::land_next` with `guide::LandRun::form`)
- Running wait or land again on `Not yet: ` (`wait::cache_return`)
- Exit 16, 12 and 11 of the slot queue and the gates (the fix of `loadgate::fail` and `loadgate::space_fail`, and of the
  verify that found no slot in `src/verify.rs`)
- When a wait with no target returns, and that a waiting lead gets no second signal (bnt does it: `src/wait.rs`)
- No `&` on wait and land (`pretool::deny_bg_wait_json`)
- Not running next or inbox again after a return (`workercmd::push_lead_next` for wait, `Land::finish` for land), and that
  the messages of a return count as read (`workercmd::emit_lead_messages`)
- The background wait after a question or final (`message::lead_post_step`)
- The list of what the hook stops for a lead, and which command to use instead (`pretool::leader_json` with the fixes of
  `pretool::check_publish` and `pretool::check_hc_press`). The rule not to reword a refused command is now written here;
  before, only `ask-rules.md` had it for the lead
- How to ask for the approval of a `[[guard]]` operation (`pretool::guard_gate`)
- Overlaps of shared things and exit 12 (`records::check_declare`)
- "Run `bnt worker` only for tasks next showed" is in `lead-start.md` as: do not move a task to an earlier wave only
  because `bnt worker` refuses it

**`lead-start.md`**

- How many tasks run in one wave (`guide::lead_next_of`, in the start phase)
- A later wave is refused, and what counts as finished (`workercmd::wave_gate`)
- Unlaunched briefs count, and a brief that breaks the format (`guide::lead_step`, `guide::bad_brief_lines`), and how
  to drop a brief (`guide::drop_hint`, in the line of each brief not launched yet)
- What a machine repo outside git does not have, and that only the SCOPE `Paths:` are backed up (`guide::lead_step`, the
  start phase, with `guide::nogit_line`)
- A task already launched cannot be dropped (`cmd_task_drop` in `src/cli/task.rs`)
- The exact form of an `ops.md` line and the refusal without one (`recordcheck::ops_fix`). The rule to write it right
  after the operation stays, because the refusal comes later

**`lead-workers.md`**

- How to look at a permission wait, cancel it and redo, also for a reviewer (`guide::blocked_next`)
- The limits of 2 reworks and 3 answers, and what counts (`workers::rework_tx`)
- Reading a question, answering it with rework, and a report with no STATUS line (`guide::step_line`)
- The commands for a stopped worker (`wait::idle_worker_hands`, `wait::gone_worker_hands`)
- The report message is a summary, and where the full text is (`workers::report_body`)
- Waiting until the worker has read a rework (`guide::step_line`, `Step::Unread`)
- A rework undoes the merged mark (`workers::reopen_merged`)
- cleanup withdraws unread messages by itself (`message::withdraw_for_removed_task`)
- Closing a verified task of a job with no integration branch (`guide::step_line`, `Step::Checked`, and the final-ready
  phase of `guide::lead_step`)

**`lead-merge.md`**

- What land does before and after the approval, and the hand-over with `finish hold` (`guide::land_next`, `pr_quiet` in
  `src/cli/land.rs`)
- Overlapping declarations do not stop the job: said once, in `ask-rules.md`
- Readers of the JSON version (`readers::gate_final`)
- Telling the banto that the approval was carried over (`sync::Carry::lines`, the `Tell: ` line of sync, automerge enable
  and land)
- The conditions for carrying an approval over (bnt decides: `flow::automerge_enable`, `sync::sync_in`)
- The commands for a failed check, a closed PR, a review or a comment (`guide::merge_wait_next`, `guide::feedback_step`)
- The serial merge of a repo without auto-merge, and no disable, sync, enable by hand (bnt does it:
  `flow::automerge_enable`, `sync::sync_in`)
- No enable or merge before the approval (`flow::automerge_enable`, `flow::merge_to_base`). `lead.md` keeps the rule that
  approval is only an answer with `--approve`

**`lead-install.md`**

- What to do on exit 5 (`guide::help_phase`, install). This guide sends the lead there for the steps

**`lead-finish.md`**

- Waiting only with `--wait-ok`, used up by one wait (`lifecycle::finish_wait`)
- The background wait in awaiting-final and waiting (`guide::lead_step`)
- The related record lines at the start: said once, in `lead-start.md`
- The paths and the form of the record lines of a job that is not a repo job (`guide::project_records_line`)
- The warning of finish for missing records (`recordcheck::stale_lines`)
- The form of next candidates: said once, in `lead-decision.md`
- finish stops the workers and closes the host (bnt does it: `workers::stop_workers`, `sdk::spawn_close`)

**`lead-decision.md`**

- The language of the body, with labels in English (`config::Config::user_lang_rule`)
- The details of the forms of `- Options:`, and the sections of a final and their order
  (`decisions::parse` with `decisions::FORMAT_FIX`; nothing is posted). For a final, `Land::draft` in `src/cli/land.rs`
  gives the skeleton first. The form of one decision stays in one line: every question needs it, and a lead that does
  not know it pays one refused post and one more turn each time
- What the UI shows from an approval (no rule for the lead). That bnt also reads `--approve X` in an option stays
- Which list items to ask about and what to do for the others (`config::Config::ask_block_for`)
- Readers of the JSON version (`readers::gate_final`)
- The `- MCP fallback:` line (`records::mcp_cli_final`)
- The question of a scratch final (`guide::lead_step`)
- The PR before the final (bnt does it: `Land::integrate` in `src/cli/land.rs`)
- Do not run `git log <SHA>..origin/<base>` by hand (next already shows the progress of base; running it does no harm)

**`worker.md`**

- Items of the list that are not asked (`config::WHEN_REMOVED_WORKER`)
- The whole `## Report` section: the template, the fields to write, the report step, where to run it and why
  (`guide::worker_next`)
- The list of what the hook denies, the approval gate, and the two scratch rules (`pretool::deny_json`,
  `pretool::guard_gate`, `pretool::worker_refuse_write`, `roallow::Refusal`)
- The message ID of ask-delete in ASSUMED (`askdel::cmd_ask_delete`)
- No progress or reasoning on the screen (`config::Config::output_rule`)
- Do not copy the end of the VERIFY log (`guide::worker_next`: bnt writes `## VERIFY` itself)

**`reviewer.md`**

- What to read, the four kinds of findings, the form of a finding, and the VERDICT line (`guide::reviewer_next`)
- Unread messages and an earlier attempt (`workers::report_tx`)
- The reminder at the end of a turn (bnt does it: the Stop hook in `src/hook.rs`)
- No pkill, killall or yes (`pretool::deny_procs_json`)
- The list of what the hook denies and the approval gate (`pretool::deny_json`, `pretool::guard_gate`)
- No progress or reasoning on the screen (`config::Config::output_rule`)

**`ask-rules.md`**

- How items are removed and who gets the list when (`config::help_ask_rules`)
- The language rule (`config::Config::user_lang_rule`); asking about SCOPE is said once, in `worker.md`
- What the approval gate does for each role (`pretool::guard_gate`)
- declare adds to the declaration, and `--replace` (the usage in `bnt help`); which overlaps stop
  (`records::check_declare`)

**`brief.md`**

- The place of the brief (`guide::lead_step`, start)
- One line for VERIFY, SETUP, MODEL and WAVE (`brief::parse` with `brief::format_fix`)
- No pipe without pipefail (`briefcheck::verify_pipe_refusal`)
- What verify shows at its end (`src/verify.rs` prints it)
- The size of a brief, and that the worker does not read other records: said once, in `lead-start.md`

**`banto.md`**

- Which agent can run which start, exit 2 and 13 (`agent::may_run`)
- Full text of the list in inbox (`config::Config::ask_block_for`)
- close is only for held jobs, `bnt post stop` for a running one, and reopen refuses a live lead (`src/lifecycle.rs`)
- When the banto wakes, how it handles a merge-in after the approval, and where leads write pitfalls and decisions (no
  rule for the banto; the meaning of `approval carried over` stays)
- The reasons of a held PR's wake (`src/heldpr.rs` prints the line with `bnt reopen <job>`)
- The banto home and its warning (`handoff::home::cwd_warning`)
- Permission mode auto (`banto_mode_warning` in `src/agent/claude/mod.rs`)
- `--artifact` for Artifacts and Claude Docs (`guide::help_phase`, start, to which this guide sends the banto)
- No start while paused (`pause::refuse_start`)
- `bnt inbox` on a wake (`hook::wake_reason`)
- The load and free space gates and `--force` (`loadgate::fail`, `loadgate::space_fail`)
- Bundled infos and `done --digest` (`cmd_inbox` in `src/cli/inbox.rs`)
- A declaration info needs an answer before done (`message::done`)
- `--wait-ok` or `--no-wait` in the answer to a final (`message::post_answer`; nothing is posted)
- What wakes the banto (bnt does it: `message::wakes_banto`)
- New backlog candidates, keep and drop (`backlog::unseen_line`)
- The next-steps check (the Stop hook, `src/nextcheck.rs`)
- The handoff memo and `/clear` (`handoff::memo_reason`), and what to do on a wake (`handoff::wake`)
- Edit and Write only for briefs, memos and handoffs (`pretool::banto_refuse`)
- "Billing and the like cannot be approved by delegation": the config takes only the kinds of `DELEGATE_APPROVALS`
  (`src/config.rs`: pr, merge, install), and the banto answers by delegation only where `delegate::offer_line` offers it
- Stray workers (the `Stray workers:` line in `src/cli/show.rs`)
- The changed delegation config (the Stop hook, `src/apprnotice.rs`)

The approval routes stay in a shorter form, because a wrong route is refused only after the user was asked.
`banto-recover.md` is unchanged: its steps are for when bnt is broken, so nothing can print them, and their order matters.

Rules that bnt prints only under a condition stay in short form, because the condition can be false when the role needs
the rule:

- `worker.md`: see a new test or check fail before the change. `guide::worker_rules` prints it only when ACCEPTANCE has
  the word "test" or "tests"; 20261209-scope-failing-test-rule.md relies on this guide for the other cases.
- `lead.md`, `worker.md`, `reviewer.md`: reports and questions go by message and files, not on the screen.
  `config::Config::output_rule` gives nothing when `[output] narration` is true.

Statements that were wrong and are fixed:

- `lead-start.md` told the lead to start research as kind machine or repo when it writes the brief. The kind is set by
  `bnt start`, which only the banto runs; the lead now asks the banto.
- `reviewer.md` told a reviewer to raise a refused operation "in the form of STATUS: BLOCKED". `bnt report` refuses a
  reviewer's report without a VERDICT line (`workers::report_format_problem`); the request goes below a needs-fix line,
  because after OK `bnt land` goes on to the merge and does not stop for the lead to read it.
- `lead.md` gave a list as all that the hook stops for a lead. It left out other agents, file writes by the shell and MCP
  tools.
- `lead-workers.md` said to look at the marks of verify when land stops with `Stopped: rework`. Out of scope and
  Unchecked words do not stop land; the marks are also in the `Tasks:` lines of the final draft.
- `lead-merge.md` did not name the merge-base phase, which points to it.
- `banto.md` said to read "the skill" again after a wake. There is no skill; the banto home loads the guide.

Bytes (`wc -c share/docs/*.md`):

| guide | before | after |
|---|---|---|
| `ask-rules.md` | 2946 | 1718 |
| `banto-recover.md` | 2944 | 2944 |
| `banto.md` | 19640 | 10475 |
| `brief.md` | 4331 | 2644 |
| `lead-decision.md` | 6348 | 3268 |
| `lead-finish.md` | 3761 | 1572 |
| `lead-install.md` | 1443 | 957 |
| `lead-merge.md` | 3179 | 830 |
| `lead-start.md` | 4135 | 2192 |
| `lead-workers.md` | 5444 | 1877 |
| `lead.md` | 8777 | 3277 |
| `reviewer.md` | 2747 | 1236 |
| `worker.md` | 5868 | 2713 |
| total | 71563 | 35703 |

### Output of bnt

The same groups were used for what bnt prints to the agents. Cut: a sentence that repeats a refusal which itself says the
fix, a sentence that stands twice in one output, and an explanation of bnt's inside that changes nothing the reader does.
Kept: every fix of a refusal, the always-ask list, the approval rules, the output rule, the one land or wait in the
background, and every text named above as the place a guide relies on. Exit codes, JSON, the ledger and the step next picks
did not change.

By function:

- `guide::help_phase`
  - `start`: the separate `--rollback` step (it is in the argument rules of the same text), what carries over on reopen, and
    stray workers (`src/cli/show.rs` prints the command)
  - `queue`: which exit code a second start, cancel or hold gives (the refusal says it), what is recorded in events, and when
    the watcher does not wake
  - `worker`: the checks bnt worker makes on a brief, how it makes the worktree, the steps of a permission wait and of a
    BLOCKED report (`guide::blocked_next`, `guide::step_line`), and the worker's rules (`guide::worker_next` and
    `guide::worker_rules` print them)
  - `verify`: uncommitted changes (the refusal shows the paths), and what to look at and write in a rework
    (`lead-workers.md`)
  - `reviewer`: the kinds of findings (`guide::reviewer_next` tells the reviewer) and reports of an earlier attempt
    (`workers::report_tx` refuses them)
  - `merge`: the `ops.md` line (`recordcheck::ops_fix`) and the refusals of merge and `--to-base`
  - `pr`: the results of a PR wait (`merge-wait` has them) and the install steps (`install` has them)
  - `merge-wait`: the PR states that return, the steps inside sync, and telling the banto of a carried approval
    (`sync::Carry::lines`)
  - `install`: the checks inside the install and the names of its history rows
  - `installed`: the content of the info (`lead-install.md`) and what to do when bnt does not work (`install` has it)
  - `finish`: the refusals of `post final` and of unread messages, the progress of base (`lead-decision.md`), the readers of
    the JSON version, the places of the project records, and which folders are deleted when
- `guide::land_next`: that land shows the messages at its end (`lead.md` says how to read a return)
- `guide::lead_step`: which brief fields are copied to the task table; the wait after exit 16 and the pointer to `help pr` in
  final-ready (land runs those steps, and a refusal by hand shows the wait)
- `guide::step_line`: that the messaged report is a summary (`workers::report_body` ends with the path of the full text)
- `guide::limited_next`, `guide::to_base_next`, `guide::install_next`: lines that said the same as the `Next: ` line below
- `guide::install_after`: telling the result, which the `Next: ` line says
- `guide::merge_wait_next`: the info on a carried approval, and how the serial merge is run (land runs it)
- `guide::allow_lines`: what to do on the answers "fix and relaunch" and "stop" (`mcpcheck::gate_lines` prints them then)
- `guide::render`: "the rules for this phase" on each `Guide: ` line
- `guide::worker_next`, `guide::worker_rules`: how the slot queue works, that bnt writes a pass to the ledger, "run VERIFY
  too" (the report step holds it), and what VERIFY looks at outside git
- `config::Config::ask_block_for`: when all items not asked have the same behavior (always for a worker or reviewer), the
  heading says it once; before, each item repeated it
- `pr_quiet` in `src/cli/land.rs`: the list of PR states that wake the banto

Lines added so that a guide passage could go (each is shorter than the passage and is printed only in its case): the drop
command of a brief not launched, the cleanup of a verified task without an integration branch, the machine job outside git
in the start phase, the Fix of `pretool::banto_refuse`, and "do not run next or inbox again" in `Land::finish`. The carried
approval needed no new line: `sync::Carry::lines` already ends with a `Tell: ` line in every case.

Fixed: the approval gate (`pretool::guard_gate`), the scratch allowlist (`roallow::Refusal`) and the Stop hook
(`hook::unreported_reason`) told a reviewer to report `STATUS: BLOCKED`, which `bnt report` refuses from a reviewer. They now
say to report `VERDICT: needs-fix (N)` with the request below it (`pretool::reviewer_raise`).

Not done, because they change behavior and not only text:

- A warning when a decision has no approval kind, or when the recommendation matches no option
- Refusing relative links before posting
- Refusing line numbers, terminal ids and unusable `Paths:` words before launch

Bytes of `bnt help <phase>`, in a throwaway HOME and state root:

| phase | before | after |
|---|---|---|
| `start` | 2655 | 1933 |
| `queue` | 2952 | 1898 |
| `worker` | 3051 | 1096 |
| `verify` | 1617 | 890 |
| `reviewer` | 1072 | 573 |
| `merge` | 2221 | 1524 |
| `pr` | 3321 | 1734 |
| `merge-wait` | 3082 | 2298 |
| `install` | 2552 | 2098 |
| `installed` | 1261 | 799 |
| `finish` | 3642 | 1851 |
| `stuck` | 704 | 704 |

Bytes of `bnt next`, in the same place (paths shortened to `HOME`):

| role and state | before | after |
|---|---|---|
| worker, phase work | 1200 | 1061 |
| lead, start | 430 | 318 |
| lead, start with a brief not launched | 307 | 324 |
| lead, start, machine outside git | 430 | 615 |
| lead, a worker is working | 434 | 376 |
| lead, a report came | 527 | 365 |
| lead, all merged (final-ready) | 818 | 505 |
| lead, scratch, one task verified | 259 | 262 |
| lead, scratch, all verified (final-ready) | 725 | 725 |

Some outputs grew: they now hold a line that a guide held for every job.

## Options not chosen

- Cut to a target percentage: a rule that nothing else holds would go too.
- Keep the forced delegation and only shorten it: the cost is in the extra session, not in the words.
- Remove a rule wherever the hook covers a part of it: the hook matches words and cannot see inside scripts, so the rules
  on permission prompts, rewording, approvals and external text stay.
- Remove passages that need a new output line first: the passage stays until bnt prints the line.

## Unverified

- Whether leads post a final in the right form as often without the list of its sections. A wrong form costs one more
  turn, and nobody is asked.
- Whether leads do more small lookups themselves, and what that saves.
- The tokens saved in real sessions; only the bytes were measured.
