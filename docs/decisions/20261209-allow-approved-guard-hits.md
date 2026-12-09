# The pre-tool hook answers allow for an approved guard hit

Date: 2026-12-09. PR: #140

## Context

In an `--artifact` job, the lead asked to delete its own test page, and the banto answered with
`--approve data-delete`. The lead then called `mcp__claude-artifacts__delete_artifact`, and Claude Code showed its
Yes/No permission prompt, so the user had to approve a second time in the terminal. The session ran in auto mode.

The user config had `[[guard]]` rules for billing only, so `guard_gate` found no hit, and `lead_mcp` let the call through
(an `--artifact` lead may use the Artifact tools). The hook wrote nothing, and Claude Code's own permission flow asked.
Even with a hit and an approval, `guard_gate` returned no answer, so any approved guarded call could get the same
prompt. The Claude Code hooks reference says a PreToolUse `"allow"` skips the permission prompt (except for the actions
no mode auto-approves, and ask and deny rules of the settings).

## Decision

- `Decision` gets `Allow`. When a tool call hits a guard rule and the job of the lead, worker or reviewer has an
  answer with `--approve <kind>` of the rule's kind, the hook answers `"allow"` with a reason that names the kind and
  the rule.
- The allow is given only after the other checks of `decide` (now `decide_checks`: the banto's allowlist, the MCP
  rules of workers and leads, the write targets, the Bash checks) give no answer. A deny of those checks wins. A call
  that matches no rule gets no answer, as before. Without the approval the deny is the same as before; the banto is
  asked as before.
- Built-in rules next to the user's: `crate::agent::guard_rules` gives the rules an agent brings. For Claude Code,
  `mcp__claude-artifacts__delete_*` (from `ARTIFACTS_TOOL_PREFIX`) is data-delete with any input. The user's rules are
  matched first. A built-in rule counts only while the config keeps its kind as always-ask. A built-in hit of the banto
  gets no answer from the gate (the banto's allowlist refuses the Artifact writes).
- Codex gets no allow (`AllowAnswer::NoAnswer`): its hooks do not take an allow answer the same way, so the approved
  call passes with no answer, as before.
- `spec/Approval.qnt`: `GuardedTool` takes `other` (a later check denies), with the property `AllowKeepsOtherChecks`
  and the broken variant `ALLOW_SKIPS_CHECKS`.

## Options not chosen

- An allow rule in the role's settings.json (`permissions.allow`): it is static, so it would let the call through
  without the job's approval; the approval lives in the ledger.
- `--permission-mode bypassPermissions` for the roles: it removes every prompt and the classifier, far more than one
  approved kind.
- Relying on the auto mode classifier: it does not know the banto's answer and may ask or block an approved delete.
- Answering allow at once in `guard_gate`: it would skip the role and MCP checks after it (the broken variant of the
  model).

## Unverified

- A real claude session was not run. Which Claude Code mechanism showed the prompt in the incident is not confirmed:
  the hook gave no answer, then auto mode asked. If `delete_artifact` is a tool that no mode auto-approves (for
  example one marked `requiresUserInteraction`), a PreToolUse allow does not remove that prompt.
- Whether Codex takes `"allow"` in PreToolUse; it gets no allow here.
