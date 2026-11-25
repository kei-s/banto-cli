//! Whether the gate of codex is alive, read without writing anything: the hooks feature, the trust of the bnt hooks and
//! the login. [`ready`] runs before bnt starts a codex role, [`doctor`] prints the same as doctor lines, and
//! [`install_plugin`] puts the Codex plugin in (`bnt self install`).
//!
//! The hook trust is read from `[hooks.state]` of `$CODEX_HOME/config.toml` (keys `"<source>:<event>:<group>:<hook>"`
//! with a `trusted_hash`). How codex computes the hash is not documented, so a trust given to an older definition of the
//! hooks cannot be told from a current one: doctor says so in a warning.

use std::path::Path;
use std::time::Duration;

use toml::de::{DeTable, DeValue};

use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::names::{self, BIN};

/// How long one `codex` call may take (login status, features list, and plugin list of the bnt marketplace read local
/// files).
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
/// How long `codex plugin marketplace add` and `codex plugin add` may take (a local marketplace; no network).
const INSTALL_TIMEOUT: Duration = Duration::from_secs(120);

/// The events of the Codex plugin's hooks (share/plugin/hooks/codex-hooks.json); each must be trusted.
pub const HOOK_EVENTS: &[&str] = &["SessionStart", "PreToolUse", "UserPromptSubmit", "Stop"];

/// The fix when the hooks are not trusted.
fn trust_fix() -> String {
    format!(
        "start codex once, open /hooks and trust the four {} hooks (again after an install that changed them)",
        super::PLUGIN_NAME
    )
}

/// The id of the plugin (`<plugin>@<marketplace>`).
pub fn plugin_id() -> String {
    format!("{}@{}", super::PLUGIN_NAME, super::PLUGIN_MARKETPLACE)
}

/// Runs `codex <args>` (a nonzero exit is still Ok; exit 13 when it cannot start or past the limit).
fn codex(bin: &Path, args: &[&str], timeout: Duration) -> Res<crate::hc::Called> {
    crate::hc::call(bin, args, timeout).map_err(|f| {
        Fail::new(
            Code::External,
            format!("codex {}: {}", args.join(" "), f.msg),
            "check that codex runs (codex --version), then run it again",
        )
    })
}

/// Whether the hooks feature is on with the argument bnt starts codex with (`codex features list --enable hooks`: the
/// line of `hooks` ends with true). False when this codex does not know the feature.
fn hooks_on(bin: &Path) -> Res<bool> {
    let c = codex(
        bin,
        &["features", "list", "--enable", super::HOOKS_FEATURE],
        CALL_TIMEOUT,
    )?;
    Ok(c.code == Some(0)
        && c.stdout.lines().any(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            w.first() == Some(&super::HOOKS_FEATURE) && w.last() == Some(&"true")
        }))
}

/// The part of `codex plugin list --json` that bnt reads.
#[derive(serde::Deserialize)]
struct PluginList {
    installed: Vec<Installed>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Installed {
    plugin_id: String,
    enabled: bool,
}

/// Whether the bnt plugin is installed and enabled in codex (`codex plugin list --marketplace banto --json`). Only the
/// bnt marketplace: the full list fetches the remote catalog first (about a minute when its cache is cold), and its
/// text also names a plugin that is not installed.
fn plugin_on(bin: &Path) -> Res<bool> {
    let c = codex(
        bin,
        &[
            "plugin",
            "list",
            "--marketplace",
            super::PLUGIN_MARKETPLACE,
            "--json",
        ],
        CALL_TIMEOUT,
    )?;
    let id = plugin_id();
    Ok(c.code == Some(0)
        && serde_json::from_str::<PluginList>(&c.stdout)
            .is_ok_and(|l| l.installed.iter().any(|p| p.plugin_id == id && p.enabled)))
}

/// Whether codex has credentials (`codex login status` exits 0; its output is not read or shown).
fn logged_in(bin: &Path) -> Res<bool> {
    Ok(codex(bin, &["login", "status"], CALL_TIMEOUT)?.code == Some(0))
}

/// The key of `[hooks.state]` without case, `_` and `-`, to match the event names however codex spells them.
fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

/// The events of [`HOOK_EVENTS`] that have no trusted bnt hook in `config.toml` (text): a key of `[hooks.state]` that
/// names the plugin and the event, with a non-empty `trusted_hash`. Err when the file is not TOML.
pub fn untrusted(config: &str) -> Result<Vec<&'static str>, String> {
    let doc = DeTable::parse(config).map_err(|e| e.to_string())?;
    let mut trusted: Vec<String> = Vec::new();
    if let Some(DeValue::Table(hooks)) = doc.get_ref().get("hooks").map(|v| v.get_ref())
        && let Some(DeValue::Table(state)) = hooks.get("state").map(|v| v.get_ref())
    {
        for (k, v) in state.iter() {
            let DeValue::Table(t) = v.get_ref() else {
                continue;
            };
            let has_hash = matches!(t.get("trusted_hash").map(|h| h.get_ref()), Some(DeValue::String(h)) if !h.is_empty());
            if has_hash {
                trusted.push(squash(k.get_ref()));
            }
        }
    }
    let mine = squash(super::PLUGIN_NAME);
    Ok(HOOK_EVENTS
        .iter()
        .copied()
        .filter(|ev| {
            let ev = squash(ev);
            !trusted.iter().any(|k| k.contains(&mine) && k.contains(&ev))
        })
        .collect())
}

/// What is missing for the gate of a codex role (empty when it is alive): the hooks feature, the trust of the bnt hooks
/// and the login, each as `what (fix: …)`.
fn lacks(env: &Env, bin: &Path) -> Res<Vec<String>> {
    let mut lack = Vec::new();
    if !hooks_on(bin)? {
        lack.push(format!(
            "the {f} feature of codex is not on with --enable {f} (fix: update codex, and do not turn {f} off in requirements.toml)",
            f = super::HOOKS_FEATURE
        ));
    }
    let cfg = super::home(env)?.join(super::CONFIG_FILE);
    match std::fs::read_to_string(&cfg) {
        Ok(t) => match untrusted(&t) {
            Ok(evs) if evs.is_empty() => {}
            Ok(evs) => lack.push(format!(
                "the {BIN} hooks for codex are not trusted in {} ({}) (fix: {})",
                cfg.display(),
                evs.join(", "),
                trust_fix()
            )),
            Err(e) => lack.push(format!(
                "cannot read {} as TOML: {e} (fix: correct the file, then trust the hooks: {})",
                cfg.display(),
                trust_fix()
            )),
        },
        Err(_) => lack.push(format!(
            "no hook trust in {} (fix: {})",
            cfg.display(),
            trust_fix()
        )),
    }
    if !logged_in(bin)? {
        lack.push("codex is not logged in (fix: run codex login once)".into());
    }
    Ok(lack)
}

/// Before bnt starts a codex role: exit 13 with what is missing when the gate is not alive (codex is not started).
pub fn ready(env: &Env) -> Res<()> {
    let bin = super::bin(env)?;
    let lack = lacks(env, &bin)?;
    if lack.is_empty() {
        return Ok(());
    }
    Err(Fail::new(
        Code::External,
        format!(
            "the gate of codex is not ready, so the role was not started: {}",
            lack.join("; ")
        ),
        format!("fix the above, check with {BIN} doctor, then run the same command again"),
    ))
}

/// The doctor lines of codex: where it is, the login, the hooks feature, the plugin and the hook trust.
pub fn doctor(env: &Env, ng: &mut Vec<String>) {
    let bin = match super::bin(env) {
        Ok(b) => b,
        Err(f) => {
            ng.push(format!("{} (fix: {})", f.msg, f.fix));
            return;
        }
    };
    println!("codex: {}", bin.display());
    match plugin_on(&bin) {
        Ok(true) => println!("{BIN} plugin for codex: {} installed", plugin_id()),
        Ok(false) => ng.push(format!(
            "the {BIN} plugin {} is not installed and enabled in codex plugin list (fix: {BIN} install)",
            plugin_id()
        )),
        Err(f) => ng.push(format!("{} (fix: {})", f.msg, f.fix)),
    }
    match lacks(env, &bin) {
        Ok(lack) if lack.is_empty() => {
            println!("codex gate: hooks on, the {BIN} hooks trusted, logged in");
            println!(
                "Warning: bnt cannot tell whether the trust of the {BIN} hooks is for their current definition (codex skips a hook whose definition changed after the trust). After an install that changed them: {}",
                trust_fix()
            );
        }
        Ok(lack) => ng.extend(lack),
        Err(f) => ng.push(format!("{} (fix: {})", f.msg, f.fix)),
    }
}

/// `bnt hook install-plugin` for codex: `codex plugin marketplace add <plugin root>` and `codex plugin add
/// banto@banto` (a local marketplace), then checks [`plugin_on`]. codex runs the hooks from its own copy of the plugin
/// (under `$CODEX_HOME/plugins/cache`), which only `plugin add` refreshes, so the add runs on every install. The user's
/// hooks.json is not touched; codex writes the plugin's own lines in its config.toml.
pub fn install_plugin(env: &Env, bin: &Path) -> Res<()> {
    let root = env
        .home()?
        .join(super::super::plugin_dir_rel(super::super::AgentKind::Codex));
    if !root.join(super::PLUGIN_MARKETPLACE_JSON).is_file() {
        return Err(Fail::context(
            format!(
                "no {} under {}",
                super::PLUGIN_MARKETPLACE_JSON,
                root.display()
            ),
            format!("run {BIN} install again (it places the plugin)"),
        ));
    }
    let id = plugin_id();
    let first = !plugin_on(bin)?;
    let r = root.display().to_string();
    // exit 0 also when the marketplace is there already; the plugin add below tells
    let _ = codex(bin, &["plugin", "marketplace", "add", &r], INSTALL_TIMEOUT)?;
    let c = codex(bin, &["plugin", "add", &id], INSTALL_TIMEOUT)?;
    if c.code != Some(0) || !plugin_on(bin)? {
        return Err(Fail::new(
            Code::External,
            format!(
                "the {BIN} plugin {id} is not installed and enabled in codex after codex plugin add: {}",
                c.stderr.trim()
            ),
            "read codex plugin list, then run it again",
        ));
    }
    if first {
        println!(
            "Installed the {BIN} plugin {id} in codex from {r}. {}",
            super::RESTART_LINE
        );
    } else {
        println!("Refreshed the {BIN} plugin {id} in codex from {r}");
    }
    Ok(())
}

/// The approval gate line of doctor for codex: the rules of `[[guard]]` reach the tools only while the bnt hooks are
/// trusted.
pub fn guard_doctor(env: &Env, rules: usize, ng: &mut Vec<String>) {
    if rules == 0 {
        return;
    }
    let cfg = match super::home(env) {
        Ok(h) => h.join(super::CONFIG_FILE),
        Err(_) => return,
    };
    let evs = std::fs::read_to_string(&cfg)
        .ok()
        .and_then(|t| untrusted(&t).ok());
    match evs {
        Some(e) if !e.contains(&"PreToolUse") => println!(
            "Approval gate for codex: through the trusted {} hook",
            names::HOOK_PRE_TOOL
        ),
        _ => ng.push(format!(
            "Approval gate for codex does not reach: the {BIN} hook {} is not trusted in {} (fix: {})",
            names::HOOK_PRE_TOOL,
            cfg.display(),
            trust_fix()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untrusted_lists_the_events_without_a_trusted_hash() {
        let cfg = r#"
model = "x"
[hooks.state."plugin:banto@banto:pre_tool_use:0:0"]
trusted_hash = "sha256:aa"
[hooks.state."plugin:banto@banto:session_start:0:0"]
trusted_hash = ""
[hooks.state."plugin:other@x:stop:0:0"]
trusted_hash = "sha256:bb"
"#;
        assert_eq!(
            untrusted(cfg).unwrap(),
            vec!["SessionStart", "UserPromptSubmit", "Stop"]
        );
        assert_eq!(untrusted("").unwrap(), HOOK_EVENTS.to_vec());
        assert!(untrusted("[hooks").is_err());
    }
}
