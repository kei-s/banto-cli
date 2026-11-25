# banto at a glance

What `bnt` is, its roles and words, and the flow of one job. How to install it is in [install](../how-to/install.md);
the diagram of the roles is "How it works" in the [README](../../README.md#how-it-works). The source of truth for how
to use it is `bnt help` and the guides it ships (`share/docs/*.md`; after an install they are in `~/.local/share/banto/`).

## What it is

A ledger and a command line (`bnt`) for running many coding agent sessions and handing work to them, each in a
terminal of `hc` (herdr-core) or in an Agent SDK host. `[agent] kind` selects the agent; the supported agents are
listed at the top of the [README](../../README.md). Two ideas shape it: the chief of staff model,
and agents that work together through commands, which keeps the token overhead small.

### The chief of staff model

The user talks only to the banto, which plays the chief of staff. The banto passes a job to a lead; the lead splits
the job into tasks, has workers do them, and takes the result through integration, PR, merge and install. Only
judgments that are hard to undo (merge, install, publishing, deletion, billing and the like) go to the user, as a
question with options and a recommendation, and only an answer with `--approve` is read as an approval.

### Agents work together through commands

The agents do not read each other's conversations or screens. Every exchange is a `bnt` command that reads or writes
the ledger (SQLite), and each agent gets only what its role needs:

- A message is a row in the ledger. The agent it is for gets one short line typed into its terminal
  (`bnt new message: question 12. Read it with bnt inbox`) and reads the messages sent to it with `bnt inbox`. An
  info that does not need the banto at once does not wake it; the next `bnt inbox` shows such infos as one line.
- A worker's start text holds its brief and its next step, so it starts without reading anything else; its guide
  (`worker.md`) is for when it is in doubt. A reviewer's start text holds the brief and what to review.
- A worker answers with a report of fixed sections (STATUS, VERIFY, ASSUMED, CONCERNS, QUESTION).
  `bnt report --verify-log` writes the exit code and the end of the VERIFY log into it, so the worker does not copy
  the log.
- A lead starts from its core guide (`lead.md`) and its inbox. `bnt next` answers with a `Phase:` line, a few lines
  of grounds and one `Next:` line, and names the guide of a phase (such as `lead-merge.md`) only when that phase
  starts.
- `bnt wait` returns when something the agent waits for happens (a message, a change on a worker's terminal, the end
  of a verify), so an agent does not read a terminal's screen to see whether a worker has finished.

So the context of each agent holds its own work and short `bnt` outputs, not the conversations of the other roles.
The token use has not been measured; this is what each agent reads, not a measured saving.

A step that would break if an agent forgot it is a `bnt` command, a hook or a check, not prose (see "Deterministic
first" in [AGENTS.md](../../AGENTS.md)).

## Roles

| role | who | does | does not |
|---|---|---|---|
| user | a person | talks to the banto about a job; answers questions and gives approvals | — |
| banto | the agent session of an `hc` terminal or of an Agent SDK host (one) | starts a job with `bnt start`, brings the lead's questions and results to the user, and returns the answers with `bnt post answer` | code, git or the work itself (an investigation is a job too) |
| lead | one agent session per job | splits the job into tasks, writes the briefs, launches the workers, checks the reports, and takes the job through integration, PR, merge, install and cleanup | ask the user directly (it goes through the banto) |
| worker | one agent session per task, in its own worktree | builds what the brief says, runs VERIFY and writes a report | push, PR, merge, changes outside the scope |
| reviewer | the agent session of a task with `REVIEW: yes` | reviews the worker's change and returns a VERDICT | fix (the worker fixes) |
| ui | a separate screen app (the UI app) | reads the JSON of `bnt status`, `bnt show` and `bnt queue list`; writes only answers that need no approval and pauses | give an approval |

## Words

The form of each word in code, the ledger, JSON and file names is in [i18n-glossary.md](../contributing/i18n-glossary.md).

| word | meaning |
|---|---|
| ledger | `~/.local/state/banto/banto.db` (SQLite): jobs, tasks, messages, terminals and events. Only `bnt` writes to it |
| message | a note between roles: question (asks for a decision), info, final (the job is done), answer, request, stop, report and rework (work sent back) |
| job | one thing the user asks for. One lead works on it. The kind is repo (the default), machine, scratch or external |
| task | one unit of a job, with one brief and one worker. Its branch is `banto/<theme>--<task>` |
| wave | the tasks that run side by side. The next wave starts after the previous one (`[limits] wave_parallel`) |
| decision | a place in a question or final where the user chooses: the options, the recommendation and the approval it needs. The banto asks one at a time |
| always-ask | the kinds of judgment always asked of the user (external-publish, data-delete, main-merge, claude-home-deploy, billing, secrets-perms and more). By default every kind is asked: `bnt help ask-rules` and `[ask]` of the config |
| approval | the user's yes to a merge, install, PR or discard. Only `bnt post answer <ID> --approve merge,install` is read as an approval; an answer in words is not |
| brief and report | `briefs/<task>.md`, which the lead gives the worker (GOAL, SCOPE, ACCEPTANCE, VERIFY and more), and `reports/<task>.md`, which the worker returns (STATUS, the VERIFY result and more) |
| install and version | replacing the installed `bnt`. `bnt self install` (from a release, or after `scripts/install.sh` built a commit) switches only after the smoke test and the ledger copy check pass. A version is the short git hash (`bnt version`); versions stay in `~/.local/share/banto/releases/`, and `bnt-rollback` puts one back |

## The flow of one job

1. The user talks to the banto. The banto starts the job with `bnt start`, and a lead starts.
2. The lead splits the job into tasks (`bnt task`), writes the briefs and launches the workers with `bnt worker <task>`,
   one wave at a time.
3. A worker builds in its worktree, runs VERIFY and reports with `bnt report`. With `REVIEW: yes`, a reviewer
   (`bnt reviewer <task>`) checks the change.
4. The lead checks the report (`bnt verify`), sends it back if it does not pass (`bnt post rework`), and merges it into
   the integration branch if it does (`bnt merge`).
5. When a decision is needed, the lead posts a question; the banto asks the user and returns the answer (the ui screen
   can answer too).
6. The lead creates the PR (`bnt pr create`) and, after the user approves the merge, turns on auto-merge
   (`bnt automerge enable`). For the banto-cli repository, it installs after the install approval.
7. The lead posts a final and closes the job (`bnt finish`); the banto tells the user the result in one sentence.

The step for each phase comes from `bnt next` (from the caller's role and the ledger) and `bnt help <phase>`.

## Approval delegation and the approval core

An approval can be delegated within a range set by `[[delegate]]` in the config (`--via delegated`). Even then, `bnt`
refuses when the integration diff touches the approval core (the files that handle approvals). The built-in table
`delegate::CORE_PATHS` knows only banto-cli. For another repository, such as the UI app, the `[[delegate]]` element
lists that repository's core in `core`; without it nothing protects the core there.
