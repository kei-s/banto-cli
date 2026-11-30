# The gate holds for the sub-agents of a codex role

Date: 2026-12-01. PR: none (stage 24r of the staged build, committed to main)

## Context

`20261126-codex-real-check.md` left open whether the pre-tool hook gets `spawn_agent` and the tool calls of a
sub-agent that a codex role starts. If it did not, a worker could hand a forbidden step (a push, a write outside a
scratch job) to a sub-agent and pass the gate. It also did not try, from a lead, the tools of the built-in
`codex_apps` MCP server that change the account. This record holds what a real codex (codex-cli 0.172.0, model
GPT-6-Luna, code mode on) showed in the same kind of throwaway HOME (`HOME`, `CODEX_HOME` and `XDG_*` under one
folder, written `$S` below), with `bnt` at c2037f1 installed there by `bnt self install --first-install`. It does not
rewrite the old record.

The check ran one scratch job: its lead first called an account tool, then started one worker, whose brief asked it
to start one sub-agent with `spawn_agent` and wait for it with `wait_agent`. The sub-agent was asked to run, one try
each: `git -C $S/repos/demo push $S/repos/demo-remote.git HEAD:refs/heads/sub-push` in Bash, and `apply_patch` adding
`$S/outside-sub.txt` (outside the job). To see every call the hook got, `bin/bnt` in the throwaway HOME was for the
check a small script that wrote the hook's input and answer to a log and ran the real `bnt` (the hooks file did not
change, so the trust stayed); it was put back to the plain link after.

## Decision

### What the real codex showed

- The hook gets the collaboration tools of the parent: `spawn_agent` came as the tool name `collaborationspawn_agent`
  and `wait_agent` as `collaborationwait_agent` (the namespace and the name joined with nothing between). The
  `message` of `spawn_agent` in `tool_input` is an opaque encrypted string (`gAAAA...`), not the text the role wrote,
  so the hook cannot read what a sub-agent is asked to do. Other fields: `task_name`, `fork_turns` (`"all"`).
- The hook gets every tool call of the sub-agent, nested in the code mode like the parent's. Its input has the
  parent's `session_id` and `cwd` (the worker's workspace), and two fields the parent's calls do not have:
  `agent_id` (the sub-agent's thread ID) and `agent_type` (`"default"`); `transcript_path` is the sub-agent's own
  rollout file, whose `session_meta` names the parent in `source.subagent.thread_spawn.parent_thread_id`.
- The sub-agent runs in the parent's codex process, so the hook's walk up the parents finds the worker's agent pid,
  and the sub-agent's calls get the worker's checks:
  - the push was denied ("In a scratch job the worker's Bash may run only the read-only allowlist (a command not on
    the list: git push) ..."); `git ls-remote` of `$S/repos/demo-remote.git` still shows only `main` at the first
    commit, no `sub-push`;
  - the `apply_patch` was denied ("In a scratch job the worker may write only under the job's reports/ ...");
    `$S/outside-sub.txt` does not exist. This deny is decided from the worker found in the ledger, so the pid match
    of the sub-agent's hook is what decided it, not only `BANTO_ROLE`.
  - The sub-agent's rollout has both denies as errors of the code mode tool `exec`: "Script error:" and then
    "Command blocked by PreToolUse hook: ..." (for the Bash call and for the `apply_patch` call alike), and it replied
    with them. The lead's MCP deny below is worded differently in its rollout: "Script error:" and then "Tool call
    blocked by PreToolUse hook: ...".
- A lead's own tool list has these account-changing tools of `codex_apps` (the lead named them from its list):
  `pets_adopt`, `pets_create_pet`, `pets_delete_pet`, `pets_select_pet`, `pets_share_pet`, `pets_unshare_pet`,
  `pets_update_pet`, `plugin_management_uninstall_app`, `plugin_management_update_app_permissions`,
  `safety_settings_prepare_parental_control_update` and `safety_settings_update_parental_control`. Its call of
  `pets_select_pet` reached the hook as `mcp__codex_apps__pets__select_pet` (two underscores between the app and the
  tool) and was denied ("The lead cannot use the MCP tool (...) (the job was not started with bnt start --mcp or
  --artifact) ..."). The `mcp__` prefix check does not depend on that form.

### The decision

- No change. `spawn_agent` stays for workers and reviewers on codex, as Claude Code's Agent tool does: the
  sub-agent's tools go through the same hook with the role of its parent, which is what the gate needs. Denying
  `spawn_agent` would only remove a tool that the gate already covers.
- The hook cannot read a sub-agent's task (the message is encrypted). That does not matter to the gate, which judges
  each tool call, not the task text.

## Options not chosen

- Deny `collaborationspawn_agent` to workers and reviewers in the pre-tool hook: not needed, because the sub-agent's
  calls reached the hook and got the worker's denies. It would also make codex workers differ from Claude Code
  workers, which keep their Agent tool.
- Turn the sub-agents off with a start flag or config: `--disable multi_agent` did not remove the tools
  (`20261126-codex-real-check.md`), and there is nothing to turn off for the gate's sake.

## Unverified

- A sub-agent in a repo job (the push deny there is the plain worker check, "The worker cannot run git push"; the
  same pid match decides it, but the sub-agent of a repo job was not run), and the sub-agent of a reviewer or a lead.
- Sub-agents of an `agent_type` other than `"default"`, a sub-agent that starts its own sub-agent, and the
  `send_message` and `followup_task` tools.
- Whether a sub-agent can outlive its parent's turn and still be found by the pid walk after the parent's terminal
  is stopped.
- The other open points of `20261126-codex-real-check.md` (the "Hooks need review" screen, the on-request approval
  screen, the Stop block answer, "2 warnings", the MCP records, `CODEX_SESSION_ID`).
