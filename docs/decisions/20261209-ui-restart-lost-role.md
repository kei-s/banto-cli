# The screen restarts a lead that does not run

Date: 2026-12-09. PR: #<n>

## Context

The owner wants a button on the screen (paddock, the `ui` role) that wakes again a lead or worker whose agent is lost.
Until now the `ui` role could write only `post answer`, `ask answer`, `pause` and `resume`; only the banto could run
`bnt reopen <job>`.

What was true before this change:

- Roles in the Agent SDK host (`src/sdk.rs`): the banto (`bnt banto start --sdk`) and the lead of a job on surface sdk
  (`launch_lead_host`, `reopen_lead_host`). Workers and reviewers always run in terminals, also in an sdk job
  (`tests/surface.rs` `worker_stays_terminal_in_sdk_job`); convs never has a worker or reviewer row.
- What "does not run" means:
  - an SDK conversation whose convs state is `lost` (`sdk::ConvState::Lost`): the host wrote `bnt sdk state … lost`
    (`exited`, `version`, `api-key`, a stale relaunch), or bnt found the host gone (`sdk::mark_lost_hosts`: no
    answer on the socket and a dead owner pid, why `host-gone`; a row never claimed within the grace, why
    `never-claimed`; a failed relaunch, why `launch-failed`). `closed` also ends a conversation, but only by cleanup,
    replace or reopen.
  - a terminal that ended or that hc does not know (`hc::Peer::Gone`, `hc::Presence::Gone`).
  - a live terminal with only the shell left (`hc::Presence::Shell`); when the agent pid in the ledger is gone it is
    `hc::Peer::Dead` (decision 20261208-detect-dead-agent).
- `bnt reopen <job>` on an open job (starting, active, awaiting final, waiting) whose lead is not live makes T10 (to
  active), on a closing job T11 (stays closing), on a held job T9 (`jobstate::next`); a live lead is refused (exit 4) and
  an unknown one (hc does not answer) is exit 13. A terminal lead with only the shell and a `Dead` agent resumes its
  saved session (decision 20261208-resume-dead-role); an sdk lead resumes its last conversation
  (`sdk::reopen_lead_host`).
- A gap: for an sdk job, "live" was only "the host's terminal is live" (`hc::is_live`). A host that ended can leave its
  terminal (hc keeps a terminal whose command ended), so `bnt reopen` refused a lost sdk lead as "the agent runs".
- A worker whose agent is gone or dead is already handled by its lead: `bnt wait` returns "stopped" for a `Gone` or
  `Dead` worker with the hand `bnt worker <task>` (which restarts it and resumes its saved session), and the
  `agent-dead` alarm wakes the banto for a worker that owes its lead a report.

## Decision

- `bnt reopen <job> [--json]` may be run by the `ui` role (`BANTO_ROLE=ui`). The banto keeps every use it had. One
  command, not a new one: the ui case is the same transition (T10, T11) and the same start code
  (`lifecycle::reopen_launch`), only narrower, so a second name would repeat the choice.
- The ui narrowing is one plain function, `lifecycle::ui_may_reopen`, called by `reopen_tx` before the transition:
  starting, active, awaiting final, waiting and closing pass; held is refused (`job-held`: reopening a held job is the
  banto's decision, with its overlaps and its request); done is refused (`job-done`). The lead's liveness is then
  checked as for the banto (`lead-alive`, `lead-unknown`).
- The ui reopen reads no stdin, so it posts no request. It gives no answers or approvals and changes no job state other
  than the transition of the relaunch (T10 or T11). The events actor of its note is `ui`.
- For an sdk job, the lead counts as live only when its host terminal is live and its newest lead conversation has not
  ended (`sdk::lead_ended`); `reopen_launch` first runs `sdk::mark_lost_hosts`, so a host that went down is written
  lost. This fixes the gap above for the banto too. `reopen_lead_host` stops the old terminal before it starts the
  host again.
- Workers: the ui command does nothing for them. The lead recovers them (see Context); if the lead itself does not
  run, the screen restarts the lead and the restarted lead reads its workers with `bnt next` / `bnt wait`.
- New reason words (`crate::error::Reason`): `no-job` (exit 2; also given by every command that resolves a job when no
  job has the name, in place of `usage`), `lead-alive` (4), `lead-unknown` (13). `reopen` also gives `job-done` and,
  for the ui, `job-held`. `jsonout::JSON_VERSION` stays 4: only a new command output and new reason words are added.
- The model does not change (`Spec-unchanged`): the ui path takes only transitions JobLife already has (T10, T11 under
  `ReopenDown`) and refuses one more case before any write; the sdk liveness is the input `live` of `Reopen`, read
  from one more source.

### Contract for paddock (job q93)

Command (run with `BANTO_ROLE=ui`, no stdin needed; stdin is not read):

```
bnt reopen <job> --json
```

`<job>` is the job name (`status --json` `jobs[].name`) or its short name. Show the button when the job is open (not
held, not done) and its lead does not run: an sdk lead whose `convs[]` row (role lead, that job, newest) has state
`lost`, or a terminal lead whose terminal is gone or dead (`terms` status `gone`, `dead`, or the `agent-dead` /
`sdk-lost` alarm of the job).

Exit codes and reasons (stdout is one JSON line in both cases):

| exit | reason | meaning | changed |
|---|---|---|---|
| 0 | — | the lead was started again | the lead's terminal or host, the job state (T10: to active; T11: stays closing), the lead's conversation |
| 2 | `no-job` | no job with that name | nothing |
| 2 | `usage` | bad arguments, or a short name that more than one open job has | nothing |
| 3 | `context` | not run as ui or banto, or the ledger cannot be read | nothing |
| 4 | `lead-alive` | the lead runs (no need to restart) | nothing |
| 6 | `job-held` | the job is held (only the banto reopens it) | nothing |
| 6 | `job-done` | the job is done | nothing |
| 13 | `lead-unknown` | hc does not answer, so bnt cannot tell | nothing |
| other | `error` and the words of the exit | the agent or hc could not start (look at `exit` and stderr) | the ledger may be written; run it again after the fix |

Success JSON (keys besides the head may be added later; none is removed without raising `json`):

```json
{"schema":"1.12","json":4,"generated_at":1765263600000,"ok":true,"job":"20261209-demo","role":"lead","term":"bnt-demo","surface":"sdk","rule":"T10","state":"active","resumed":true,"session_id":"0b6c…","posted":null,"unread":2}
```

- `surface`: `sdk` or `term`. `rule`: `T10` or `T11` (the banto can also get `T9`). `state`: the job state after.
- `resumed`: true when the saved session goes on; `session_id` is that session (null when false). An sdk lead resumes
  its last conversation; a terminal lead resumes only when its agent was `Dead` and its session can be resumed in the
  same folder, else starts fresh.
- `posted`: the request message id (always null for the ui). `unread`: the messages handed to the lead at start.

Failure JSON: the shared failure form of `--json` (`jsonout::fail_json`):

```json
{"schema":"1.12","json":4,"generated_at":1765263600000,"ok":false,"exit":4,"reason":"lead-alive"}
```

## Options not chosen

- A new command (`bnt restart <job>` or `bnt ui restart`): the same transitions and start code under a second name.
- Let the ui reopen held jobs too: T9 is a judgment (overlapping declarations started meanwhile, a request body); it
  stays the banto's.
- A ui command for workers: the lead already restarts them; a second path from the screen could start a worker the
  lead is about to restart (two terminals for one task).
- Keep "live" for sdk as "the terminal is live": a lost lead whose terminal stayed could not be restarted by anyone.

## Unverified

- Whether a real hc keeps the host's terminal after `bnt-sdk-host` exits in every setup (the tests use the fake hc).
  Either way the conversation state now decides.
- The paddock side (q93) is not built yet; the contract above is what it will read.
