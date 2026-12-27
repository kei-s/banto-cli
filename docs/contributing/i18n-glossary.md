# Glossary

The words of banto, and where each word shows up. Code, stored values, ledger names, JSON keys, screen text and file
names all follow this table. The words of the "Do not use" rows are not written anywhere, and `bnt` reads no aliases
for them (except the Japanese input below).

The names that `bnt` uses as values live as constants in `src/names.rs`; this table says what they are.

## Words

### Product and command

| | |
|---|---|
| Product | Banto (in a sentence: banto) |
| Command | `bnt`; the other binaries and scripts: `bnt-stats`, `bnt-rollback`, `bnt-sdk-host` (provisional) |
| Code identifiers | crate `banto_cli`; `names::BIN`, `names::CRATE`, `names::ENV_PREFIX`; `Env::banto`, `Env::banto_flag`, `Env::banto_num` |
| Stored values | ledger file `banto.db`; backup files `banto-<time>.db`; terminal labels `banto.role`, `banto.job`, `banto.task`; branches `<theme>` (integration) and `<theme>--<task>` (task); Herdr app tab IDs `tbbanto-<lead>-<secs>` (optional; only the Herdr app reads them); plugin and marketplace name `banto` |
| Ledger tables and columns | none |
| JSON keys | `name: "banto-cli"`, `bin: "bnt"` (values, not keys) |
| Screen words | `bnt` for the command; `bnt: <reason>` and `Fix: <fix>` on stderr |
| Files and modules | state `~/.local/state/banto/`; config `~/.config/banto/config.toml` (or `$XDG_CONFIG_HOME/banto/`); guides `~/.local/share/banto/`; binary link `~/.local/share/banto/bin/bnt`; releases `~/.local/share/banto/releases/` |
| Environment | prefix `BANTO_`: `BANTO_ROOT`, `BANTO_CONFIG`, `BANTO_DEV`, `BANTO_ROLE`, `BANTO_JOB`, `BANTO_TASK`, `BANTO_HC_BIN`, … |

The UI is a separate screen app in its own repository. Text calls it "the UI" or "the UI app" (`the UI's cursor`), so
it is not mistaken for the banto role.

### Roles

| | banto | lead | worker | reviewer | autopilot |
|---|---|---|---|---|---|
| Do not use | foreman, 牧場長 | herder, 牧童 | dog, 牧羊犬 | vet, 獣医 | conductor, 進行役 |
| Code identifiers | `Banto`, `banto_*`, `BANTO_*` (`register_banto`, `BANTO_DOC`) | `Lead`, `lead_*`, `LEAD_*` (`LEAD_DOC`, `max_leads`) | `Worker`, `worker_*`, `WORKER_*` | `Reviewer`, `reviewer_*`, `REVIEWER_*` | `RETIRED_TABLE_AUTOPILOT` |
| Stored values (role, actor) | `banto` | `lead` | `worker:<task>` | `reviewer:<task>` | none (the role is retired) |
| Ledger tables and columns | none | none | `tasks.worker` | none | none |
| JSON keys | role values as above | role values as above | `worker` | `reviewer` | none |
| Screen words | banto | lead | worker | reviewer | autopilot |
| Subcommands | `bnt banto register`, `bnt banto start --sdk`, `bnt banto handoff` | none | `bnt worker <task>`; `bnt wait --worker <task>` | `bnt reviewer <task>` | none |
| Config | table `[banto]` (`subscriptions`, `next_steps_head`); `[limits] banto_context_k` | `[models] lead`; `[limits] max_leads` | `[models] worker` | `[models] reviewer` | `[autopilot]` is retired: read only to warn |
| Environment | `BANTO_SUBSCRIPTIONS`, `BANTO_CONTEXT_K`, `BANTO_CWD`, `BANTO_NEXT_STEPS_HEAD` (see the rule below) | `BANTO_LEAD_MODEL`, `BANTO_MAX_LEADS` | `BANTO_WORKER_MODEL`, `BANTO_WORKER_IDLE_MS` | `BANTO_REVIEWER_MODEL` | none |
| Files and modules | `share/docs/banto.md`, `banto-recover.md`; state folder `banto/` (handoff notes); Herdr app tab `banto` (optional) | `share/docs/lead.md`, `lead-start.md`, `lead-workers.md`, `lead-merge.md`, `lead-install.md`, `lead-decision.md`, `lead-finish.md` | `share/docs/worker.md`; `src/workers.rs`, `src/workercmd.rs`, `tests/worker.rs`; `reports/<task>.worker-verify.log`; Herdr app tab suffix `-workers` (optional) | `share/docs/reviewer.md`; `reports/<task>.reviewer.md` | none |
| Events and meta | `banto-ask`, `banto-handoff`; meta `banto_hold`, `banto_kick`, `banto_taken:`, `ask_stop_named:<ask ID>` (`names::ASK_STOP_NAMED_META`); SDK terminal names `banto-sdk-<secs>`; job terminal names `bnt-<short>`, `bnt-<short>-<task>`, `bnt-<short>_<task>` for a reviewer (`names::TERM_PREFIX`, `names::REVIEWER_TERM_SEP`; a reviewer opened before it keeps `bnt-<short>-<task>-reviewer`) | none | none | none | none |

Rule: an environment variable never repeats the product prefix. Where the role banto would follow it
(`BANTO_BANTO_…`), the role word is dropped, because only the banto has the setting: `BANTO_CONTEXT_K`,
`BANTO_SUBSCRIPTIONS`, `BANTO_CWD` (the cwd of an SDK banto; `[banto] cwd`), `BANTO_NEXT_STEPS_HEAD`.

The pre-tool hook calls "the lead or the banto" together a leader (`pretool::Leader`, `find_leader`); "lead" is
only the one role. Some names that cover workers and reviewers together say worker (`worker_pids`,
`WORKER_TOOLS`, `Who::Worker`).

Allowed: `watchdog` (not the role word).

"Chief of staff" says what the banto does (the README and `docs/explanation/overview.md`: "the banto, which plays
the chief of staff"). It is not a role word: it is not a stored value, an identifier, a screen word of `bnt` or a
config key, and the role is still called the banto.

### Agent

| | |
|---|---|
| Meaning | the coding agent that runs the banto, leads, workers and reviewers: Claude Code, or the Codex CLI for leads, workers and reviewers in terminals |
| Code identifiers | `agent`, `AgentKind`, `src/agent/` (`agent::claude` for Claude Code, `agent::codex` for the Codex CLI) |
| Stored values | the kind words `claude`, `codex` |
| Config | `[agent] kind`, `[agent] codex_model` |
| Environment | `BANTO_AGENT_KIND` (the kind of the roles a command starts), `BANTO_AGENT` (the kind of the agent in a role terminal, set by `bnt`), `BANTO_CODEX_MODEL`, `BANTO_CODEX_BIN` |
| JSON keys | `agent_kind` (`bnt help config --json`) |
| Screen words | the agent, an agent session (general text); Claude Code (a step or a name that is Claude Code's own) |

### Job

| | |
|---|---|
| Do not use | 依頼, request (in the meaning "a unit of work"), `req` |
| Code identifiers | `Job`, `job`, `jobs`; `names::JOBS_DIR`, `JOB_BACKUP_DIR`, `JOB_OPS_FILE`, `INSTALL_JOB_ENV` |
| Stored values | reasons `job-held`, `job-done`; events data `job`, `jobs` |
| Ledger tables and columns | table `jobs`; column `job` in every table that refers to a job (events, messages, tasks, terms, declares, ops, convs, steps, judges, asks); `backlog.source_job`, `backlog.when_job`; indexes `jobs_live_short`, `events_job_ev`, `messages_job_kind` |
| JSON keys | `job` (also the job object of `show <job> --json`), `jobs` |
| Screen words | job |
| Files and modules | `~/.local/state/banto/jobs/<job>/` with `briefs/`, `reports/`, `wt/`, `backup/`, `external/`, `ops.md` |
| Arguments and environment | `--job`; `BANTO_JOB`; label `banto.job`; the development command `dev seed-job` |
| Screen words of commands | `bnt whoami` prints `job=<job>` |
| Config | `[[delegate]] jobs` |
| Message bodies | the field `- Job:` of an item under `## Next candidates` |

The message kind `request` is `request` (`bnt post request`): it is a message that asks the lead for something, not a
job. Since jobs are called jobs, "request" has only this one meaning.

### Messages

| | |
|---|---|
| Do not use | 郵便, mail (not email or gmail) |
| Code identifiers | `Message`, `message`, `messages`; `names::MESSAGE_CODE_EVENT` |
| Stored values | reasons `no-message`, `message-done`; events `message-code`; events data key `message` |
| Ledger tables and columns | table `messages`; `deliveries.message`; index `messages_unread` |
| JSON keys | `message` (an ID; also the message object of `show <message ID> --json`), `messages` (the list of `show <job> --json`), `open_messages` |
| Screen words | message (one), messages |
| Files and modules | `src/message.rs`, `src/messageview.rs`, `tests/message.rs` |
| Arguments | `bnt wait --message` |

The message kinds are: question, info, final, answer, request, stop, report, rework.

### Permission prompt

The question of an agent's own permission system ("may I run this?"), not an ask of the banto and not an approval.

| | |
|---|---|
| Do not use | approval, ask (for this) |
| Code identifiers | `Perm`, `perm`, `perms`; `names::PERM_*` |
| Stored values | IDs `p<N>`; states `open`, `allowed`, `denied`, `closed`; events `perm-open`, `perm-answer`, `perm-done`, `perm-close`, `perm-tell`; reasons `perm-*`, `no-perm` |
| Ledger tables and columns | table `perms`; index `perms_unsettled` |
| JSON keys | `open_perms`, `perms`, `perm` |
| Screen words | permission prompt |
| Config | `[permission] ui` (`BANTO_PERMISSION_UI`) |
| Files and modules | `src/perm.rs`, `src/cli/perm.rs`, `src/hook/permission.rs`, `tests/perm.rs`, `tests/perm_hook.rs`; state folder `perms/`; hooks `permission`, `tool-done` |

### Decision

| | |
|---|---|
| Do not use | 判断点, point (a choice put to the user) |
| Code identifiers | `Decision`, `decision`, `decisions` |
| Stored values | the heading `## Decision N: <title>` in message bodies |
| Ledger tables and columns | `messages.decisions` |
| JSON keys | `decisions` |
| Screen words | decision (not "decision point") |
| Config | the always-ask ID `other-decisions` |
| Files and modules | `src/decisions.rs`; `share/docs/lead-decision.md` |

### Go

| | |
|---|---|
| Meaning | the record that a merge step went on without an approval: why nobody was asked |
| Code identifiers | `mergeask::EV_GO`, `mergeask::note_go` |
| Stored values | `events.ev` = `go`, data `head`, `base` (the commit of the base branch it was judged against), `repo_file` (the commit whose `bnt.toml` was read, or null), `bnt` (the version), `pr` (or null), and `by_user` (`mergeask::GO_BY_USER`: the answer of the user that approved the merge though nobody had to ask; absent without one); the event of the step (`automerge` or `merge`) has its seq in `go`, or `stopped` = `ask-all` (`mergeask::STEP_STOPPED`) when `bnt go off` stopped it |
| Files and modules | `src/mergeask.rs` |

### Why of a question

| | |
|---|---|
| Meaning | who settles a question that needs no approval: `hand` and `start` the user, `banto` the banto |
| Code identifiers | `message::QuestionWhy`, `names::QUESTION_WHY_EVENT` |
| Stored values | `events.ev` = `question-why`, data `message` (the id) and `why` |
| Screen words | `bnt post question --why <word>`; `Why <word>:` in the inbox of the banto |
| Files and modules | `src/message.rs`, `src/cli/post.rs` |

### Asking about everything

| | |
|---|---|
| Meaning | the state in which every item of the always-ask list counts as asked, whatever the config removes: for all jobs or for one job |
| Code identifiers | `askall::Asks`, `askall::Off`, `askall::in_force` |
| Stored values | `events.ev` = `go` with `op` = `off` (`reason`) or `on` (`said`, `prompt`: the seq of the `user-prompt` event); `job` is null for all jobs; `why` = `ask-all` in the `automerge` events it causes |
| Screen words | "Asking about everything"; the commands are `bnt go off` and `bnt go on` |
| Files and modules | `src/askall.rs` |

### Digest

| | |
|---|---|
| Meaning | the summary, once a day, of what was merged without an approval (numbered) and what was chosen for the user (lettered) |
| Code identifiers | `src/digest.rs`, `names::DIGEST_EVENT`, `names::DIGEST_TOLD_EVENT` |
| Stored values | `events.ev` = `digest` (the items, the counts and where the next one starts; without items nothing was said) and `digest-told` (data `digest`: the seq of the row that was printed); `job` is null |
| Screen words | digest; the command is `bnt digest` |
| Not the same | `bnt done --digest` marks the infos that the inbox bundled as done. Those are "bundled info", never "the digest" |

### Land

| | |
|---|---|
| Meaning | the lead's one command for the fixed steps before the merge approval (verify, reviewer, merge, cleanup, the integration verify, sync, the PR, the final draft) and after it; when the merge needs no approval, it goes on to the merge in the same run |
| Code identifiers | `names::LAND_CMD`, `names::land_why`, `src/cli/land.rs`; exit code `Code::Stopped` |
| Screen words | `bnt land`; `Ran: <step> (<result>)`, `Stopped: <why>` (exit 17), `Not yet: <what>` (exit 16) |
| Stored values | the why words of `Stopped:` (`names::land_why`): `rework`, `rework-max`, `worker-asks`, `worker-stopped`, `blocked`, `reviewer-fix`, `reviewer-unread`, `reviewer-launched`, `merge-conflict`, `later-wave`, `gate-wait`, `integration-failed`, `readers`, `sync-conflict`, `sync-max`, `pr-text`, `message`, `phase`, `pr-conflict`, `checks-failed`, `pr-closed`, `auto-off`, `pr-feedback`, `hold`; reasons `merge-conflict`, `readers` |
| Files and modules | `reports/land.log` in the job's folder |

### Other words

| Do not use | Use | Where |
|---|---|---|
| 台帳 | ledger | screen, docs and code |
| never-ask, 必ず聞く | always-ask | screen, docs and config; the help topic is `ask-rules`; there is no `help never-ask` |
| 聞き方 | ask rules | `share/docs/ask-rules.md`, `bnt help ask-rules` |
| `done --info` | `done --digest` | the argument; code `digest` |
| 負荷の門 | load gate | screen and docs; module `src/loadgate.rs` |
| 作業票 | brief | English in code (`src/brief.rs`) |
| 報告 | report | English in code |

`hc` (herdr-core) is the outside tool that runs the terminals; the Herdr app is another outside tool, and it is
optional. Say "hc terminal" (not "Herdr terminal"), "terminal banto" for a banto in an hc terminal (not "Herdr banto";
the other is the "SDK banto") and "terminal watcher" for the watcher of a terminal banto (not "Herdr watcher").

## Japanese input

Every word `bnt` writes is English. A few readers also take the Japanese forms that a lead may type when it writes in
Japanese: `パス:` for `Paths:`, `なし` for `none`, `失敗` and `成果物` for `failure` and `artifact`, `落とし穴` for
`pitfalls`, `## 次の候補` for `## Next candidates`, `- MCP の代わり:` for `- MCP fallback:`, a full-width colon after
a heading, and `，` or `、` between paths. These are kept as `*_JA` constants next to the English ones.

The core reads these Japanese forms too:

| Where | Japanese | English |
|---|---|---|
| decisions (`src/decisions.rs`) | `## 判断点 N:`, `## 経緯・試験詳細`, `- 決めること:`, `- 選択肢:`, `- 推奨:`, `- 理由:`, `- 選ばない場合:` (and `- 選ばない場合の影響:`), `- 要る承認:`, `なし`; option labels `案A`, `A案` | `## Decision N:`, `## History`, `- Decide:`, `- Options:`, `- Recommend:`, `- Why:`, `- If not chosen:`, `- Approval:`, `none`; `A` |
| next candidates (`src/backlog.rs`) | `- 理由:`, `- 依頼文:`, `- なし` | `- Why:`, `- Job:`, `- none` |
| handoff note headings (`src/handoff.rs`) | `話の続き`, `保留中`, `ユーザーの好み` | `Where we left off`, `On hold`, `User preferences` |
| empty words of a report (`src/reportdoc.rs`) | `なし`, `無し`, `（なし）`, `特になし` | `none`, `(none)`, `n/a`, `-` |
| report summary headings (`src/workers.rs`) | `未確認`, `前提`, `懸念`, `推測` | the English headings next to them |
| finish route and result (`src/lifecycle.rs`) | `終了`, `保留`, `待機`; `成功`, `失敗`, `中止` | `done`, `hold`, `wait`; `success`, `failure`, `abort` |
| queue `after:` reasons (`src/queue.rs`) | `／` before another condition | none |
| job identifiers in approval words (`src/message.rs`) | `＃<n>` | `#<n>` |

The ledger migration 1.9 turns the Japanese values of `jobs.result` (`成功`, `失敗`, `中止`) into English.

`bnt` writes none of these, so nothing reads them: a Japanese report template mark, `宣言:` and `決めた:` in message
bodies, the placeholder `（未記入）` of the report template, the body mark `決めた(後で可):` and Japanese last lines of
summarized or cut reports. There is no `help never-ask` and no `stats` subcommand (the stats are the separate binary
`bnt-stats`).
