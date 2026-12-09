# The lead of an --artifact job may use the claude-artifacts MCP tools

Date: 2026-12-09. PR: #137

## Context

The lead of a `bnt start --artifact` job could not make an Artifact. Its claude showed the Artifact tools as the MCP
server `claude-artifacts` (tool names `mcp__claude-artifacts__<op>`, such as `guide`, `publish_version` and
`read_artifact`), and no built-in tool named `Artifact`. The pre-tool hook let an `--artifact` lead use only the
Claude Docs MCP tools (`mcp__claude_ai_Claude_Docs__`), so it denied every `mcp__claude-artifacts__` call and the lead
fell back to Claude Docs.

## Decision

- A new constant `ARTIFACTS_TOOL_PREFIX` (`mcp__claude-artifacts__`) sits next to `DOCS_TOOL_PREFIX` in
  `src/agent/claude/tools.rs`. `crate::agent::artifact_mcp_tool` accepts both prefixes, so the hook lets the lead of an
  `--artifact` job use them. Other MCP tools stay denied for that lead. Leads of jobs without `--artifact` or `--mcp`,
  workers and reviewers stay denied.
- The banto makes no artifacts, as with Claude Docs. Its allowlist in the hook takes the reading tools
  (`ARTIFACTS_READ_TOOLS`: `guide`, `read_artifact`, `list_artifacts`, `get_artifact`, `read_comments`), and its
  `--disallowedTools` removes the known writes (`ARTIFACTS_WRITE_TOOLS`: `create_from_type`, `edit_version`,
  `publish_version`, `publish_files`, `reply_comment`, `db_write`, `delete_artifact`, `upload_asset`). Unknown
  `claude-artifacts` tools are denied to the banto by the hook, because the allowlist names reads only.
- The banto's `--disallowedTools` is now built from the prefixes and the write lists, so neither prefix is written out
  a second time.
- `LEAD_ARTIFACT_TOOLS` (the built-in `Artifact`, `ArtifactComments`, `ArtifactData`, `ArtifactCheck` in the lead's
  `--tools`) is kept. The failing session started with them in `--tools` and ran normally, so an unknown name there did
  no harm. A claude that still has the built-in tools needs them, and removing them gives nothing back.

## Options not chosen

- Remove `LEAD_ARTIFACT_TOOLS`: it would break a claude that still ships the built-in tools, and we could not confirm
  that no supported claude does.
- Remove `mcp__claude-artifacts__*` from the banto with a glob: it would take away the reading tools too, which the
  banto may use for Claude Docs.
- Let an `--artifact` lead use every MCP tool: that is what `--mcp` is for.

## Unverified

- Which claude versions ship the Artifact tools as the `claude-artifacts` MCP server, and which still ship the built-in
  `Artifact` tools. The worker could not run claude, so this rests only on what the failing session showed.
- Whether claude ignores an unknown name in `--tools` in every version (seen only in the failing session).
- The full tool list of `claude-artifacts`: the failing session listed more tools than those named here. The read and
  write lists hold only the names seen; an unknown write is still denied to the banto by the hook, but it is not removed
  from the banto's tools list.
- Whether `guide` of `claude-artifacts` only reads (taken from its name, as for Claude Docs).
