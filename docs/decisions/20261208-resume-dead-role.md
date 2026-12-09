# Resume the saved session of a role whose agent died

Date: 2026-12-08. PR: #133

## Context

PR #127 made bnt notice a role whose agent died in a live terminal (`hc::Peer::Dead`: hc's `foreground.pid` is not the
agent pid in the ledger, and that pid is not alive). `bnt worker <task>` and `bnt reviewer <task>` then remove the
terminal and start the role over, and `bnt reopen <job>` rebuilds a lead terminal with only the shell left. A new
session loses everything the agent had read and decided; for a long worker that is most of its work.

Claude Code keeps every session as `$HOME/.claude/projects/<cwd with each character other than letters and digits
turned into ->/<session id>.jsonl`, and `claude --resume <id>` goes on with it under the same ID (`--fork-session`
would give a new one). bnt keeps the bound session in `terms.session_id` and its history in `term_sessions`. The SDK
lead already resumes on reopen (`sdk::reopen_lead_host`).

Two things make a resume risky. Claude restores the session's saved permission mode on resume unless
`--permission-mode` is passed (code.claude.com/docs/en/sessions; the exact list of flags is unverified). And a resume
from another folder can hang on "resuming conversation" (anthropics/claude-code issue 24267).

## Decision

- When the role's agent is `Dead`, `bnt worker`, `bnt reviewer` (a reviewer of this round; one from an earlier round
  starts fresh) and `bnt reopen` (a terminal lead whose screen shows only the shell and whose agent is `Dead`) read the
  saved session (`context::saved_session`: `terms.session_id`, else the newest `term_sessions` row of that term, job
  and role) before `register_term` clears it.
- They resume only when the agent kind has a resume form (`agent::Profile::resume_arg`: claude `--resume`, codex none)
  and the session's record is in the folder of the same cwd (`agent::can_resume`; a worker's worktree made just now
  does not count). Otherwise they start fresh as before. `bnt worker --fresh` always starts fresh.
- The resume is the usual launch (`launch::hc_run_args`: the same name, cwd, labels, env and every role argument,
  `--permission-mode auto` included) with `--resume <id>` after the agent's path and a resume prompt
  (`launch::resume_prompt`: the agent was restarted, background shells such as `bnt wait` ended, run `bnt next`). Only
  `BANTO_BIND` is new. The old terminal is killed and removed before `hc run`.
- The bind of a resume launch is marked with the session (`context::mark_resume`, meta `resume_of:<bind>`).
  `context::bind_session` binds a marked bind only from a `resume` of that session; a resume of another session (a
  child `claude --resume`) and a startup are ignored. When the SessionStart input has `permission_mode` and it is not
  the launch's mode, the mark becomes refused (nothing binds the bind any more). Every other rule stays.
- `launch::start_role` runs the launch and `workers::wait_started`. A resume counts as started only when its binding
  came (`Boot::needs_mark`); a refused mark stops the wait at once. When it does not start, the terminal is stopped and
  removed, the old mark dropped, and the role launched again with a new bind and a new session. The normal launch
  waits as before; only the resume path can wait up to the start limit.
- The model: `RoleBind` in `spec/Handoff.qnt` (its own module; the banto's handoff instances do not change), with the
  broken variant `RoleBindAnyResume` (a resume binds any marked bind) that breaks `ResumeBindsOwnSession`.
  `src/launch.rs` is mapped to it in `spec/map.txt`.

## Options not chosen

- Restart fresh always (today): simple, but a dead worker loses its work and its reasoning.
- `claude --continue` in the cwd: picks the newest session of the folder, which can be another role's (a reviewer and
  its worker share the worktree).
- Trust the saved permission mode: a session saved in another mode would run without the gate the role was started
  with.
- Resume from another cwd (when the worktree moved): can hang the agent, so it starts fresh instead.

## Unverified

- Whether claude takes a transcript that ends in the middle of a turn (a `tool_result`, or a broken last line) cleanly.
  bnt cannot run claude in tests; the fakes only check the arguments and the binding.
- Whether `--permission-mode` on resume always wins over the saved mode (the docs table), and whether the SessionStart
  input of a resume carries `permission_mode` (an earlier measurement saw none at startup). Without it the mode is not
  compared, and bnt relies on the passed flag.
- Whether a resumed session keeps its ID in every claude version (without `--fork-session` the docs say it does).
