//! What the Claude Code settings let an agent do without asking a person.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::Value;

use super::{Hit, Kind, MAX_FILE, SettingsScope};

const FILES: [&str; 2] = ["settings.json", "settings.local.json"];

/// The hooks that can answer "allow" in place of a person. In a repository only these count: another hook runs a
/// command that the agent can run itself.
const DECIDING_HOOKS: [&str; 2] = ["PreToolUse", "PermissionRequest"];

/// The entry of an auto mode list that stands for the built-in ones.
const DEFAULTS: &str = "$defaults";

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    permissions: Permissions,
    auto_mode: AutoMode,
    hooks: BTreeMap<String, Vec<HookGroup>>,
    enabled_plugins: BTreeMap<String, Value>,
    enable_all_project_mcp_servers: bool,
    enabled_mcpjson_servers: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Permissions {
    allow: Vec<String>,
    deny: Vec<String>,
    ask: Vec<String>,
    additional_directories: Vec<String>,
    default_mode: Mode,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AutoMode {
    allow: Vec<String>,
    environment: Vec<String>,
    hard_deny: Vec<String>,
    soft_deny: Vec<String>,
}

#[derive(Deserialize)]
struct HookGroup {
    #[serde(default)]
    hooks: Vec<Value>,
}

/// How much runs without a question, from the strictest to the loosest.
#[derive(Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
enum Mode {
    #[default]
    #[serde(rename = "default", alias = "plan", alias = "dontAsk")]
    Asks,
    #[serde(rename = "acceptEdits")]
    AcceptEdits,
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "bypassPermissions")]
    Bypass,
    /// A mode that this version does not know.
    #[serde(other)]
    Unknown,
}

pub(super) fn applies(path: &str, scope: SettingsScope) -> bool {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    FILES.contains(&name)
        && (dir == ".claude"
            || dir.ends_with("/.claude")
            || (dir.is_empty() && scope == SettingsScope::Home))
}

pub(super) fn hits(
    path: &str,
    old: Option<&str>,
    new: Option<&str>,
    scope: SettingsScope,
) -> Vec<Hit> {
    let (Some(a), Some(b)) = (parse(old), parse(new)) else {
        return vec![Hit::cannot_read(path)];
    };
    let mut why: Vec<String> = Vec::new();
    let (before, after) = (allowed(&a, scope), allowed(&b, scope));
    why.extend(after.difference(&before).map(|x| format!("adds {x}")));
    let (before, after) = (stopped(&a), stopped(&b));
    why.extend(before.difference(&after).map(|x| format!("removes {x}")));
    if b.permissions.default_mode > a.permissions.default_mode {
        why.push("the default mode asks less".to_string());
    }
    why.iter()
        .map(|w| Hit::new(Kind::Permission, path, w))
        .collect()
}

/// None when the file is not JSON or a known key has another form.
fn parse(text: Option<&str>) -> Option<Settings> {
    match text.unwrap_or_default() {
        t if t.trim().is_empty() => Some(Settings::default()),
        t if t.len() > MAX_FILE => None,
        t => serde_json::from_str(t).ok(),
    }
}

fn allowed(s: &Settings, scope: SettingsScope) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut add = |what: &str, list: &[String]| {
        let own = list.iter().filter(|x| *x != DEFAULTS);
        out.extend(own.map(|x| format!("{what} {x}")));
    };
    add("the allow rule", &s.permissions.allow);
    add("the directory", &s.permissions.additional_directories);
    add("the auto mode allow entry", &s.auto_mode.allow);
    add("the auto mode environment entry", &s.auto_mode.environment);
    add("the MCP server", &s.enabled_mcpjson_servers);
    if s.enable_all_project_mcp_servers {
        out.insert("every MCP server of the project".to_string());
    }
    for (name, on) in &s.enabled_plugins {
        if !matches!(on, Value::Null | Value::Bool(false)) {
            out.insert(format!("the plugin {name}"));
        }
    }
    for (event, groups) in &s.hooks {
        if scope == SettingsScope::Repository && !DECIDING_HOOKS.contains(&event.as_str()) {
            continue;
        }
        for hook in groups.iter().flat_map(|g| &g.hooks) {
            let what = ["command", "url", "prompt"]
                .iter()
                .find_map(|k| hook.get(k)?.as_str())
                .map_or_else(|| hook.to_string(), str::to_string);
            out.insert(format!("the {event} hook {what}"));
        }
    }
    out
}

fn stopped(s: &Settings) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut add = |what: &str, list: &[String]| {
        out.extend(list.iter().map(|x| format!("{what} {x}")));
    };
    add("the deny rule", &s.permissions.deny);
    add("the ask rule", &s.permissions.ask);
    add("the auto mode hard deny", &s.auto_mode.hard_deny);
    add("the auto mode soft deny", &s.auto_mode.soft_deny);
    out
}
