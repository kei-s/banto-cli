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
| Command | `bnt`; the other binaries and scripts: `bnt-stats`, `bnt-install`, `bnt-rollback`, `bnt-sdk-host` (provisional) |
| Code identifiers | crate `banto_cli`; `names::BIN`, `names::CRATE`, `names::ENV_PREFIX`; `Env::banto`, `Env::banto_flag`, `Env::banto_num` |
| Stored values | ledger file `banto.db`; backup files `banto-<time>.db`; terminal labels `banto.role`, `banto.job`, `banto.task`; branches `banto/<theme>--<task>`; Herdr tab IDs `tbbanto-<lead>-<secs>`; plugin and marketplace name `banto` |
| Ledger tables and columns | none |
| JSON keys | `name: "banto-cli"`, `bin: "bnt"` (values, not keys) |
| Screen words | `bnt` for the command; `bnt: <reason>` and `Fix: <fix>` on stderr |
| Files and modules | state `~/.local/state/banto/`; config `~/.config/banto/config.toml` (or `$XDG_CONFIG_HOME/banto/`); guides `~/.claude/banto/`; binary link `~/.claude/banto/bin/bnt`; releases `~/.local/share/banto/releases/` |
| Environment | prefix `BANTO_`: `BANTO_ROOT`, `BANTO_CONFIG`, `BANTO_DEV`, `BANTO_ROLE`, `BANTO_JOB`, `BANTO_TASK`, `BANTO_HC_BIN`, … |

### Roles

| | banto | lead | worker | reviewer | autopilot |
|---|---|---|---|---|---|
| Do not use | foreman, 牧場長 | herder, 牧童 | dog, 牧羊犬 | vet, 獣医 | conductor, 進行役 |
| Code identifiers | `Banto`, `banto_*`, `BANTO_*` (`register_banto`, `BANTO_DOC`) | `Lead`, `lead_*`, `LEAD_*` (`LEAD_DOC`, `max_leads`) | `Worker`, `worker_*`, `WORKER_*` | `Reviewer`, `reviewer_*`, `REVIEWER_*` | `RETIRED_TABLE_AUTOPILOT` |
| Stored values (role, actor) | `banto` | `lead` | `worker:<task>` | `reviewer:<task>` | none (the role is retired) |
| Ledger tables and columns | none | none | `tasks.worker` | none | none |
| JSON keys | role values as above | role values as above | `worker` | `reviewer` | none |
| Screen words | banto | lead | worker | reviewer | autopilot |
| Subcommands | `bnt banto register`, `bnt banto start --sdk`, `bnt banto handoff` | none | `bnt worker <task>` | `bnt reviewer <task>` | none |
| Config | table `[banto]` (`subscriptions`); `[limits] banto_context_k` | `[models] lead`; `[limits] max_leads` | `[models] worker` | `[models] reviewer` | `[autopilot]` is retired: read only to warn |
| Environment | `BANTO_SUBSCRIPTIONS`, `BANTO_CONTEXT_K` (see the rule below) | `BANTO_LEAD_MODEL`, `BANTO_MAX_LEADS` | `BANTO_WORKER_MODEL`, `BANTO_WORKER_IDLE_MS` | `BANTO_REVIEWER_MODEL` | none |
| Files and modules | `share/docs/banto.md`; state folder `banto/` (handoff notes); Herdr tab `banto` | `share/docs/lead.md`, `lead-start.md`, `lead-workers.md`, `lead-merge.md`, `lead-install.md`, `lead-decision.md`, `lead-finish.md` | `share/docs/worker.md`; `src/workers.rs`, `src/workercmd.rs`, `tests/worker.rs`; `reports/<task>.worker-verify.log`; Herdr tab suffix `-workers` | `share/docs/reviewer.md`; `reports/<task>.reviewer.md` | none |
| Events and meta | `banto-ask`, `banto-handoff`; meta `banto_hold`, `banto_kick`, `banto_taken:`, `hook_stop_last:banto-ask-relay`; SDK terminal names `banto-sdk-<secs>` | none | none | none | none |

Rule: an environment variable never repeats the product prefix. Where the role banto would follow it
(`BANTO_BANTO_…`), the role word is dropped, because only the banto has the setting: `BANTO_CONTEXT_K`,
`BANTO_SUBSCRIPTIONS`.

Allowed: `watchdog` (not the role word).

### Job

| | |
|---|---|
| Do not use | 依頼, request (in the meaning "a unit of work"), `req` |
| Code identifiers | `Job`, `job`, `jobs`; `names::JOBS_DIR`, `JOB_BACKUP_DIR`, `JOB_OPS_FILE`, `INSTALL_JOB_ENV` |
| Stored values | reasons `job-held`, `job-done`; events data `job`, `jobs` |
| Ledger tables and columns | table `jobs`; column `job` in every table that refers to a job (events, messages, tasks, terms, declares, ops, convs, steps, judges, asks); `backlog.source_job`, `backlog.when_job`; indexes `jobs_live_short`, `events_job_ev`, `messages_job_kind` |
| JSON keys | `job`, `jobs` |
| Screen words | job |
| Files and modules | `~/.local/state/banto/jobs/<job>/` with `briefs/`, `reports/`, `wt/`, `backup/`, `external/`, `ops.md` |
| Arguments and environment | `--job`; `BANTO_JOB`; label `banto.job` |

The message kind `request` is `request` (`bnt post request`): it is a message that asks the lead for something, not a
job. Since jobs are called jobs, "request" has only this one meaning.

### Messages

| | |
|---|---|
| Do not use | 郵便, mail (not email or gmail) |
| Code identifiers | `Message`, `message`, `messages`; `names::MESSAGE_CODE_EVENT` |
| Stored values | reasons `no-message`, `message-done`; events `message-code`; events data key `message` |
| Ledger tables and columns | table `messages`; `deliveries.message`; index `messages_unread` |
| JSON keys | `message` (an ID), `messages`, `open_messages` |
| Screen words | message (one), messages |
| Files and modules | `src/message.rs`, `src/messageview.rs`, `tests/message.rs` |

The message kinds are: question, info, final, answer, request, stop, report, rework.

### Decision

| | |
|---|---|
| Do not use | 判断点, point (a choice put to the user) |
| Code identifiers | `Decision`, `decision`, `decisions` |
| Stored values | the heading `## Decision N: <title>` in message bodies |
| Ledger tables and columns | `messages.decisions` |
| JSON keys | `decisions` |
| Screen words | decision |
| Files and modules | `src/decisions.rs`; `share/docs/lead-decision.md` |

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

Herdr and hc are the names of outside tools.

## Japanese input

Every word `bnt` writes is English. A few readers also take the Japanese forms that a lead may type when it writes in
Japanese: `パス:` for `Paths:`, `なし` for `none`, `失敗` and `成果物` for `failure` and `artifact`, `落とし穴` for
`pitfalls`, `## 次の候補` for `## Next candidates`, `- MCP の代わり:` for `- MCP fallback:`, a full-width colon after
a heading, and `，` or `、` between paths. These are kept as `*_JA` constants next to the English ones.

`bnt` writes none of these, so nothing reads them: a Japanese report template mark, `宣言:` and `決めた:` in message
bodies. There is no `help never-ask` and no `stats` subcommand (the stats are the separate binary `bnt-stats`).
