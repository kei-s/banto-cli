# An agent does not act as the screen

Date: 2026-12-12. PR: #<n>

## Context

The screen (the `ui` role) writes the user's answers to the ledger. Later the user will also allow or deny an agent's
permission prompt from it. Before that, the ways in which an agent can act as the screen are narrowed.

`bnt` took the `ui` role from the environment alone (`BANTO_ROLE=ui`). The only guard was the PreToolUse hook, which
reads the text of a Bash command, so the same assignment inside a script file passed.

The screen, the agents and `bnt` all run as the same OS user. So this is a guard against slips, not against an agent
that tries to get around it. The user chose this level; signing an answer with a passkey is decided later.

## Decision

### A `ui` write from below an agent is refused

- Every write of the `ui` role passes `Ctx::require_role`, and the check is there, once. It walks the parents of the
  calling process to the top. When one is the agent of the banto, or of a role of a job that is not done, it exits 3
  with the reason `ui-from-agent`, and nothing is written.
- When the list of processes cannot be read, or the parents cannot be followed to the top, it refuses too, with the same
  exit and reason. The hook keeps its own rule (it lets through when it cannot tell), because it runs on every Bash
  command of every agent.
- Reads of the `ui` role do not run the check and start no process. Opening the ledger as `ui` reads the list of agents
  from it (one query).
- The other roles and a person are not checked.
- The walk is one function, `sys::ancestors`, shared with the hook. It tells "could not read" (None) from "no parents",
  and whether it reached the top. The hook keeps its limit of 10 levels; this check has none.
- The list of agents is one function, `context::agent_pids`, also shared with the hook: the pid that SessionStart or
  `bnt banto register` remembered (`term_pid:` in meta), and the pid an Agent SDK host claimed with (`convs.owner_pid`:
  the claude it started) while that conversation has not ended. An SDK banto is in both; an SDK lead is in the second
  from its claim, and in the first once its SessionStart hook ran.
- A pid can be given again after an agent died without its row being cleared, and a false refusal would shut the user
  out of the screen. So a process that started more than 60 seconds after the ledger last recorded the agent with that
  pid (the `term` event, or `convs.state_at`) is not read as that agent. The age comes from the same call of ps.

### The hook stops keys and messages that can act as the user

- `hc keys` and `hc send` in the Bash of a lead are denied, and for the banto they become ask (the user's permission
  button), the same two forms as a merge that does not go through `bnt`. Either can press Yes on another agent's
  permission prompt. A message to an agent is `bnt post`, and `hc interrupt` cancels. Workers and reviewers were denied
  already. The keys and messages `bnt` itself sends are its own child processes and do not go through the hook.

### Guide changes

- `share/docs/lead.md`: the line that lists what the hook stops in the lead's session gets `hc keys` and
  `hc send`. The hook is the check; the line only says what it does, and it was no longer true.

## Options not chosen

- Stop `hc keys` and `hc send` only while the target waits for a permission: the state can change before the key
  arrives, and a lead has no other use for them.
- Write both as `[[guard]]` rules: an `--approve` answer opens those, and this must not be opened by one.
- Deny, in the hook, requests to the address of the screen (a network client or inline code with the address in its
  arguments), with the addresses in a config key. This was built and taken out before the merge. The user decided that a
  guard that needs a setting does not go in, and a default address cannot be in the code, because it is a value of the
  user's machine.
- Run the check when the ledger is opened (where the role is resolved): the screen polls `status`, so ps would run on
  every poll.
- Let the write through when the processes cannot be read, as the hook does: a write is rare and a person can run it
  again, while a wrong answer in the user's name is not seen.
- Tell an agent by the name of its process (`claude`, `node`): it would also refuse the user's own session, and the name
  differs between agents.
- A login or a key for the screen: decided later, with the passkey.

## Unverified

- Ways that stay open: a process cut off from its parents (nohup, setsid and so on), `hc run` in another terminal,
  writing the ledger file or the SDK socket directly, changing bnt or its settings, and an agent the ledger does not
  know (the user's own session).
- An agent can send a request straight to the address of the screen, with the token that is in the page. The screen then
  calls `bnt` itself, so the call does not come from below an agent and is not refused. To close this, the screen's own
  side is to refuse a connection that comes from an agent's process, with no setting. That is separate work.
- Ways the hook does not see `hc keys` and `hc send`: inside a script file, or built from variables. `hc run`, `hc exec`
  and other terminals are not stopped for a lead or the banto.
- The check was run with shells in the place of agents, not below a real claude on a terminal or on the Agent SDK.
- If the clock is set forward by more than 60 seconds while an agent runs, the agent may read as a later process with
  its pid, and the check lets its call through.
