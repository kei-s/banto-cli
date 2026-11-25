//! What bnt reads from Claude Code's conversation log (`~/.claude/projects/<cwd with every character other than letters
//! and digits turned into ->/<sessionId>.jsonl`) and its MCP logs: the MCP state of a session (`bnt mcp check`) and the
//! button answers of AskUserQuestion (the approval ledger). Only [`crate::agent`] calls into here.
//!
//! The MCP state comes only from the lines `attachment.type == "deferred_tools_delta"`. `Successfully connected` and
//! `"hasTools":true` also show up on failed attempts, so they are not used.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::agent::McpState;
use crate::records;

/// The limit of the reason line, in characters.
const REASON_CHARS: usize = 200;
/// The error texts in the MCP log that count as the reason.
const REASON_MARKS: &[&str] = &[
    "Failed to fetch tools",
    "Connection failed",
    "timed out",
    "timeout",
];
/// The folder name Claude Code gives to the conversation log (characters other than letters and digits become `-`).
fn project_dir_name(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The server's name inside tool names (characters other than letters, digits, `_` and `-` become `_`; for example
/// `claude.ai Claude Docs` → `claude_ai_Claude_Docs`).
fn tool_key(server: &str) -> String {
    server
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The last state per server from the text of the conversation log (read in time order). None without any
/// `deferred_tools_delta` line.
pub fn judge(text: &str, required: &[String]) -> Option<BTreeMap<String, McpState>> {
    let mut st: BTreeMap<String, McpState> = BTreeMap::new();
    let mut seen = false;
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let a = &v["attachment"];
        if a["type"].as_str() != Some("deferred_tools_delta") {
            continue;
        }
        seen = true;
        let pending = strs(&a["pendingMcpServers"]);
        for s in &pending {
            st.insert(s.clone(), McpState::Pending);
        }
        for n in strs(&a["addedNames"]) {
            let Some(rest) = n.strip_prefix("mcp__") else {
                continue;
            };
            let known = st
                .keys()
                .chain(required.iter())
                .find(|k| rest.starts_with(&format!("{}__", tool_key(k))))
                .cloned();
            let name = known.unwrap_or_else(|| rest.split("__").next().unwrap_or(rest).to_string());
            if !pending.contains(&name) {
                st.insert(name, McpState::Ok);
            }
        }
        if let Some(f) = a["failedMcpServers"].as_array() {
            for x in f {
                if let Some(name) = x["name"].as_str() {
                    let c = x["errorCode"].as_str().map(str::to_string);
                    st.insert(name.to_string(), McpState::Failed(c));
                }
            }
        }
    }
    seen.then_some(st)
}

/// The candidate folders of the conversation log (cwd as it is, and with symlinks resolved).
fn transcript_dirs(root: &Path, cwd: &Path) -> Vec<PathBuf> {
    let mut v = vec![root.join(project_dir_name(cwd))];
    if let Ok(c) = cwd.canonicalize() {
        let d = root.join(project_dir_name(&c));
        if !v.contains(&d) {
            v.push(d);
        }
    }
    v
}

/// The conversation log file: the file of the sessionId when it is known, otherwise the newest jsonl modified after
/// `since` (when the lead started).
pub fn locate(root: &Path, cwd: &Path, sid: Option<&str>, since: i64) -> Option<PathBuf> {
    let dirs = transcript_dirs(root, cwd);
    if let Some(sid) = sid {
        return dirs
            .iter()
            .map(|d| d.join(format!("{sid}.jsonl")))
            .find(|p| p.is_file());
    }
    let mut best: Option<(i64, PathBuf)> = None;
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(m) = crate::sys::mtime_ms(&p) else {
                continue;
            };
            if m < since {
                continue;
            }
            if best.as_ref().is_none_or(|(b, _)| m > *b) {
                best = Some((m, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// The reason line from the MCP log why the session cannot use it (None when none).
pub fn log_reason(root: &Path, cwd: &Path, server: &str, sid: &str) -> Option<String> {
    let mut names = vec![server.to_string()];
    let dashed = project_dir_name(Path::new(server));
    if !names.contains(&dashed) {
        names.push(dashed);
    }
    for d in transcript_dirs(root, cwd) {
        for n in &names {
            let dir = d.join(format!("mcp-logs-{n}"));
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            files.sort();
            for f in files {
                let Ok(text) = std::fs::read_to_string(&f) else {
                    continue;
                };
                for line in text.lines() {
                    let Ok(v) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    if v["sessionId"].as_str() != Some(sid) {
                        continue;
                    }
                    let Some(e) = v["error"].as_str() else {
                        continue;
                    };
                    if REASON_MARKS.iter().any(|m| e.contains(m)) {
                        let one = e.split_whitespace().collect::<Vec<_>>().join(" ");
                        return Some(records::first_line(&one, REASON_CHARS));
                    }
                }
            }
        }
    }
    None
}

/// `toolUseResult.answers` of the tool_result line of `tool_use_id` in the transcript (read from the end).
pub fn ask_answers(path: &Path, id: &str) -> Option<Value> {
    let pat = id.as_bytes();
    crate::handoff::scan_tail(path, |line| {
        if pat.is_empty() || !line.windows(pat.len()).any(|w| w == pat) {
            return None;
        }
        let v: Value = serde_json::from_slice(line).ok()?;
        let hit = v
            .get("message")?
            .get("content")?
            .as_array()?
            .iter()
            .any(|b| b.get("tool_use_id").and_then(Value::as_str) == Some(id));
        if !hit {
            return None;
        }
        v.get("toolUseResult")?.get("answers").cloned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn judge_reads_failed_pending_and_added() {
        let text = [
            r#"{"attachment":{"type":"deferred_tools_delta","pendingMcpServers":["aws-mcp","claude.ai Claude Docs"],"failedMcpServers":[]}}"#,
            r#"{"attachment":{"type":"deferred_tools_delta","addedNames":["mcp__claude_ai_Claude_Docs__search"],"pendingMcpServers":["aws-mcp"]}}"#,
            r#"{"attachment":{"type":"deferred_tools_delta","pendingMcpServers":[],"failedMcpServers":[{"name":"aws-mcp","errorCode":"TOOLS_LIST_FAILED"}]}}"#,
        ]
        .join("\n");
        let st = judge(&text, &[]).unwrap();
        assert_eq!(
            st.get("aws-mcp"),
            Some(&McpState::Failed(Some("TOOLS_LIST_FAILED".into())))
        );
        assert_eq!(st.get("claude.ai Claude Docs"), Some(&McpState::Ok));
    }
}
