# Machine-readable codes

This is the source of truth that the UI (and any other program that reads bnt) uses for bnt's machine-readable codes: exit codes, `reason` words, the `--json` failure shape, `outcome`, `wake`, message `code`s and alarm `kind`s. Match on these codes, not on bnt's human-readable text (stderr lines, `result`, `state_label`, titles). Human-readable text may change language or wording at any time; the codes below only change with a new `json` version.

The tables are checked against `src/error.rs` (`Code`, `Reason`) and `src/names.rs` (`ALARM_*`, `ROUTINE_MCP_LOAD`) by the test `machine_codes_doc_matches_constants` in `tests/json.rs`. When you add a code or a constant, add a row here in the same change.

## JSON head

Every JSON object bnt prints has the head keys:

| key | type | meaning |
|---|---|---|
| `schema` | string | ledger schema version (when the ledger was not opened: the version this bnt writes) |
| `json` | number | version of the JSON shape (`src/jsonout.rs` `JSON_VERSION`, now `4`). See [Version rules](#version-rules) |
| `generated_at` | number | epoch milliseconds |

This includes `version --json` and `show <message id> --answer-line … --json`. When bnt does not open the ledger (`version --json`, the `--json` failure line, `help ask-rules --json`) the head is built without it and `schema` is the ledger version this bnt writes.

The one exception is `events [--since <seq>] --json`: it prints JSON Lines, one event row per line (`seq`, `at`, `job`, `actor`, `ev`, `data`), and the rows have no head. Repeating the head on every row would only add bytes; a reader that needs the versions reads them from `version --json` or `status --json` once. To hear of changes, use [the status stream](#the-status-stream), not `events`.

### Version rules

`json` is raised (by one per job, however many changes the job makes) when:

- a key is removed or renamed
- the type of a value changes (for example a string id becomes a number)
- the meaning of a key or of a machine code changes (for example an exit code or a `reason` word now means something else, or moves to another code)

`json` is not raised when:

- a key is added (readers ignore keys they do not know)
- a new machine code (exit code, `reason` word, message `code`, alarm `kind`) is added for a new case
- the wording or language of a human-text value changes (`result`, `state_label`, `text`, titles, stderr lines); match on the machine words instead

### Version history

- `1`: the first shape
- `2`: `tasks[].state` became the English enum and the label moved to `tasks[].state_label`; `tasks[].report` was added
- `3`:
  - list ids have one shape: `id` is a number and `label` is the display id. `backlog list --json` changed (`id` was the string `"B12"`, now `12` with `label` `"B12"`); `ask` objects already had this shape; `queue list --json` items gain `label` (the queue id as a string, the way the text shows it)
  - `version --json` and `show <message id> --answer-line … --json` carry the head
  - exit codes: a new code for "run again later", approval failures share `15`, `close` on a done job is `7`, the install lock is `14`. See [Exit codes](#exit-codes)
- `4`: `conv.epoch` of the [`ask` object](#the-ask-object) changed from a string (`"3"`) to a number (`3`), the same type as `convs[].epoch`

## The status stream

`status --json --follow` stays open and prints JSON Lines, so that a screen (the `ui` role) need not run `status` every few seconds. It takes the options of `status --json` (`--all`, `--done-since`, `--with-body`, `--no-hc`) and shows what the same role sees there. Every line has the [head](#json-head) and the key `stream`:

| `stream` | the line | when |
|---|---|---|
| `status` | the whole `status --json` object | the first line, then each time something other than the volatile values changed |
| `heartbeat` | only the head | after about 15 seconds without another line |
| `end` | the head and `reason` (below) | the last line; the exit code is 0 |

Ignore a `stream` word you do not know. A line without `stream` is the [failure shape](#failure-of-a---json-command): the follow failed and ends with that exit code.

Volatile values move with time alone, so a change of only these gives no line. In a `status` line they are as of that line (`generated_at`) and can be old by the time you read them:

- `generated_at`, `timing_ms`
- `verify_queue[].left_ms`
- `alarms[].text` (its minutes and free MB). `kind`, `job`, `task` and `since` are compared: count the minutes from `since`

How soon a change is on stdout:

| change | bound |
|---|---|
| a write to the ledger | 0.25 seconds (95th percentile) |
| the VERIFY slot queue, an Agent SDK host that died, a permission prompt whose hook ended or whose time ran out, the state of a terminal in hc (not with `--no-hc`) | 3 seconds |
| an alarm that begins or ends by time alone, and anything else that is not in the ledger | 30 seconds |

Writes that come close together give one line for the first and one for the rest; the last state always comes. Without `--no-hc`, `jobs[].terms[].status` is the state hc gives now, which can be newer than the ledger's; `status_at` stays the ledger's.

Reasons of `end`:

| `reason` | meaning |
|---|---|
| `release-switched` | the installed bnt is another release now |
| `ledger-replaced` | the ledger is another file now (restored by a copy, or moved) |

The follow also ends, with exit 0 and without an `end` line, on TERM, INT or HUP and when its reader closes the pipe (at its next line, so at the latest at the next heartbeat).

How a reader connects again: start the same command again after EOF, after an `end` line, or when no line came for more than about two heartbeats (30 seconds; stop the old one first). Wait a little longer after each try that fails (for example 1, 2, 4, up to 30 seconds). The first line is the whole state, so there is nothing to catch up on.

The code of the stream is `src/follow.rs`.

## Failure of a `--json` command

When a command that accepts `--json` is run with `--json` and fails, bnt prints exactly one JSON line to stdout:

```json
{"schema":"1.13","json":4,"generated_at":1795267160842,"ok":false,"exit":2,"reason":"no-message"}
```

- `ok`: always `false` in this shape
- `exit`: the process exit code (same as without `--json`; see [Exit codes](#exit-codes))
- `reason`: a word from [Reason words](#reason-words). A failure that carries no specific word gets the word for its exit code (`usage`, `context`, `guard`, `too-large`, `full`, `lock`, `internal`), otherwise `error`
- stderr still has the two human lines (`bnt: <message>` and the fix line starting with `Fix: `, `names::FIX_MARK`) and the exit code is unchanged
- the head is built without opening the ledger (`schema` is the version this bnt writes)
- usage errors found while parsing the arguments also produce this line, as long as `--json` was given to a command that accepts it. `--json` given to a command that does not accept it prints nothing on stdout
- `post answer --json`, `ask … --json` (placing a question), `ask answer --json` and `perm answer --json` have their own shapes (below) and do not print this line on top

### `post answer --json`

Always one JSON line, success or failure: head + `posted` (bool), `notified` (bool), `message` (id of the answer or `null`), `reason` (word), `notice` (approval notice line or `null`). The exit code is the same as without `--json`. Failures use the same `reason` rule as above.

### `ask --json` / `ask answer --json`

Head + `posted`, (`notified`, `rerun` for `ask answer`), `reason`, `ask`. Same `reason` rule.

### The `ask` object

`open_asks[]` of `status --json`, `ask` of `show a<N> --json`, `asks[]` of `ask list --json` and `ask` of the two shapes
above are one object (`ask::ask_json`). Its key `conv` (ledger 1.12) is always there: `null` for an ask put without
`--conv`, otherwise the conversation bubble the ask came from:

| key | type | meaning |
|---|---|---|
| `term` | string | the terminal name of the banto's Agent SDK conversation |
| `session_id` | string | the session of that conversation |
| `epoch` | number | its generation (`convs.epoch`) |
| `uuid` | string | the bubble's uuid (8-4-4-4-12 hex) |

Each item of its `questions[]` has `question` (one joined line, for AskUserQuestion), `header`, `options[]` (`label`,
`description`), `recommend_index` (from 1, or `null`) and `multi_select`. A question built from a decision of the
message (`ask --ref`) also has the parts of that decision as their own keys; each key is left out when empty, and a
declaration question or a free question (`ask --question`) has none of them:

| key | type | meaning |
|---|---|---|
| `title` | string | the decision's title (`## Decision N: <title>`) |
| `decide` | string | `- Decide:` |
| `recommend` | string | `- Recommend:` |
| `reason` | string | `- Why:` |
| `if_not` | string | `- If not chosen:` |
| `approve` | string[] | the `--approve` kinds the answer needs (the decision's `approve`) |
| `undo` | string | `- Undo:` (optional) |
| `unverified` | string | `- Unverified:` (optional) |

## Permission prompts

A lead, worker or reviewer whose agent asks for a permission is one row of the ledger table `perms` (ledger 1.13) while a hook waits for the answer. Source: `src/perm.rs`. No text that an agent or a person wrote (the command, the description, the text of the terminal screen, the deny reason) is in the ledger, the events, the backups or `status --json`: only `show p<N>` prints it, and only while the prompt is open. A permission answer is not an approval.

### `open_perms`

`status --json` has `open_perms`: the prompts that wait for an answer now, oldest first, `[]` when none. A lead, worker or reviewer sees the ones of its job. A prompt is left out when the process that waits for the answer has ended, when its time ran out, or when its job is held or done.

| key | type | meaning |
|---|---|---|
| `id` | number | the number of the prompt |
| `label` | string | the display id (`p12`); the argument of `show` and `perm answer` |
| `job` | string | the job |
| `role` | string | `lead`, `worker:<task>` or `reviewer:<task>` |
| `term` | string | the terminal name |
| `tool` | string | the name of the tool |
| `summary` | string | the name of the tool and, for Bash, of the command (`Bash: gh`); only `Bash` when the line does not plainly start with a command name |
| `hash` | string | the hash of the tool and its whole input; give it back with `perm answer --hash` |
| `bytes` | number | the length of the tool input (its JSON text) |
| `viewable` | bool | `false`: the input is over 64 KB or its text is missing, so the prompt can be denied and not allowed |
| `scopes` | string[] | the values of `--scope` that this prompt takes (now only `once`) |
| `at` | number | when the prompt appeared |
| `expires_at` | number | when the wait for an answer ends |
| `deadline_at` | number or `null` | when the countdown on the terminal screen ends (a hint read from the screen) |
| `agent_id` | string or `null` | the subagent that asks (`null`: the main conversation) |

### The `perm` object

`perms[]` of `perm list --json` (the head, `all` and `perms`, newest first) and `perm` of `perm answer --json` have `id`, `label`, `job`, `role`, `term`, `tool`, `summary`, `hash`, `bytes`, `at`, `expires_at`, `deadline_at` and `agent_id` as above, and:

| key | type | meaning |
|---|---|---|
| `state` | string | `open`, `allowed`, `denied` or `closed` |
| `scope` | string or `null` | how far the answer goes: `once` (or `job`, not in use yet) |
| `answered_at` | number or `null` | when it was answered on the screen |
| `answered_from` | string or `null` | `--from`: what the screen says about who answered (bnt cannot check it) |
| `delivered_at` | number or `null` | when the hook gave the answer to the agent |
| `ran_at` | number or `null` | when a tool with the same call ended and this prompt was the one it settled (a denied or closed prompt can have it too: the user said yes in the terminal, or the same call ran later) |
| `closed_at`, `closed_why` | number, string or `null` | when and why it closed (below) |
| `told_at` | number or `null` | when the banto was told of it (at most one message per prompt; none, and no event, when the message of a later prompt of the same terminal covers it; the event `perm-tell` has why: `unseen`, `unanswered`, `countdown`, `ended`, `killed` or `notification`) |

`perm` of `show p<N> --json` also has `cwd`, `viewable`, and while the prompt is open `input` (the whole tool input, an object), `description` (the agent's description of the call) and `screen` (the reason text read from the terminal screen); these three are `null` when there is none and after the prompt is answered or closed. `state` is the stored one: the reads write nothing, so a prompt whose hook ended can still be `open` here and not be in `open_perms`.

The words of `closed_why` (`src/perm.rs` `ClosedWhy`):

| `closed_why` | meaning |
|---|---|
| `terminal` | answered in the terminal (its state in hc changed, or the tool ran) |
| `hook-gone` | the process that waited for the answer ended (also when the user said no in the terminal) |
| `auto-denied` | the countdown on the terminal screen ended and the agent denied by itself |
| `timeout` | nobody answered before `expires_at` |
| `agent-gone` | the agent ended |
| `turn-ended` | the turn ended, or the agent got new input |
| `job-ended` | the job was held or done |
| `gate` | an approval gate of bnt stops the call |
| `undelivered` | it was answered, and the process that waited ended before it took the answer |
| `switched-off` | `[permission] ui` was turned off |

The state of the terminal and the end of the turn close only a prompt without `agent_id`: a subagent in the background may wait while the terminal shows no prompt and the main conversation has ended its turn.

### `perm answer --json`

`bnt perm answer p<N> --hash <hash> --allow|--deny [--scope once|job] [--from local|tailnet[:<login>]] --json` prints always one JSON line, success or failure: the head, `posted` (bool: the answer is in the ledger), `delivered` (bool: the hook gave it to the agent), `rerun` (bool: the same answer was there already), `reason` (word) and `perm` (the object above, or `null` when it was not read). Only the role ui may run it.

- It records the answer, then waits up to 2.5 seconds for the hook. `perm-recorded` means the hook has not taken it yet; look at `perm.delivered_at` later. `perm.closed_why` `undelivered` with it means the hook has ended: the agent does not get the answer
- `--from` is at most 100 characters and holds no spaces
- The deny reason comes on stdin, up to 16 KB (over it: exit 8, `too-large`). With `--allow`, text on stdin is a usage error (exit 2) and nothing is recorded, because it would reach nobody
- `--scope job` is refused (`perm-scope`) until bnt can keep such a permission
- The first answer wins. The same decision and scope again is exit 0 with `rerun: true` (its deny reason is not kept); another one is `answered`

## Exit codes

`src/error.rs` `Code`. Shared by all subcommands except `hook` (hooks exit 0 on failure and 2 only to wake the agent). `9` is skipped so it is not confused with hc's blocked exit 9.

| code | name | meaning |
|---|---|---|
| `0` | (ok) | success |
| `1` | `Internal` | internal error (a bnt bug, or an unexpected I/O, SQLite or JSON failure) |
| `2` | `Usage` | usage error (bad arguments, unknown id such as `show <missing message id>`) |
| `3` | `Context` | context cannot be resolved (role, job, binding, ledger version) |
| `4` | `Transition` | state transition not allowed |
| `5` | `Guard` | guard not satisfied (unread messages, format violation, ...) |
| `6` | `Closed` | the other side is closed (job held or done, terminal down) |
| `7` | `Already` | already done |
| `8` | `TooLarge` | body too large |
| `10` | `Blocked` | recorded, delivery pending (the recipient is waiting for a permission; a human must act). Only message delivery (`post …`) returns it |
| `11` | `Full` | out of resources (disk full) |
| `12` | `Gate` | stop condition (concurrency limit, overlapping declarations) |
| `13` | `External` | an external command failed |
| `14` | `Lock` | could not take a lock |
| `15` | `Unanswerable` | not an answerable message, or this answer cannot answer it or cannot be read as an approval (see `no-message`, `not-answerable`, `needs-approval`, `answer-needs-approval`, `no-approval-path`, `outside-delegation`, `ui-grant`, `no-perm`, `perm-unseen`) |
| `16` | `Later` | not done now; nothing needs a human. Run the same command again later (no free VERIFY slot or someone ahead in the slot queue for `verify`, `verify --integration`, `sync`, `slot`; a verify still running when the caller returns; `wait` ran out with nothing; a wait for messages (`bnt wait`, `bnt land`) began while a delivery was sending messages to this recipient: it returns at once, the messages are not lost, read them with `bnt inbox`; a merge step while a reader of the JSON version is behind: reason `readers`, and the lead asks the banto to have the reader updated) |
| `17` | `Stopped` | `bnt land` stopped where the lead must decide: the output has `Stopped: <why>`, the grounds, numbered options and the next step |

## Reason words

The only source of these words is `src/error.rs` `Reason`. In `post answer --json`, `posted: true` rows describe the delivery; the others mean nothing was posted.

| reason | exit | where | meaning |
|---|---|---|---|
| `delivered` | 0 | `post answer`, `ask answer` | posted; hc send accepted it |
| `waiting` | 0 | `post answer`, `ask answer` | posted; the recipient is waiting in `bnt wait` and will read it |
| `busy` | 0 | `post answer`, `ask answer` | posted; another delivery is sending to the same recipient (read together) |
| `already-read` | 0 | `post answer`, `ask answer` | posted; already read or delivered when the lock was taken |
| `working` | 0 | `post answer`, `ask answer` | posted; the recipient is working (the Stop hook hands it over) |
| `draft` | 0 | `post answer`, `ask answer` | posted; the recipient's input box has a draft (Stop hook or watcher hands it over) |
| `deferred` | 0 | `post answer`, `ask answer` | posted; hc unavailable or the delivery record failed (Stop hook hands it over) |
| `blocked` | 10 | `post answer` | posted; the recipient is waiting for a permission, not sent |
| `term-down` | 6 | `post answer` | posted; the recipient's terminal is down |
| `no-term` | 6 | `post answer` | posted; the recipient has no terminal in the ledger |
| `job-held` | 6 | `post answer` and other posts, `perm answer`, `reopen` (role ui) | not posted; the job is held (`reopen` from the UI: a held job is the banto's to reopen) |
| `job-done` | 6 | `post answer` and other posts, `perm answer`, `reopen` | not posted; the job is done (`reopen`: nothing changed) |
| `answered` | 7 | `post answer`, `ask answer`, `perm answer` | a different answer was already sent |
| `superseded` | 7 | `post answer`, `ask answer` | the message (or question) was withdrawn |
| `message-done` | 7 | `post answer` | the message was closed without an answer |
| `no-message` | 15 / 2 | `post answer` and `ask --ref` (15), `show <id> --json` and `show <id> --answer-line` (2) | no message with that id (see [Unknown ids](#unknown-ids-2-or-15)) |
| `not-answerable` | 15 | `post answer` | not a question, final or declaration info addressed to the banto |
| `needs-approval` | 15 | `post answer` (role ui) | a decision needs approval; the banto must answer with `--approve` |
| `answer-needs-approval` | 15 | `post answer` (banto) | the chosen option says `--approve X` but `--approve` lacks X |
| `choice-mismatch` | 5 | `post answer`, `ask answer` | `--choice` does not match the decisions |
| `answer-limit` | 5 | `post rework` | the task already had the most answers and instructions before its report; ask the banto with a question |
| `declare-needs-answer` | 5 | `bnt done` (stderr only, no JSON) | a declaration info has no answer yet |
| `no-ask` | 15 | `ask answer`, `ask withdraw`, `show a<N>` | no question with that id |
| `perm-delivered` | 0 | `perm answer` | recorded; the waiting hook gave the answer to the agent |
| `perm-recorded` | 0 | `perm answer` | recorded; the hook has not taken the answer yet |
| `perm-closed` | 7 | `perm answer` | the prompt does not wait any more; `perm.closed_why` says why |
| `no-perm` | 15 | `perm answer`, `show p<N>` | no permission prompt with that id |
| `perm-hash` | 5 | `perm answer` | `--hash` is not the hash of the prompt: the answer is to something else |
| `perm-scope` | 5 | `perm answer` | the prompt cannot be answered for that `--scope` |
| `perm-unseen` | 15 | `perm answer --allow` | the input is over 64 KB or its text is missing, so it cannot have been read; deny works |
| `ask-open` | 7 | `ask --ref` | the same message already has an open question with different content |
| `no-approval-path` | 15 | `post answer --approve`, `go on` | no approval route: no button answer naming the job after the message, or the `--said` words are not the user's words or do not name the job. Ask the user (the fix follows `[ask] channel`: the ledger ask or the ask tool) |
| `outside-delegation` | 15 | `post answer --approve … --via delegated` | outside the delegation (`[[delegate]]` keys, the decision's approval, after a conflict, while the user is asked about everything (`bnt go off`), no repo, unreadable diff, approval-core paths) |
| `ui-grant` | 15 | `post answer` (role ui) | `--approve` or `--wait-ok` given; only the banto gives them |
| `ui-from-agent` | 3 | every write of the role ui (`post answer`, `ask answer`, `perm answer`, `pause`, `resume`, `go off`, `reopen`, `backlog keep`, `drop`, `hold`, `unhold`) | the call comes from below an agent the ledger knows, or bnt cannot read the processes above the call; nothing was written. Reads are not checked |
| `wait-choice` | 5 | `post answer` | the banto answered a final without `--wait-ok` or `--no-wait`, or gave both (any answer); nothing posted |
| `sync-conflict` | 13 | `bnt sync` | merging the base into the integration branch conflicted; the merge was aborted and nothing was pushed |
| `merge-conflict` | 13 | `bnt merge <task>` | merging the task into the integration branch conflicted; the merge was aborted |
| `readers` | 16 | `bnt automerge enable`, `bnt sync`, `bnt merge --to-base` | a reader of the JSON version (`contract_readers` of the config) does not read the new version, or its file cannot be read; nothing was merged, auto-merge is off and the merge approval stays valid |
| `open-question` | 5 | `bnt automerge enable`, `bnt sync`, `bnt merge --to-base` | a question of the job is open and no approval of the user carries the merge; nothing was merged and auto-merge is off. It goes on after the answer or `bnt withdraw` |
| `no-job` | 2 | any command that takes a job (`reopen --json` for the UI) | no job has that name, or no open job has that short name |
| `lead-alive` | 4 | `reopen` | the lead's agent runs (its terminal is live and its SDK conversation has not ended); nothing changed |
| `lead-unknown` | 13 | `reopen` | hc does not answer, so bnt cannot tell whether the lead runs; nothing changed |
| `usage` | 2 | any `--json` failure | usage error without a specific word |
| `context` | 3 | any `--json` failure | context error without a specific word |
| `guard` | 5 | any `--json` failure | guard error without a specific word |
| `too-large` | 8 | any `--json` failure | body too large |
| `full` | 11 | any `--json` failure | disk full |
| `lock` | 14 | any `--json` failure | lock not taken |
| `later` | 16 | any `--json` failure | not done now; run the same command again later |
| `internal` | 1 | any `--json` failure | internal error |
| `error` | other | any `--json` failure | none of the above; look at `exit` |

### Unknown ids: 2 or 15

The rule: a command that only reads (`show <message id>`, `show <message id> --json`, `show <message id> --answer-line`) exits `2` (`Usage`, reason `no-message`) for an id that does not exist, like any other unknown id. A command that answers or asks about a message or a prompt (`post answer`, `ask --ref`, `ask answer`, `ask withdraw`, `perm answer`) exits `15` (`Unanswerable`, reason `no-message`, `no-ask` or `no-perm`), so a UI can tell "this card cannot be answered" from a usage error in its own call.

`show p<N>` (a permission prompt) exits `15` with reason `no-perm`, like `perm answer`.

The other exception is `show a<N>` (a ledger question): it reads only but exits `15` with reason `no-ask`, because the UI reads that exit code to mark the card missing (`internal/answer/ask.go` `ShowAsk` result, compared with its constant for the unanswerable exit code). Moving it to `2` would make the UI show "could not read" instead of "missing". It stays `15` until the UI matches the reason word instead.

## `bnt land` stop words

`bnt land` exits `17` (`Stopped`) with one line `Stopped: <why>`. The only source of the words is the module land_why in src/names.rs. When the merge needs no approval, "after the approval" means after the integration verify and the PR.

| why | where | meaning |
|---|---|---|
| `rework` | before the approval | verify of a task failed |
| `rework-max` | before the approval | verify failed or the reviewer asks for fixes, and rework reached its limit |
| `worker-asks` | before the approval | the worker asks (BLOCKED, NEEDS_CONTEXT) or its report has no STATUS line |
| `worker-stopped` | before the approval | a worker or reviewer stopped without a report |
| `blocked` | any | a worker or reviewer waits for a permission |
| `reviewer-fix` | before the approval | the reviewer asks for fixes |
| `reviewer-unread` | before the approval | the reviewer's report has no VERDICT line |
| `reviewer-launched` | before the approval | land launched a reviewer in the foreground |
| `merge-conflict` | before the approval | merging a task into the integration branch conflicted |
| `later-wave` | before the approval | a task has no worker yet |
| `gate-wait` | before the approval | `bnt worker` was refused at the gate (load or free space) |
| `integration-failed` | any | the integration verify or the VERIFY of sync failed |
| `readers` | after the approval | a merge step is held: a reader of the JSON version does not read the new version, or its file cannot be read |
| `sync-conflict` | any | merging the base in with sync conflicted |
| `sync-max` | any | sync ran its limit in one land |
| `message` | any | a message to the lead that is not a report arrived |
| `phase` | any | a step only the lead takes, or a step that did not move |
| `pr-conflict` | after the approval | GitHub shows the PR conflicts with the base (DIRTY) |
| `checks-failed` | after the approval | a required check of the PR failed or was cancelled |
| `pr-closed` | after the approval | the PR was closed without merging |
| `auto-off` | after the approval | auto-merge of the PR was turned off |
| `pr-feedback` | after the approval | a new review or comment on the PR (each one stops land once) |
| `hold` | after the approval | auto-merge is on and the PR has nothing for land to do (land does not wait for it): hand the wait over with `bnt finish hold` |

## Job `outcome`

`status --json` (`jobs[]`) and `show <job> --json` (`job`) have `outcome`:

| outcome | meaning |
|---|---|
| `"success"` | closed with success |
| `"failure"` | closed with failure |
| `"abort"` | closed with abort |
| `null` | not closed (no result) |

Source: `src/lifecycle.rs` `enum Outcome`. The ledger value `jobs.result` is the same word.

- The JSON `result` is the same word as `outcome` (`src/jsonout.rs` `result_word`; a value bnt cannot read is passed through as is). Read `outcome`
- `goal` (only in `tasks[]` of `show <job> --json`, not `status --json`) is the GOAL of the task's brief (`briefs/<task>.md`, the text after `GOAL:` on one line), read with the same reader as `bnt worker`; `null` when the brief cannot be read. Source: `src/guide.rs` `brief_goal`
- `state_label` (jobs and tasks) is English human text (`active`, `awaiting final`, `not started`, ...; `docs/contributing/i18n-glossary.md`). Match on `state`, not on the label

## Message objects

Message objects in `status --json` (`open_messages[]`), `show <job> --json` (`messages[]`) and `show <message id> --json` (`message`) are built by one function (`src/jsonout.rs` `message_common`), so all three have the same common keys:

`id`, `job`, `kind`, `sender`, `recipient`, `ref`, `created_at`, `read_at`, `done_at`, `superseded`, `needs_answer` (`true` for `question` and `final`), `wake`, `code`, `declare`, `decided`, `first_line`, `decisions`.

Each place adds only its own keys:

| place | added keys |
|---|---|
| `status --json` `open_messages[]` | `job_state`, `ask`, `last_ask`, `ask_state`, `ask_answered_at`, and `body` with `--with-body` |
| `show <job> --json` `messages[]` | none |
| `show <message id> --json` `message` | `body`, `approve` (array or `null`), `wait_ok`, `sections` |

`decisions` is the decisions as JSON (an answer with `--choice` keeps its `{"choice": …}`). When the message has none (or they cannot be read), `decisions` is `[]` in all three places, never `null`; check `len(decisions) == 0`.

Each decision of a question or final has `n`, `title`, `decide`, `options`, `recommend`, `reason`, `if_not`, `approve`, `recommend_index`, `undo` and `unverified`. `undo` (how the choice can be undone) and `unverified` (what was not checked for it) are strings from the optional `- Undo:` and `- Unverified:` lines, `null` when not written (and for older messages). Source: `src/decisions.rs` `Decision`.

`sections` (only in `show <message id> --json`) is the list sections of the body: `{"work": [string], "checks": [string], "next_candidates": [{"title", "why", "job"}], "history": [string]}`. Each string is one top-level `- ` item of `## Work`, `## Checks` or `## History` without the dash (an indented line joins its item); `next_candidates` is the `## Next candidates` section (`[]` when it cannot be read). A missing section is `[]`, for any kind of message. A final must have at least one Work and one Checks item; older messages may have none. Source: `src/decisions.rs` `sections`.

## Message `wake`

Message objects (above) have `wake` (bool): `true` when the sender posted the info with `post info --wake` (the event `wake-info`, `names::WAKE_INFO_EVENT`). Use it instead of matching words in the title.

The same message objects have `declare` and `decided` (bool), next to `wake`:

- `declare`: `true` for a declaration info (the event `declare-info` from `post info --declare`, `names::DECLARE_INFO_EVENT`, or a body whose first line starts with the declaration mark `Declare:`, `names::DECLARE_INFO_MARK`). Source: `src/message.rs` `is_declare`. The banto answers it (continue or hold) with `post answer`
- `decided`: `true` for a decided info (the event `decided-info` from `post info --decided` or from an info bnt posts itself, `names::DECIDED_INFO_EVENT`, or a body whose first line starts with a decided mark, `Decided:` or `Decided (later):`). Source: `src/message.rs` `has_decided_mark`

## Message codes

Message objects in `status --json` (`open_messages[]`), `show <job> --json` (`messages[]`) and `show <message id> --json` (`message`) have `code` (string or `null`): the machine code of a fixed message bnt itself built. The text of these messages is English; a UI shows its own text for the code instead of matching words in the body. `null` means the message is not a fixed message (an agent wrote it). Adding a code does not raise `json`.

Source: `src/message.rs` `MessageMarks::code`. Today the only source of a code is a routine kind: `mcp-load` (`ev` = `routine-kind`, `names::ROUTINE_KIND_EVENT`; `message::mark_mcp_load`), written in the same transaction as the message. `MessageMarks` also reads events with `ev` = `message-code` (`names::MESSAGE_CODE_EVENT`, data `{"message", "code"}`), but only reads them: bnt no longer writes that event.

| code | kind | to | meaning |
|---|---|---|---|
| `mcp-load` | question | banto | MCP tools are not available for an `--mcp` job (routine kind, from `bnt mcp check`) |

## `bnt self install`

`bnt self install` installs a release, or a commit that `scripts/install.sh` built (the exit code of `install.sh` is that of `bnt self install`, except its own failures before it: `1` for a build or a missing commit, `2` for its usage). Read the exit code and the machine lines below, not the human lines (their wording may change).

### Exit codes

The full table for `bnt self install` and `bnt-rollback` (`scripts/bnt-rollback`, installed as `~/.local/share/banto/bin/bnt-rollback`). Where the meaning is the same as bnt's [Exit codes](#exit-codes), the number is the same (the lock is `14`); the others are the install's own numbers, not bnt's meanings.

| code | command | meaning |
|---|---|---|
| `0` | both | installed, or skipped with `--skip-contained` (see the `skip` line); rolled back, `--list`, `--restore` done |
| `1` | both | failed. `bnt self install`: nothing switched, history has an `ng-*` row (`ng-build`, `ng-smoke`, `ng-ledger`, `ng-approval`, `ng-plugin`) or a precondition failed. `bnt-rollback`: nothing to roll back to, no history or backup, `--restore` failed |
| `2` | `bnt self install` | usage error, including the approval arguments (nothing written) |
| `3` | `bnt self install` | older than the current version (from source: the commit is an ancestor of the current version's commit); refused without `--force` (nothing written) |
| `5` | both | `bnt self install`: installed, but a post-install check (`version`, `doctor`, `status --brief`) was non-zero; not rolled back. `bnt-rollback`: rolled back, but `version` of the restored version was non-zero (`src/guide.rs` `INSTALL_EXIT_CHECK`) |
| `6` | `bnt self install` | the ledger schema major goes up while other jobs are not done (`ng-major`; not switched. `INSTALL_EXIT_MAJOR`) |
| `14` | `bnt self install` | another install holds the lock and the wait ran out; run the same command again later (`INSTALL_EXIT_LOCKED`; same as bnt's `Lock`) |
| `127` | `bnt-rollback` | `--restore` without a backup file name (the shell's `${var:?}`; usage error) |
| `130`, `143` | `bnt self install` | interrupted (INT; TERM or HUP); the lock is removed |

### Machine lines

| line | stream | meaning |
|---|---|---|
| `bnt self install: skip <hash>` | stderr | `--skip-contained` and `<hash>` is already contained in the current version; history not written, exit 0. Prefix: `src/guide.rs` `install_skip_line`. bnt reads only this line, never the human line |

### `releases/history` columns

Tab separated, one row per line, lines starting with `#` are headers: date, kind (`install`, `rollback`, `seed`), version, previous version, result (`ok`, `ng-build`, `ng-smoke`, `ng-ledger`, `ng-approval`, `ng-major`, `-`), SHA, note, job.

- job (8th column): only on `install` rows. The `--job` job name once the approval was checked, otherwise `-`
- `rollback` and `seed` rows have 7 columns. `src/hint.rs` `install_of_job` reads the job only from the 8th column

## Alarm kinds

`status --json` top-level `alarms[]` (`{kind, job, task, since, text}`). `text` is human text; match on `kind`. Source: `src/names.rs` `ALARM_*`.

| kind | meaning |
|---|---|
| `sdk-lost` | an SDK conversation that should be alive is lost |
| `verify-stuck` | a running verify has exceeded its limit plus margin |
| `space-low` | free space under the state root is close to the worktree gate |
| `ui-stale` | the UI (role ui) has not read status for a while |
| `ledger-check` | the ledger's `PRAGMA quick_check` is not ok |
| `answer-wait` | a question or final to the banto has had no answer for `[limits] answer_wait_min` (default 240 minutes); one per message |
| `banto-down` | messages to the banto are unread and no banto is live (none registered, or its terminal is gone, lost or closed) for 5 minutes |
| `agent-blocked` | a lead, worker or reviewer has waited on a permission prompt, or a worker's BLOCKED or NEEDS_CONTEXT report on its answer, for `[limits] agent_blocked_min` (default 30 minutes) |
| `agent-limited` | the banto, or a lead, worker or reviewer of a job that is not done, ended its turn on an API error, a usage limit included (Claude Code's StopFailure hook), and has had no normal turn since. Only a usage limit (`rate_limit`) holds the messages to it; after another error a message reaches it and starts it again |
| `agent-dead` | the agent of a lead of a job that is not done, or of a worker or reviewer that owes a report, is not running while its terminal stays live (only the shell is left, as after a restart with hc keep) |
