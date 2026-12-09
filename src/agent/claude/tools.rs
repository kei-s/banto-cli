//! The tool lists and tool arguments of the claude that `bnt` starts, per role.

use crate::context::Role;
use crate::launch::Launch;

/// The tools that write a file (`tool_input.file_path`).
pub const WRITE_TOOLS: &[&str] = &["Edit", "Write"];

/// Tools removed from the claude of leads, workers and reviewers. No role uses them, and they take most of the fixed cost
/// of the context (System tools). Agent, Read, Bash, Edit and Write are not removed.
///
/// Skill: the skills list and the Skill tool's definition add about 7.5k to the first reply's input (measured 34,147 →
/// 26,656). Roles do not use skills. /context and /clear stay without it (`--disable-slash-commands` would remove them
/// too, so it is not used). The banto's start does not go through here.
pub const DISALLOWED_TOOLS: &[&str] = &[
    "Artifact",
    "Workflow",
    "AskUserQuestion",
    "ScheduleWakeup",
    "SendFeedback",
    "ListAgents",
    "Skill",
];
/// The claude argument that removes tools (variadic; the values are joined with commas after `=` in the same argument).
pub const DISALLOWED_TOOLS_OPT: &str = "--disallowedTools";
/// The claude argument that limits MCP config to `--mcp-config` (none is passed, so no MCP tools are visible).
pub const STRICT_MCP_OPT: &str = "--strict-mcp-config";

/// The `--disallowedTools` value that removes all MCP tools. The MCP tools of plugins stay even with
/// `--strict-mcp-config`, so this is added too when the job does not allow MCP.
pub const MCP_TOOLS_GLOB: &str = "mcp__*";

/// `--disallowedTools=Artifact,Workflow,…` (one argument). With `=`, claude (commander) does not start reading variadic
/// values, so it does not take a following `--add-dir` or argument as a tool name. With `mcp` false (the job does not
/// allow MCP), [`MCP_TOOLS_GLOB`] is added. With `artifact` (the lead of an `--artifact` job), [`LEAD_ARTIFACT_TOOLS`]
/// are not removed and [`MCP_TOOLS_GLOB`] is not added either (deny wins over allow, so no hole for Claude Docs and the
/// Artifact MCP alone can be made in `mcp__*`; the pre-tool hook stops the other MCP).
pub fn disallowed_tools_arg(mcp: bool, artifact: bool) -> String {
    let mut t: Vec<&str> = DISALLOWED_TOOLS
        .iter()
        .copied()
        .filter(|x| !(artifact && LEAD_ARTIFACT_TOOLS.contains(x)))
        .collect();
    if !mcp && !artifact {
        t.push(MCP_TOOLS_GLOB);
    }
    format!("{DISALLOWED_TOOLS_OPT}={}", t.join(","))
}

/// The prefix of the tool names of Claude Docs (the claude.ai MCP).
pub const DOCS_TOOL_PREFIX: &str = "mcp__claude_ai_Claude_Docs__";
/// The Claude Docs tools the banto may use (reading only: it reads Docs URLs the user pasted; export also reads). Docs
/// tools not here (unknown ones too) are denied to the banto by the pre-tool hook.
pub const DOCS_READ_TOOLS: &[&str] = &["read", "query", "guide", "search", "export"];
/// The Claude Docs tools that write (removed from the banto's claude).
pub const DOCS_WRITE_TOOLS: &[&str] = &["create", "update", "delete", "batch"];
/// The prefix of the tool names of the Artifact tools that Claude Code ships as the MCP server `claude-artifacts`.
pub const ARTIFACTS_TOOL_PREFIX: &str = "mcp__claude-artifacts__";
/// The Artifact tools the banto may use (reading only). Artifact tools not here (unknown ones too) are denied to the
/// banto by the pre-tool hook.
pub const ARTIFACTS_READ_TOOLS: &[&str] = &[
    "guide",
    "read_artifact",
    "list_artifacts",
    "get_artifact",
    "read_comments",
];
/// The approval gate's built-in rules: an Artifact delete tool (`delete_*` of [`ARTIFACTS_TOOL_PREFIX`]) needs
/// `--approve data-delete` whatever its input.
pub fn guard_rules() -> Vec<crate::guard::Rule> {
    vec![crate::guard::Rule {
        category: crate::flow::ASK_DISCARD.to_string(),
        tools: vec![format!("{ARTIFACTS_TOOL_PREFIX}delete_*")],
        matches: vec!["*".to_string()],
        why: Some("deleting an artifact cannot be undone".to_string()),
    }]
}

/// The Artifact tools that write (removed from the banto's claude).
pub const ARTIFACTS_WRITE_TOOLS: &[&str] = &[
    "create_from_type",
    "edit_version",
    "publish_version",
    "publish_files",
    "reply_comment",
    "db_write",
    "delete_artifact",
    "upload_asset",
];
/// The built-in tools removed from the SDK host's claude so that the banto makes no artifacts (the MCP writes are added
/// in [`banto_disallowed_tools_arg`]).
pub const BANTO_DISALLOWED_TOOLS: &[&str] = &["Artifact"];

/// The banto's `--disallowedTools=Artifact,mcp__claude_ai_Claude_Docs__create,…` (one argument; `=` for the same reason
/// as [`disallowed_tools_arg`]): [`BANTO_DISALLOWED_TOOLS`] and the writes of Claude Docs and of the Artifact MCP.
pub fn banto_disallowed_tools_arg() -> String {
    let mcp = [
        (DOCS_TOOL_PREFIX, DOCS_WRITE_TOOLS),
        (ARTIFACTS_TOOL_PREFIX, ARTIFACTS_WRITE_TOOLS),
    ]
    .into_iter()
    .flat_map(|(prefix, ops)| ops.iter().map(move |op| format!("{prefix}{op}")));
    let t: Vec<String> = BANTO_DISALLOWED_TOOLS
        .iter()
        .map(|x| x.to_string())
        .chain(mcp)
        .collect();
    format!("{DISALLOWED_TOOLS_OPT}={}", t.join(","))
}

/// The banto's built-in tools (an allowlist; an SDK banto also gets it as `--tools`). The pre-tool hook denies the banto
/// built-in tools not here. Skill, Artifact, Workflow, NotebookEdit and the like are not in it. EndConversation cannot be
/// removed with `--tools`, so it is in the list too.
pub const BANTO_TOOLS: &[&str] = &[
    "Bash",
    "Read",
    "Edit",
    "Write",
    // reading only (so that a subagent's research does not stop)
    "Glob",
    "Grep",
    "AskUserQuestion",
    "Agent",
    "ToolSearch",
    "WebSearch",
    "WebFetch",
    "Monitor",
    "TaskStop",
    "EndConversation",
];
/// The banto's tools whose target (`file_path`) is limited to the roots it may write.
pub const BANTO_WRITE_TOOLS: &[&str] = &["Edit", "Write"];
/// The prefix of the AWS MCP tool names.
pub const AWS_MCP_TOOL_PREFIX: &str = "mcp__aws-mcp__aws___";
/// The AWS MCP tools the banto may use (reading only; not run_script).
pub const AWS_MCP_READ_TOOLS: &[&str] = &[
    "search_documentation",
    "read_documentation",
    "retrieve_skill",
    "list_regions",
    "get_regional_availability",
];

/// The banto's `--tools=Bash,Read,…` (one argument; `=` for the same reason as [`disallowed_tools_arg`]).
pub fn banto_tools_arg() -> String {
    format!("{TOOLS_OPT}={}", BANTO_TOOLS.join(","))
}

/// Whether the banto may use the tool ([`BANTO_TOOLS`], and for MCP only the reading tools of Claude Docs, the Artifact
/// MCP and AWS MCP, by the exact name).
pub fn banto_may_use(tool: &str) -> bool {
    BANTO_TOOLS.contains(&tool)
        || tool
            .strip_prefix(DOCS_TOOL_PREFIX)
            .is_some_and(|op| DOCS_READ_TOOLS.contains(&op))
        || tool
            .strip_prefix(ARTIFACTS_TOOL_PREFIX)
            .is_some_and(|op| ARTIFACTS_READ_TOOLS.contains(&op))
        || tool
            .strip_prefix(AWS_MCP_TOOL_PREFIX)
            .is_some_and(|op| AWS_MCP_READ_TOOLS.contains(&op))
}

/// The claude argument that limits the tools (the values are joined with commas after `=` in the same argument). Tools
/// not in the list (Agent, ToolSearch, deferred tools) lose their definitions too, which lowers the fixed cost of the
/// first turn.
pub const TOOLS_OPT: &str = "--tools";
/// The lead's tools. The lead does not use Agent (it waits with run_in_background of Bash).
pub const CORE_TOOLS: &[&str] = &["Bash", "Read", "Edit", "Write"];
/// The tools of workers and reviewers ([`CORE_TOOLS`] plus WebSearch for research).
pub const WORKER_TOOLS: &[&str] = &["Bash", "Read", "Edit", "Write", "WebSearch"];
/// The claude argument that moves the dynamic sections (cwd, git status, …) from the system prompt to the first user
/// text. Workers and reviewers each have another cwd per worktree, so this lets the roles share the cached prefix.
pub const EXCLUDE_DYNAMIC_OPT: &str = "--exclude-dynamic-system-prompt-sections";

/// The tools added to the lead of a job that allows the web (`start --web`). Agent does not come back: the lead can use
/// WebFetch directly, Agent has a large fixed cost, and the lead's waits need only Bash.
pub const LEAD_WEB_TOOLS: &[&str] = &["WebSearch", "WebFetch"];
/// The tools added to workers and reviewers of a job that allows the web (WebSearch is in [`WORKER_TOOLS`]).
pub const WORKER_WEB_TOOLS: &[&str] = &["WebFetch"];

/// The tools added to the lead of a job that makes things (`start --artifact`): Artifact and its family (reading the
/// 2.1.330 release showed ArtifactComments, ArtifactData and ArtifactCheck split off from Artifact's operations). Kept
/// for a claude that still has the built-in tools; a claude that ships them as the MCP server `claude-artifacts` gets
/// them through [`ARTIFACTS_TOOL_PREFIX`] (docs/decisions/20261209-artifact-mcp-tools.md).
pub const LEAD_ARTIFACT_TOOLS: &[&str] = &[
    "Artifact",
    "ArtifactComments",
    "ArtifactData",
    "ArtifactCheck",
];

/// Whether it is the lead of a job that makes things (`--artifact` works only for the lead).
pub fn lead_artifact(l: &Launch) -> bool {
    l.artifact && matches!(l.role, Role::Lead)
}

/// The tools per role and web permission (only for the roles that `crate::launch::hc_run_args` starts; the banto and the UI do not go
/// through here).
pub fn role_tools(role: &Role, web: bool) -> Option<Vec<&'static str>> {
    let (base, extra) = match role {
        Role::Lead => (CORE_TOOLS, LEAD_WEB_TOOLS),
        Role::Worker(_) | Role::Reviewer(_) => (WORKER_TOOLS, WORKER_WEB_TOOLS),
        Role::Banto | Role::Ui => return None,
    };
    let mut t = base.to_vec();
    if web {
        t.extend(extra.iter().filter(|x| !base.contains(x)));
    }
    Some(t)
}
