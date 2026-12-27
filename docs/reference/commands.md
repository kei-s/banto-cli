# Where the commands live

A map from each `bnt` command to the code that runs it, for reading and fixing the code. How to use a command is in
`bnt help` (all commands), `bnt help <phase>` (the steps of a phase) and the guides in `share/docs/`; this page does
not repeat them.

`src/main.rs` calls `cli::main`, which parses the first word once into `cli::Cmd` and hands the rest to the handler
below. A handler parses its own arguments into typed values (for example `startargs` for `bnt start`) and calls plain
functions for the decisions.

| group | commands | role | code |
|---|---|---|---|
| self | `bnt version`, `bnt whoami`, `bnt doctor`, `bnt help` | anyone | `src/cli.rs`, `src/cli/misc.rs`, `src/cli/doctor.rs`, `src/configview.rs` |
| next step | `bnt next` | anyone | `src/guide.rs` (`guide::cmd_next`) |
| messages | `bnt post`, `bnt inbox`, `bnt done`, `bnt withdraw`, `bnt show` | by kind | `src/cli/post.rs`, `src/cli/inbox.rs`, `src/cli/show.rs`, `src/message.rs`, `src/messageview.rs`, `src/decisions.rs` |
| ledger questions | `bnt ask` | banto, ui | `src/ask.rs` (`ask::cmd_ask`) |
| permission prompts | `bnt perm answer`, `bnt perm list`, `bnt show p<N>` | ui (answer), anyone (list, show) | `src/cli/perm.rs`, `src/perm.rs` |
| state | `bnt status` (`--json --follow`: stays open and prints each change, [the status stream](machine-codes.md#the-status-stream)), `bnt events` | anyone | `src/cli/show.rs`, `src/follow.rs`, `src/jsonout.rs`, `src/alarm.rs`, `src/events.rs` |
| life of a job | `bnt start`, `bnt reopen`, `bnt close`, `bnt finish`, `bnt task`, `bnt note`, `bnt declare` | banto (start, reopen, close), lead | `src/cli/start.rs`, `src/cli/finish.rs`, `src/cli/task.rs`, `src/lifecycle.rs`, `src/launch.rs` |
| queue and backlog | `bnt queue`, `bnt backlog` (`add`, `list`, `keep`, `drop`, `close`, `checked`, `hold`, `unhold`), `bnt pause`, `bnt resume` | banto, lead (backlog add, hold, unhold) | `src/queue.rs`, `src/backlog.rs` (the hold's wake: `backlog::wake`, called from `src/wake.rs`), `src/pause.rs` |
| workers | `bnt worker`, `bnt reviewer`, `bnt report`, `bnt verify`, `bnt wait` | lead, worker, reviewer | `src/workercmd.rs`, `src/workers.rs`, `src/verify.rs`, `src/wait.rs` |
| VERIFY slots | `bnt slot` | anyone | `src/slot.rs`, `src/slotq.rs` |
| integration and PR | `bnt merge`, `bnt cleanup`, `bnt pr`, `bnt automerge`, `bnt sync` | lead (cleanup --stray and --sweep-done: banto) | `src/flowcmd.rs`, `src/flow.rs`, `src/sync.rs` |
| asking about everything | `bnt go` (the state), `bnt go off [--job <job>]`, `bnt go on [--job <job>] --said '<words>'` | anyone (the state), banto, ui, lead for its own job (off), banto (on) | `src/askall.rs`, `src/flow.rs` (the auto-merges it turns off) |
| what went on without asking | `bnt digest` (read-only: the last digest again). The banto gets one with the user's first message of a local day, from the hook `user-prompt` | anyone | `src/digest.rs`, `src/hook.rs` |
| branch rule | `bnt branch-rule` (read-only: the branch rule lines of a repository's docs and the branch name patterns of its GitHub rulesets) | anyone (the banto before `bnt start --branch`) | `src/cli/branchrule.rs`, `src/branchrule.rs` |
| MCP check | `bnt mcp check` | lead | `src/mcpcheck.rs` |
| delete request | `bnt ask-delete` | lead, worker | `src/askdel.rs` |
| banto | `bnt banto register`, `bnt banto start --sdk`, `bnt banto handoff`, `bnt banto home` | banto (home: anyone; `bnt self install` runs it) | `src/cli/show.rs`, `src/context.rs`, `src/sdk.rs`, `src/handoff.rs`, `src/handoff/home.rs` |
| Agent SDK host | `bnt sdk` | the host | `src/sdk.rs` (`sdk::cmd_sdk`) |
| hooks | `bnt hook` | the agent (Claude Code) | `src/hook.rs`, `src/pretool.rs`, `src/agent/claude/settings.rs` |
| numbers | `bnt-stats` (a second, read-only binary; `--cache`: prompt cache misses per role from the conversation logs of every session each terminal had; `--tokens [--split <when>]`: token use per role and per job, before and after a time or version) | anyone | `src/bin/bnt-stats.rs`, `src/stats.rs` |

What `bnt-stats --cache` does not count: a terminal session of a lead, worker or reviewer that an older `bnt` (ledger
1.9) replaced by a later session of the same terminal before a newer `bnt` opened the ledger. The older `bnt` keeps
only the current session in `terms.session_id` and writes the replaced one nowhere else with its terminal, so it is
lost. The banto's sessions are copied in from its `user-prompt` and `ask-answer` events, and Agent SDK conversations
from `convs`. To lose nothing, update every running `bnt` together (restart the terminals after `bnt self install`).

`bnt-stats --tokens` reads the same sessions as `--cache` and counts, per role (banto, lead, worker, reviewer), the
assistant turns of the main conversation whose answer is in the period: input, cache write, cache read and output
tokens, their total, and the jobs that had turns. It also gives the sums per job and role (the banto has no job). The
output of a turn is the largest `output_tokens` among the lines of its message id. It does not count subagent
(sidechain) turns, sessions whose agent's usage `bnt` cannot read (counted as not found), or the sessions an older
`bnt` lost (see above). `--split <when>` counts the turns answered before `<when>` and the rest apart, and gives the
total per job on each side and its change in percent (null when a side has no job). `<when>` is a local
`YYYY-MM-DD`, a local `YYYY-MM-DDTHH:MM`, or a version: the time of its first `install` line with result `ok` in
`$HOME/.local/share/banto/releases/history`. Anything else is exit 2. The table lists the jobs only without
`--split`; `--json` has every number unrounded under `tokens` (`tokens.before`, `tokens.after`, `tokens.change` with
`--split`).

`bnt ask … --conv [<uuid>]` (both forms, `--ref <ID>` and `--question`) marks the ask with the conversation bubble it
came from, so the UI can show the answer field under that bubble (`ask::conv_mark`). The mark is the terminal, session
and generation of the banto's Agent SDK conversation (`ask::banto_sdk_conv`) and a uuid: the given one (checked for
the 8-4-4-4-12 hex form, else exit 2), or for a bare `--conv` the host's `GET /state` `turn.text_uuid`, else
`turn.assistant_uuid` (`sdk::host_turn`). Exit 5 when there is no such conversation, it is not the caller's session,
the host answers with another `session_id`, or a bare `--conv` gets no uuid; the mark is never dropped silently. It is
stored as JSON in `asks.conv` (ledger 1.12), a rerun of the same ask keeps the first mark, and every ask JSON has the
key `conv` (`null` without a mark; `docs/reference/machine-codes.md`).

`bnt perm` is about the permission prompts of the agents (table `perms`, ledger 1.13). `perm answer p<N>` is only for
the screen (the `ui` role); its arguments, JSON line and reason words are in
[machine-codes.md](machine-codes.md#permission-prompts). `perm list` gives the prompts that wait for an answer now,
newest first; `--all` gives every one, and `--since <ms>` only those that appeared at or after that time (epoch ms).
Neither prints text that an agent or a person wrote. `show p<N>` prints the whole tool input, the description and the
text of the terminal screen while the prompt is open. That text is kept in private files in `<state root>/perms/`
(folder 0700, files 0600), not in the ledger or its backups: `p<N>.json`, `p<N>.reason` (the deny reason) and `salt`
(random, mixed into the hashes). A file of a prompt is written as `p<N>.….tmp` first and renamed. `perm::clean` closes the prompts that no longer wait and removes the files that nobody
needs; `perm answer`, `bnt finish done|hold`, `bnt close` and the hook `permission` call it.

Two hooks of Claude Code make and settle the rows (`src/hook/permission.rs`; with `[permission] ui = true` only).
The hook `permission` (PermissionRequest) runs the checks of `bnt hook pre-tool`, makes the row, waits for the answer for up
to 23 hours 50 minutes and prints it; it runs the checks again before it prints an allow. When it prints nothing, the prompt
stays in the terminal: that is what every failure does. While it waits it tells the banto once when nobody looks or answers
(`src/permnotice.rs`); when it was killed, the 60-second look of the banto's watcher or tick does. The hook `tool-done` (PostToolUse and PostToolUseFailure, beside the
agent) settles one prompt of the call that ran: it writes `ran_at` on the oldest one without it that no longer waits for an
answer (answered or closed), and only when there is none, it closes the oldest open one as `terminal` and writes `ran_at`.

The command `dev` exists only with `BANTO_DEV=1` (tests use it to set times and states); `bnt help` does not list it.

## Install and rollback

`scripts/install.sh` (`mise run install`, and the lead's install after a merge) picks the commit, builds it in a
throwaway worktree and runs `bnt self install` of the built `bnt`, which runs a smoke test, opens a copy of the ledger
with the new version, and switches only when every step passes (`src/cli/selfinstall.rs`). `scripts/bnt-rollback`
puts a previous version or a ledger backup back without `bnt`. The steps, the approval gate, the lock and what is kept
are in `bnt self install --help` and at the top of each script; `bnt help install` gives the steps for a lead.

## Checks of the repository

The checks that `mise run lint` runs besides clippy and shellcheck:

- `scripts/check-guide-decision.sh` (in the CI of a pull request only): lines added to `share/docs/` need a decision
  record added in the same diff with a `### Guide changes` heading.
- `scripts/check-guide-reasons.sh`: the bullets without a reason in the "Don't" sections of `share/docs/*.md`, per
  guide, must not exceed `docs/contributing/guide-reasons-baseline.txt`.
- `scripts/check-layers.sh`: the uses of the entry layer (`cli`, `hook`, `guide`) from the rest of `src/` must not
  exceed `docs/contributing/layers-baseline.txt`, and no file under `src/` outside `src/agent/` may use
  `agent::claude` (the rest of the crate calls the functions of `src/agent/mod.rs`).
- `scripts/test-changed --check-map` (in `lint-sh`): the map of `mise run test-changed` covers every file in `src/`.
