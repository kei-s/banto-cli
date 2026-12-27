//! What the Claude Code settings let an agent do without asking a person.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::Value;

use super::hcl_value::Budget;
use super::{Hit, Kind, MAX_FILE, SettingsScope};

const FILES: [&str; 2] = ["settings.json", "settings.local.json"];

/// The hooks that can answer in place of a person. In a repository only these count, added or removed: another hook
/// runs a command that the agent can run itself.
const DECIDING_HOOKS: [&str; 2] = ["PreToolUse", "PermissionRequest"];

/// The bytes that the hooks may take, each with the settings of its group.
const MAX_HOOKS: usize = 8 << 20;

/// The entry of an auto mode list that stands for the built-in ones.
const DEFAULTS: &str = "$defaults";

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    permissions: Permissions,
    auto_mode: AutoMode,
    hooks: BTreeMap<String, Vec<HookGroup>>,
    disable_all_hooks: bool,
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
    /// None: the built-in rules. A list replaces them, unless it names them ([`DEFAULTS`]).
    hard_deny: Option<Vec<String>>,
    soft_deny: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct HookGroup {
    #[serde(default)]
    hooks: Vec<Value>,
    /// The matcher, and what else decides when the hooks run.
    #[serde(flatten)]
    when: BTreeMap<String, Value>,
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
    let (Some(hooks_before), Some(hooks_after)) = (hooks(&a, scope), hooks(&b, scope)) else {
        return vec![Hit::cannot_read(path)];
    };
    let mut why: Vec<String> = Vec::new();
    let mut adds = |before: &BTreeSet<String>, after: &BTreeSet<String>| {
        why.extend(after.difference(before).map(|x| format!("adds {x}")));
    };
    adds(&allowed(&a), &allowed(&b));
    adds(&hooks_before, &hooks_after);
    let mut removes = |before: &BTreeSet<String>, after: &BTreeSet<String>| {
        why.extend(before.difference(after).map(|x| format!("removes {x}")));
    };
    removes(&stopped(&a), &stopped(&b));
    // a hook can also stop the agent
    removes(&hooks_before, &hooks_after);
    // also without hooks in this file: it turns off those of the user's other settings too
    if b.disable_all_hooks && !a.disable_all_hooks {
        why.push("all hooks are turned off".to_string());
    }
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

fn allowed(s: &Settings) -> BTreeSet<String> {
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
    out
}

/// None when the hooks take too much.
fn hooks(s: &Settings, scope: SettingsScope) -> Option<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    let budget = Budget::new(MAX_HOOKS);
    for (event, groups) in &s.hooks {
        if scope == SettingsScope::Repository && !DECIDING_HOOKS.contains(&event.as_str()) {
            continue;
        }
        for group in groups {
            let when = serde_json::json!(group.when).to_string();
            for hook in &group.hooks {
                // the whole entry: any change makes it another hook
                let what = hook.to_string();
                if !budget.spend(event.len() + what.len() + when.len()) {
                    return None;
                }
                out.insert(format!("the {event} hook {what} for {when}"));
            }
        }
    }
    Some(out)
}

fn stopped(s: &Settings) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut add = |what: &str, list: &[String]| {
        out.extend(list.iter().map(|x| format!("{what} {x}")));
    };
    add("the deny rule", &s.permissions.deny);
    add("the ask rule", &s.permissions.ask);
    let built_in = [DEFAULTS.to_string()];
    let list = |l: &Option<Vec<String>>| l.as_deref().unwrap_or(&built_in).to_vec();
    add("the auto mode hard deny", &list(&s.auto_mode.hard_deny));
    add("the auto mode soft deny", &list(&s.auto_mode.soft_deny));
    out
}
