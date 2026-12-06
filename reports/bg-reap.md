# CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP

Date: 2026-12-06. Claude Code checked: 2.1.337.

## Verdict: works

The variable exists, the official docs name it, and the installed binary skips the memory-pressure reap of background
shells when it is `1` (also `true`, `yes`, `on`, any case, spaces trimmed). Other values (`0`, empty, `2`, …) leave the
reap on. bnt now gives `CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP=1` to every claude it starts.

## (1) The official docs

- "Interactive mode" https://code.claude.com/docs/en/interactive-mode (background tasks). Seen through WebSearch (no
  WebFetch tool in this session), so these are the search tool's excerpt and summary, not a verbatim copy of the page:
  > On macOS and Linux, Claude Code stops your running background tasks when the operating system reports critical
  > memory pressure, provided the session has been idle for at least 30 minutes and no turn or suba[gent is running]

  and, from the same page in the summary: on by default, turned off by setting `CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP`
  to `1`; Windows has no memory-pressure signal, so the variable does nothing there; the debug log says why tasks were
  stopped or left running.
- "Environment variables" https://code.claude.com/docs/en/env-vars: the search results and a docs issue
  (https://claudeissues.com/issue/71459-docs-background-shell-docs-omit-memory-pressure-reaping-and-claude-code-disable,
  third-party mirror) say this page does not list the variable. Not checked on the page itself.
- Release notes: the search summary says v2.1.193 added the reap and the variable
  (https://github.com/anthropics/claude-code/releases/tag/v2.1.193). Not read directly.

## (2) The installed binary

`command -v claude` → a link to `$HOME/.local/share/claude/versions/2.1.337` (Bun single-file binary, JS readable with
`grep -a`). The name appears 5 times.

- Env table (the variable is parsed by `U.bool()`):
  `CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP:()=>yi` … `yi=U.bool()`
  `U={…,bool:()=>m,…}`, `m=r((e)=>Ie(e))`,
  `function Ie(n){if(!n)return!1;…let e=String(n).toLowerCase().trim();return["1","true","yes","on"].includes(e)}`
  So only `1`/`true`/`yes`/`on` turn it off.
- The reap, in the function that sets up each background shell:
  ```
  if(!pe()&&!r.CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP){ … ze=(Ve)=>{ …
    if(Ve!=="critical") bt=`pressure level … is not critical`;
    else if(Ze<Dhn) bt=`session active in the last ${Dhn/60000}m`;      // Dhn=1800000 (30 min)
    else if(<a turn runs>()) bt="a turn is running";        // minified name replaced
    else if(C5(s.all())) bt="delegated agents are running";
    else if(… started soon after an earlier pressure reap …)
    else if(kt=Rhn(),!kt.scarce) bt="host memory is not scarce";      // Linux: /proc/meminfo; macOS: kernel verdict as is
    …
    t(`LocalShellTask ${e}: reaped under critical memory pressure after … idle`), Z.cause="memory_pressure",
    Fhn(U,"memory_pressure") };
    process.on("memoryPressure",ze) … }
  ```
  With the variable on, the `memoryPressure` handler is never registered for the shell.
- The text that turns it off, shown to the model after a reap:
  "The user can turn this behavior off by starting Claude Code with CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP=1 in its
  environment; setting it from a shell command has no effect." So it must be in the env claude starts with, which is
  what `role_env` / `host_env` do.

## (3) What changed

- `src/agent/claude/mod.rs`: `BG_SHELL_PRESSURE_REAP_VAR` / `BG_SHELL_PRESSURE_REAP_OFF` with a doc comment,
  `bg_shell_pressure_reap_env`, and `role_env` adds it. `silent_turn_reminder_env` and the new function share
  `caller_or` (a caller's value wins).
- `src/agent/mod.rs` (outside the brief's SCOPE): `host_env` is where the SDK host's start env is built (the
  `silent_turn_reminder_env` precedent lives there), so the variable is added there. `src/sdk.rs` needed no change.
- `sdk-host/src/host.ts`: `buildEnv` sets `1` when the caller has no value (like the silent-turn variable);
  `sdk-host/test/host.test.ts` checks it.
- `tests/worker.rs`: `worker_claude_keeps_background_shells_under_memory_pressure` (fake hc run args hold `…=1`) and
  `worker_claude_gets_the_callers_own_pressure_reap_value` (caller `…=0` → `…=0`, no `…=1`). Both fail with the
  `role_env` line removed (checked).
- `docs/decisions/20261206-bg-shell-pressure-reap.md`.

Spec-unchanged: only a start environment value of claude is added; no message, delivery, wait, wake or state transition
of any model changes.

## Noticing a killed wait

What Claude Code does when it reaps (from the binary): the shell gets status `killed` with stop cause `memory_pressure`.
A `task-notification` (priority `next`) goes to the session, which starts a new turn. Its summary is
`… "<description>" was stopped because the system is running low on memory`, and with it comes the text "This is not a
failure of the command … Do not start it again on your own … Report what was stopped and why, and start it again only
when asked." The debug log gets `LocalShellTask <id>: reaped under critical memory pressure after <n>m idle`.
So the lead does get one turn, but it is told not to restart. The same path runs for the stop cause `deadline`
("stopped after reaching its background time limit"), which a server flag turns on. The variable does not cover that.

What bnt has today:
- The wait lock is a flock (`wait::waiting_for_message`), so it is free as soon as the wait dies.
- `deliver::hand_back_lost_waits` (Mail.qnt DeadWaitFound) gives back messages that a killed wait had taken, and the
  watcher redelivers them to the idle lead. So messages still reach the lead.
- Nothing notices that the lead should be in a background wait or land and is not. The work that only the wait does
  (verify reservations, gate reruns, the land steps, the PR state) stops silently. The Stop hook of the lead
  (`src/hook.rs`, around the `waiting_for_message` check) only acts when there are unread messages.

Options:

1. **Lead Stop hook: block when the step is a background wait/land and no wait runs.** At the lead's Stop with no
   unread messages: if the lead's next step is the background wait or land (`guide.rs` already decides that step) and
   `waiting_for_message` is false, block once per span with the one command to run again in the background (the
   decision overrides the "do not start it again" text). It catches the reap at the exact turn the task-notification
   starts, and also the deadline stop and any other kill. Files: `src/hook.rs`, `src/guide.rs` (expose "the step is a
   background wait"), `spec/` (the Stop/Wait model gets a "lead idle without wait" step), `tests/` (a hook test).
   Size: about 60-120 lines + a test + model change.
2. **Alarm `lead-no-wait` that wakes the banto.** In `alarm::collect`: a lead term idle/done for more than N minutes,
   its job not done or held, no wait lock, no open question/final → an alarm in the `WAKE_KINDS`. The banto then tells
   the lead to run the wait again. Catches leads that never get a turn too (for example, a reap with no notification
   delivered). Files: `src/alarm.rs`, `src/names.rs` (alarm word), `src/config.rs` (N minutes, maybe), a status/alarm
   test, `spec/` for the wake. Size: about 80-120 lines + tests. Slower (N minutes) and goes through the banto.
3. **Heartbeat of wait in the ledger.** `bnt wait`/`land` writes a `last_seen` every loop; status and the banto read a
   stale one. Mostly duplicates the flock (which is already a reliable "alive" signal) and needs a schema change and
   writes every loop. Files: `src/wait.rs`, `src/ledger.rs` (migration), `src/alarm.rs`, tests. Size: 150+ lines. Not
   recommended.

Not usable: reading the transcript for the reap text. It depends on Claude Code wording and needs a transcript scan.

Recommendation: option 1. It is deterministic, it runs at the same turn the reap creates, and it reuses the flock and
the next step bnt already has. Add option 2 later only if a lead is seen idle without a turn.
