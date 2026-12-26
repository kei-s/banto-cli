//! Takes bnt's hooks out of the personal `~/.claude/settings.json` and leaves them to the user-scope Claude Code plugin
//! (`~/.local/share/banto/plugin`). bnt self install installs the plugin with `bnt hook install-plugin` ([`cmd_install_plugin`]),
//! then removes the hooks with `bnt hook sync-settings` ([`cmd_sync`]); `bnt doctor` checks that none are left and that
//! the plugin is enabled. The same command in the plugin and in settings.json runs twice (the plugin's copy is not
//! merged with it).
//!
//! "bnt's hooks" are the handlers whose command starts with `<HOME>/.local/share/banto/bin/bnt hook ` (or, from before
//! bnt moved, `<HOME>/.claude/banto/bin/bnt hook `). Only those are removed;
//! other handlers and the keys outside hooks keep their values and their order (the Map of serde_json does not keep the
//! order, and its preserve_order feature changes Cargo.lock, so the order-keeping value type [`J`] lives here). Whether
//! the plugin is enabled comes from `claude plugin list --json` (the documented output);
//! `~/.claude/plugins/installed_plugins.json` is internal, so it is not read.

use std::fmt;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};

use crate::ctx::no_args;
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::ext::proc::{Stop, wait_limited};
use crate::names::{self, BIN};
use crate::timefmt;

/// A JSON value that keeps the order (an object keeps its keys in order).
#[derive(Clone, Debug, PartialEq)]
enum J {
    Null,
    Bool(bool),
    Num(serde_json::Number),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    fn get(&self, k: &str) -> Option<&J> {
        match self {
            J::Obj(m) => m.iter().find(|(n, _)| n == k).map(|(_, v)| v),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            J::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The form to compare without the key order (a serde_json Value, whose Map sorts the keys).
    fn loose(&self) -> serde_json::Value {
        use serde_json::Value as V;
        match self {
            J::Null => V::Null,
            J::Bool(b) => V::Bool(*b),
            J::Num(n) => V::Number(n.clone()),
            J::Str(s) => V::String(s.clone()),
            J::Arr(a) => V::Array(a.iter().map(J::loose).collect()),
            J::Obj(m) => V::Object(m.iter().map(|(k, v)| (k.clone(), v.loose())).collect()),
        }
    }
}

impl<'de> Deserialize<'de> for J {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<J, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = J;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON")
            }
            fn visit_unit<E>(self) -> Result<J, E> {
                Ok(J::Null)
            }
            fn visit_none<E>(self) -> Result<J, E> {
                Ok(J::Null)
            }
            fn visit_bool<E>(self, b: bool) -> Result<J, E> {
                Ok(J::Bool(b))
            }
            fn visit_u64<E>(self, n: u64) -> Result<J, E> {
                Ok(J::Num(n.into()))
            }
            fn visit_i64<E>(self, n: i64) -> Result<J, E> {
                Ok(J::Num(n.into()))
            }
            fn visit_f64<E: de::Error>(self, n: f64) -> Result<J, E> {
                serde_json::Number::from_f64(n)
                    .map(J::Num)
                    .ok_or_else(|| E::custom("not a finite number"))
            }
            fn visit_str<E>(self, s: &str) -> Result<J, E> {
                Ok(J::Str(s.to_string()))
            }
            fn visit_string<E>(self, s: String) -> Result<J, E> {
                Ok(J::Str(s))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<J, A::Error> {
                let mut v = Vec::new();
                while let Some(x) = a.next_element()? {
                    v.push(x);
                }
                Ok(J::Arr(v))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<J, A::Error> {
                let mut v = Vec::new();
                while let Some((k, x)) = a.next_entry::<String, J>()? {
                    v.push((k, x));
                }
                Ok(J::Obj(v))
            }
        }
        d.deserialize_any(V)
    }
}

impl Serialize for J {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            J::Null => s.serialize_unit(),
            J::Bool(b) => s.serialize_bool(*b),
            J::Num(n) => n.serialize(s),
            J::Str(x) => s.serialize_str(x),
            J::Arr(a) => {
                let mut q = s.serialize_seq(Some(a.len()))?;
                for x in a {
                    q.serialize_element(x)?;
                }
                q.end()
            }
            J::Obj(m) => {
                let mut q = s.serialize_map(Some(m.len()))?;
                for (k, v) in m {
                    q.serialize_entry(k, v)?;
                }
                q.end()
            }
        }
    }
}

/// The head of the command of bnt's hooks (`<HOME>/.local/share/banto/bin/bnt hook `).
fn banto_prefix(home: &Path) -> String {
    format!("{}/{} hook ", home.display(), names::BIN_LINK_REL)
}

/// The heads of bnt's hooks that [`plan`] takes out of settings.json: [`banto_prefix`], and the same under bnt's place
/// before it moved ([`names::OLD_PLACE_REL`]), whose binary the move removes.
fn settings_heads(home: &Path) -> Vec<String> {
    vec![
        banto_prefix(home),
        format!(
            "{}/{}/bin/{BIN} hook ",
            home.display(),
            names::OLD_PLACE_REL
        ),
    ]
}

/// The rest of the command `c` after the head in `heads` it starts with.
fn after_head<'a>(c: &'a str, heads: &[String]) -> Option<&'a str> {
    heads.iter().find_map(|h| c.strip_prefix(h.as_str()))
}

/// settings.json with bnt's hooks taken out.
#[derive(Debug)]
pub struct Plan {
    /// What to write (None when there is nothing to take out).
    pub write: Option<String>,
    /// A short description of each bnt handler that is left; empty when none.
    pub diffs: Vec<String>,
}

fn bad(msg: String) -> Fail {
    Fail::new(
        Code::Context,
        msg,
        format!(
            "fix {} as JSON, then run {BIN} install again",
            super::SETTINGS_FILE
        ),
    )
}

/// Parses text (fails when it cannot be read).
fn parse(text: &str, what: &str) -> Res<J> {
    serde_json::from_str(text).map_err(|e| bad(format!("cannot read {what} as JSON: {e}")))
}

/// The heading of one handler (event, matcher, command).
type Key = (String, String, String);

/// bnt's handlers in hooks, as (heading, handler).
fn banto_handlers(hooks: &[(String, J)], heads: &[String]) -> Vec<(Key, serde_json::Value)> {
    let mut out = Vec::new();
    for (ev, groups) in hooks {
        let J::Arr(groups) = groups else { continue };
        for g in groups {
            let matcher = g.get("matcher").and_then(J::as_str).unwrap_or("");
            let Some(J::Arr(hs)) = g.get("hooks") else {
                continue;
            };
            for h in hs {
                if let Some(c) = h
                    .get("command")
                    .and_then(J::as_str)
                    .filter(|c| after_head(c, heads).is_some())
                {
                    out.push(((ev.clone(), matcher.to_string(), c.to_string()), h.loose()));
                }
            }
        }
    }
    out
}

fn is_banto(h: &J, heads: &[String]) -> bool {
    h.get("command")
        .and_then(J::as_str)
        .is_some_and(|c| after_head(c, heads).is_some())
}

/// Takes bnt's handlers out of a group. A group that becomes empty is None (a group with nothing to take out stays as
/// it is).
fn strip_group(g: &J, heads: &[String]) -> Option<J> {
    let J::Obj(m) = g else {
        return Some(g.clone());
    };
    let Some(J::Arr(hs)) = g.get("hooks") else {
        return Some(g.clone());
    };
    if !hs.iter().any(|h| is_banto(h, heads)) {
        return Some(g.clone());
    }
    let kept: Vec<J> = hs.iter().filter(|h| !is_banto(h, heads)).cloned().collect();
    if kept.is_empty() {
        return None;
    }
    let m = m
        .iter()
        .map(|(k, v)| {
            if k == "hooks" {
                (k.clone(), J::Arr(kept.clone()))
            } else {
                (k.clone(), v.clone())
            }
        })
        .collect();
    Some(J::Obj(m))
}

fn label(k: &Key, heads: &[String]) -> String {
    let sub = after_head(&k.2, heads).unwrap_or(&k.2);
    if k.1.is_empty() {
        format!("{BIN} hook {sub} in {}", k.0)
    } else {
        format!("{BIN} hook {sub} in {} ({})", k.0, k.1)
    }
}

/// The form of settings.json (None when there is none) with bnt's hooks taken out. Fails when it cannot be read.
pub fn plan(settings: Option<&str>, home: &Path) -> Res<Plan> {
    let heads = settings_heads(home);
    let rel = super::SETTINGS_FILE;
    let none = Plan {
        write: None,
        diffs: Vec::new(),
    };
    let Some(text) = settings else {
        return Ok(none);
    };
    let J::Obj(mut top) = parse(text, rel)? else {
        return Err(bad(format!("{rel} is not an object")));
    };
    let have: Vec<(String, J)> = match top.iter().find(|(k, _)| k == "hooks") {
        None => return Ok(none),
        Some((_, J::Obj(h))) => h.clone(),
        Some(_) => return Err(bad(format!("hooks in {rel} is not an object"))),
    };
    for (ev, v) in &have {
        if !matches!(v, J::Arr(_)) {
            return Err(bad(format!("hooks.{ev} in {rel} is not an array")));
        }
    }
    let diffs: Vec<String> = banto_handlers(&have, &heads)
        .iter()
        .map(|(k, _)| label(k, &heads))
        .collect();
    if diffs.is_empty() {
        return Ok(none);
    }
    // take bnt's handlers out in the current order of events; an event that becomes empty goes (one that was empty stays)
    let mut hooks: Vec<(String, J)> = Vec::new();
    for (ev, v) in &have {
        let J::Arr(groups) = v else { unreachable!() };
        let gs: Vec<J> = groups
            .iter()
            .filter_map(|g| strip_group(g, &heads))
            .collect();
        if gs.is_empty() && !groups.is_empty() {
            continue;
        }
        hooks.push((ev.clone(), J::Arr(gs)));
    }
    if let Some(slot) = top.iter_mut().find(|(k, _)| k == "hooks") {
        slot.1 = J::Obj(hooks);
    }
    let mut text =
        serde_json::to_string_pretty(&J::Obj(top)).map_err(|e| Fail::internal(e.to_string()))?;
    text.push('\n');
    Ok(Plan {
        write: Some(text),
        diffs,
    })
}

/// Reads a file (None when there is none).
fn read_opt(p: &Path) -> Res<Option<String>> {
    match fs::read_to_string(p) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Fail::context(
            format!("cannot read {}: {e}", p.display()),
            "check the file permissions",
        )),
    }
}

/// Takes bnt's hooks out of settings.json. Returns true when it wrote (nothing to take out writes nothing). The content
/// before is copied to `backup_dir`; the write goes to a tmp file in the same folder and is renamed (through a symlink,
/// the target file is rewritten).
pub fn apply(settings: &Path, home: &Path, backup_dir: &Path) -> Res<bool> {
    let io = |what: &str, p: &Path, e: std::io::Error| {
        Fail::context(
            format!("{what}: {}: {e}", p.display()),
            "check the file permissions and free space",
        )
    };
    let target: PathBuf = fs::canonicalize(settings).unwrap_or_else(|_| settings.to_path_buf());
    let old = read_opt(&target)?;
    let p = plan(old.as_deref(), home)?;
    let (Some(text), Some(o)) = (p.write, &old) else {
        return Ok(false);
    };
    fs::create_dir_all(backup_dir)
        .map_err(|e| io("cannot create the backup folder", backup_dir, e))?;
    let now = timefmt::now_ms();
    let b = backup_dir.join(format!(
        "{}.{}-{:03}-{}",
        names::SETTINGS_BACKUP_PREFIX,
        timefmt::local_compact(now),
        now.rem_euclid(1000),
        std::process::id()
    ));
    fs::write(&b, o).map_err(|e| io("cannot write the backup", &b, e))?;
    let dir = target.parent().unwrap_or(Path::new("."));
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "settings.json".into());
    let tmp = dir.join(format!("{name}.tmp.{}", std::process::id()));
    let r = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        if let Ok(m) = fs::metadata(&target) {
            fs::set_permissions(&tmp, m.permissions())?;
        }
        fs::rename(&tmp, &target)
    })();
    if let Err(e) = r {
        let _ = fs::remove_file(&tmp);
        return Err(io("cannot write", &target, e));
    }
    Ok(true)
}

/// Where the personal Claude Code settings.json is, and words for where that came from: under `CLAUDE_CONFIG_DIR` (when
/// absolute), else `$HOME/.claude/settings.json`.
fn claude_settings(env: &Env) -> Res<(PathBuf, String)> {
    if let Some(d) = env
        .get(super::CONFIG_DIR_VAR)
        .map(Path::new)
        .filter(|d| d.is_absolute())
    {
        let p = d.join(super::SETTINGS_FILE);
        let from = format!("{} (from {})", p.display(), super::CONFIG_DIR_VAR);
        return Ok((p, from));
    }
    let p = env.home()?.join(super::SETTINGS_JSON_REL);
    Ok((p, format!("~/{} (from HOME)", super::SETTINGS_JSON_REL)))
}

// ---- the plugin (the claude plugin commands) ---------------------------------------------------------------------

/// How long to wait for one `claude plugin` (the marketplace is a local directory, so there is no network; a stop does
/// not stop the install).
const CLAUDE_PLUGIN_TIMEOUT: Duration = Duration::from_secs(120);

/// The id of bnt's plugin (`<plugin>@<marketplace>`).
pub fn plugin_id() -> String {
    format!("{}@{}", super::PLUGIN_NAME, super::PLUGIN_MARKETPLACE)
}

/// The state of bnt's plugin at user scope (id, scope and enabled of `claude plugin list --json`).
#[derive(Debug, PartialEq)]
enum PluginState {
    Enabled,
    Disabled,
    Missing,
}

/// Runs `claude <args>` and returns stdout on exit 0 (a nonzero exit or a timeout fails, with stderr).
fn claude(claude: &Path, args: &[&str]) -> Res<String> {
    claude_within(claude, args, CLAUDE_PLUGIN_TIMEOUT)
}

/// [`claude`] with the time limit as an argument (tests give a short one).
fn claude_within(claude: &Path, args: &[&str], limit: Duration) -> Res<String> {
    let shown = format!("claude {}", args.join(" "));
    let fail = |msg: String| {
        Fail::new(
            Code::External,
            msg,
            "check that claude runs (claude --version), then run it again",
        )
    };
    let mut child = Command::new(claude)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| fail(format!("cannot run {shown}: {e}")))?;
    let Some(e) = wait_limited(&mut child, limit, Stop::Child, usize::MAX)
        .map_err(|e| fail(format!("cannot wait for {shown}: {e}")))?
    else {
        return Err(fail(format!(
            "{shown} did not end within {} s",
            limit.as_secs()
        )));
    };
    let (status, out, err) = (
        e.status,
        String::from_utf8_lossy(&e.stdout).to_string(),
        String::from_utf8_lossy(&e.stderr).to_string(),
    );
    if !status.success() {
        let tail = format!("{}\n{}", out.trim(), err.trim());
        return Err(fail(format!(
            "{shown} exited {}: {}",
            status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "by a signal".into()),
            tail.trim()
        )));
    }
    Ok(out)
}

/// Reads the state of bnt's plugin at user scope from the output of `claude plugin list --json`.
fn parse_plugin_list(text: &str) -> Res<PluginState> {
    let v: serde_json::Value = serde_json::from_str(text.trim()).map_err(|e| {
        Fail::new(
            Code::External,
            format!("cannot read the output of claude plugin list --json: {e}"),
            "check that claude is 2.1.268 or newer (claude --version)",
        )
    })?;
    let Some(a) = v.as_array() else {
        return Err(Fail::new(
            Code::External,
            "the output of claude plugin list --json is not an array",
            "check that claude is 2.1.268 or newer (claude --version)",
        ));
    };
    let id = plugin_id();
    let mine = a.iter().find(|p| {
        p.get("id").and_then(serde_json::Value::as_str) == Some(id.as_str())
            && p.get("scope").and_then(serde_json::Value::as_str) == Some(super::PLUGIN_SCOPE)
    });
    Ok(match mine {
        None => PluginState::Missing,
        Some(p) if p.get("enabled").and_then(serde_json::Value::as_bool) == Some(true) => {
            PluginState::Enabled
        }
        Some(_) => PluginState::Disabled,
    })
}

/// The state of bnt's plugin at user scope (claude is `BANTO_CLAUDE_BIN` → PATH → `~/.local/bin/claude`).
fn plugin_state(env: &Env) -> Res<PluginState> {
    let c = super::bin(env)?;
    parse_plugin_list(&claude(&c, &["plugin", "list", "--json"])?)
}

/// `bnt hook install-plugin`: bnt self install calls it before the switch, and bnt-rollback when it goes back to a version
/// with the plugin; people do not run it. Does nothing when the plugin is enabled at user scope. When it is not
/// installed, runs `claude plugin marketplace add <root> --scope user` and `claude plugin install banto@banto --scope
/// user`; when it is installed but disabled, `claude plugin enable`. Fails when it is still not enabled after that.
///
/// With `--moved` (bnt's place moved, so the marketplace still names the old root), it first runs `claude plugin
/// marketplace remove banto` (which also removes the plugin installed from it), then adds the marketplace from the new
/// root and installs the plugin, whatever the list said.
pub fn cmd_install_plugin(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} hook {} [{}]",
        names::HOOK_INSTALL_PLUGIN,
        names::HOOK_PLUGIN_MOVED
    );
    let moved = match rest {
        [] => false,
        [a] if a == names::HOOK_PLUGIN_MOVED => true,
        _ => {
            no_args(rest, &usage)?;
            false
        }
    };
    let root = env.home()?.join(super::PLUGIN_DIR_REL);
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
    let c = super::bin(env)?;
    let id = plugin_id();
    let scope = super::PLUGIN_SCOPE;
    if moved {
        let r = root.display().to_string();
        // it fails when there is no such marketplace, which is the state this step wants
        let _ = claude(
            &c,
            &["plugin", "marketplace", "remove", super::PLUGIN_MARKETPLACE],
        );
        claude(&c, &["plugin", "marketplace", "add", &r, "--scope", scope])?;
        claude(&c, &["plugin", "install", &id, "--scope", scope])?;
    } else {
        match parse_plugin_list(&claude(&c, &["plugin", "list", "--json"])?)? {
            PluginState::Enabled => {
                println!("The {BIN} plugin {id} is enabled at {scope} scope (nothing run)");
                return Ok(());
            }
            PluginState::Disabled => {
                claude(&c, &["plugin", "enable", &id, "--scope", scope])?;
            }
            PluginState::Missing => {
                let r = root.display().to_string();
                claude(&c, &["plugin", "marketplace", "add", &r, "--scope", scope])?;
                claude(&c, &["plugin", "install", &id, "--scope", scope])?;
            }
        }
    }
    match parse_plugin_list(&claude(&c, &["plugin", "list", "--json"])?)? {
        PluginState::Enabled => {
            println!(
                "Installed the {BIN} plugin {id} at {scope} scope from {r}",
                r = root.display()
            );
            Ok(())
        }
        s => Err(Fail::new(
            Code::External,
            format!(
                "the {BIN} plugin {id} is not enabled at {scope} scope after installing ({s:?})"
            ),
            "read claude plugin list, then run it again",
        )),
    }
}

/// `bnt hook sync-settings`: step 6 of bnt self install calls it after the plugin is installed; people do not run it. Removes
/// nothing unless bnt's plugin is enabled at user scope (otherwise there would be a time with bnt's hooks nowhere).
pub fn cmd_sync(rest: &[String], env: &Env) -> Res<()> {
    no_args(rest, &format!("{BIN} hook {}", names::HOOK_SYNC_SETTINGS))?;
    let home = env.home()?;
    let (settings, shown) = claude_settings(env)?;
    let state = plugin_state(env)?;
    if state != PluginState::Enabled {
        return Err(Fail::context(
            format!(
                "the {BIN} plugin {} is not enabled at {} scope ({state:?}); the {BIN} hooks in {shown} were not removed",
                plugin_id(),
                super::PLUGIN_SCOPE
            ),
            format!("run {BIN} install again (it installs the plugin first)"),
        ));
    }
    let backup = env.state_root()?.join(names::SETTINGS_BACKUP_DIR);
    if apply(&settings, &home, &backup)? {
        println!(
            "Removed the {BIN} hooks from {shown}; the {BIN} plugin carries them (previous content: {})",
            backup.display()
        );
    } else {
        println!("No {BIN} hooks in {shown} (nothing written)");
    }
    Ok(())
}

/// The doctor line. Adds to ng when bnt's hooks are left in settings.json (they would run twice with the plugin), or
/// when bnt's plugin is not enabled at user scope.
pub fn doctor(env: &Env, ng: &mut Vec<String>) {
    let fix = format!("{BIN} install");
    if let (Ok(home), Ok((settings, rel))) = (env.home(), claude_settings(env)) {
        let target = fs::canonicalize(&settings).unwrap_or(settings);
        match read_opt(&target).and_then(|t| plan(t.as_deref(), &home)) {
            Ok(p) if p.diffs.is_empty() => println!(
                "{BIN} hooks in {rel}: none (the {BIN} plugin carries them)"
            ),
            Ok(p) => ng.push(format!(
                "{BIN} hooks are left in {rel} and run twice with the {BIN} plugin: {} (fix: {fix} removes them)",
                p.diffs.join("; ")
            )),
            Err(f) => ng.push(format!("{} (fix: {})", f.msg, f.fix)),
        }
        if let Some(w) = nudge_warning(env, &target, &rel) {
            println!("{w}");
        }
    }
    let id = plugin_id();
    let scope = super::PLUGIN_SCOPE;
    match plugin_state(env) {
        Ok(PluginState::Enabled) => println!("{BIN} plugin: {id} enabled at {scope} scope"),
        Ok(s) => ng.push(format!(
            "the {BIN} plugin {id} is not enabled at {scope} scope ({s:?}; the terminal banto has no {BIN} hooks) (fix: {fix})"
        )),
        Err(f) => ng.push(format!(
            "cannot check the {BIN} plugin: {} (fix: {})",
            f.msg, f.fix
        )),
    }
}

/// The warning (not NG) when nothing gives the built-in nudge variable to a terminal banto that the user starts by
/// hand: neither the environment doctor runs in nor the `env` of the personal settings.json (`shown`) has it. Claude
/// Code ignores it in a project's `.claude/settings.json` (such as the banto home's), so those two are the places that
/// count. A value the user set (even one that keeps the nudge) is their choice and gets no warning.
fn nudge_warning(env: &Env, settings: &Path, shown: &str) -> Option<String> {
    let var = super::SILENT_TURN_REMINDER_VAR;
    let in_settings = read_opt(settings)
        .ok()
        .flatten()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some_and(|v| v.get("env").and_then(|e| e.get(var)).is_some());
    if env.get(var).is_some() || in_settings {
        return None;
    }
    let off = super::SILENT_TURN_REMINDER_OFF;
    let mode = format!(
        "{} {}",
        super::PERMISSION_MODE_ARG,
        super::PERMISSION_MODE_AUTO
    );
    Some(format!(
        "Warning: {var} is not set for a terminal banto you start by hand, so Claude Code may nudge it to write narration. Fix: start the terminal banto with {BIN} banto start (it gives {var}={off} to that claude only), or with {var}={off} {} {mode}; \"{var}\": \"{off}\" in \"env\" of {shown} also works but applies to every session (a project's .claude/settings.json cannot set it)",
        super::EXE
    ))
}

/// The matchers of the PreToolUse groups that hold `bnt hook pre-tool` (handlers whose command starts with `prefix` and
/// ends with `pre-tool`).
fn pretool_matchers(text: &str, prefix: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let Some(groups) = v
        .get("hooks")
        .and_then(|h| h.get("PreToolUse"))
        .and_then(serde_json::Value::as_array)
    else {
        return Vec::new();
    };
    let want = format!("{prefix}{}", names::HOOK_PRE_TOOL);
    groups
        .iter()
        .filter(|g| {
            g.get("hooks")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|hs| {
                    hs.iter().any(|h| {
                        h.get("command").and_then(serde_json::Value::as_str) == Some(want.as_str())
                    })
                })
        })
        .map(|g| {
            g.get("matcher")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string()
        })
        .collect()
}

/// The tools that need a matcher in the hooks.json of the plugin of the roles bnt starts when a `[[guard]]` rule hits
/// them (besides Bash and mcp__).
const WORKER_GUARD_TOOLS: &[&str] = &["Edit", "Write", "WebFetch"];

/// Whether the matchers reach the tool `tool` (empty, `*`, or one of the `|`-separated names is the same).
fn reaches_tool(ms: &[String], tool: &str) -> bool {
    ms.iter()
        .any(|m| m.is_empty() || m == "*" || m.split('|').any(|x| x == tool))
}

/// Whether the matchers reach the Bash or the mcp__ tools (`*` and empty reach all; mcp__ needs a matcher that holds
/// `mcp__`).
fn reaches(ms: &[String], bash: bool) -> bool {
    ms.iter().any(|m| {
        m.is_empty()
            || m == "*"
            || if bash {
                m.split('|').any(|x| x == "Bash")
            } else {
                m.contains("mcp__")
            }
    })
}

/// The approval gate line of doctor (`[[guard]]`). Adds to ng when there are rules but the stop does not reach somewhere
/// (the line of the config read reports rules that were dropped). It looks only at PreToolUse in the hooks.json of bnt's
/// plugin: Bash, mcp__ and the tools of [`WORKER_GUARD_TOOLS`] the rules hit. The roles bnt starts (`--plugin-dir`) and
/// the terminal banto (the plugin installed at user scope) run on the same hooks.json.
pub fn guard_doctor(env: &Env, rules: &[crate::guard::Rule], dropped: usize, ng: &mut Vec<String>) {
    let dropped = if dropped > 0 {
        format!(", {dropped} dropped (NG above)")
    } else {
        String::new()
    };
    if rules.is_empty() {
        println!(
            "Approval gate: none (config [[{}]]){dropped}",
            names::GUARD_TABLE
        );
        return;
    }
    let mut per: Vec<(&str, usize)> = Vec::new();
    for r in rules {
        match per.iter_mut().find(|(c, _)| *c == r.category) {
            Some((_, n)) => *n += 1,
            None => per.push((&r.category, 1)),
        }
    }
    println!(
        "Approval gate: {} rules ({}){dropped}",
        rules.len(),
        per.iter()
            .map(|(c, n)| format!("{c} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let Ok(home) = env.home() else {
        return;
    };
    let prefix = banto_prefix(&home);
    let mut lack = Vec::new();
    // Edit, Write and WebFetch in hooks.json, where a rule hits them
    let tools: Vec<&str> = WORKER_GUARD_TOOLS
        .iter()
        .copied()
        .filter(|t| {
            rules
                .iter()
                .any(|r| crate::guard::tool_matches(t, &r.tools))
        })
        .collect();
    let plugin = Path::new(super::PLUGIN_DIR_REL).join(super::PLUGIN_HOOKS_JSON);
    let p = home.join(&plugin);
    let p = fs::canonicalize(&p).unwrap_or(p);
    let rel = format!("~/{}", plugin.display());
    let ms = fs::read_to_string(&p)
        .map(|t| pretool_matchers(&t, &prefix))
        .unwrap_or_default();
    for t in &tools {
        if !reaches_tool(&ms, t) {
            lack.push(format!("PreToolUse ({t}) in {rel}"));
        }
    }
    if !reaches(&ms, true) {
        lack.push(format!("PreToolUse (Bash) in {rel}"));
    }
    if !reaches(&ms, false) {
        lack.push(format!("PreToolUse (mcp__.*) in {rel}"));
    }
    if !lack.is_empty() {
        ng.push(format!(
            "Approval gate does not reach: no {BIN} hook {} in {} (fix: run {BIN} install again; install places ~/{})",
            names::HOOK_PRE_TOOL,
            lack.join(", "),
            super::PLUGIN_DIR_REL
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/h";

    fn plugin_hooks() -> String {
        include_str!("../../../share/plugin/hooks/hooks.json").replace("@HOME@", HOME)
    }

    /// The bnt handlers of the plugin's hooks.json are the twelve that bnt runs: session-start, watch, pre-tool, ask-answer,
    /// tool-done, permission, user-prompt, stop, stop-failure and notification.
    #[test]
    fn plugin_hooks_are_the_twelve_bnt_handlers() {
        let J::Obj(top) = parse(&plugin_hooks(), "plugin").unwrap() else {
            panic!("not an object")
        };
        let Some((_, J::Obj(hooks))) = top.iter().find(|(k, _)| k == "hooks") else {
            panic!("no hooks")
        };
        let prefix = banto_prefix(Path::new(HOME));
        let mut got: Vec<(String, String, String)> =
            banto_handlers(hooks, std::slice::from_ref(&prefix))
                .into_iter()
                .map(|((ev, m, c), _)| (ev, m, c.strip_prefix(&prefix).unwrap().to_string()))
                .collect();
        got.sort();
        let mut want: Vec<(String, String, String)> = [
            ("SessionStart", "", "session-start"),
            ("SessionStart", "", "watch"),
            ("PreToolUse", "*", "pre-tool"),
            ("PostToolUse", "AskUserQuestion", "ask-answer"),
            ("PostToolUse", "*", "tool-done"),
            ("PostToolUseFailure", "*", "tool-done"),
            ("PermissionRequest", "*", "permission"),
            ("UserPromptSubmit", "", "user-prompt"),
            ("Stop", "", "stop"),
            ("Stop", "", "watch"),
            ("StopFailure", "", "stop-failure"),
            (
                "Notification",
                "permission_prompt|quota_auto_resume_fired|quota_auto_resume_stale|\
                 quota_auto_resume_disabled",
                "notification",
            ),
        ]
        .iter()
        .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
        .collect();
        want.sort();
        assert_eq!(got, want);
    }

    /// The shape of a personal ~/.claude/settings.json today (with git-guard.py, and bnt's hooks in separate groups).
    const NOW: &str = r#"{
  "env": {"Z": "1", "A": "2"},
  "hooks": {
    "PreToolUse": [{"matcher": "Bash", "hooks": [
      {"type": "command", "command": "/h/.claude/hooks/git-guard.py"},
      {"type": "command", "command": "/h/.local/share/banto/bin/bnt hook pre-tool"}]}],
    "Stop": [
      {"hooks": [{"type": "command", "command": "/h/.local/share/banto/bin/bnt hook watch", "async": true, "asyncRewake": true, "timeout": 86400}]},
      {"hooks": [{"type": "command", "command": "/h/.local/share/banto/bin/bnt hook stop", "timeout": 5}]}],
    "Notification": []
  },
  "model": "opus"
}"#;

    /// Only bnt's hooks go; the git-guard group, the keys outside hooks and their order, and an event that was empty stay. A
    /// second run writes nothing.
    #[test]
    fn strip_keeps_other_hooks_and_order() {
        let p = plan(Some(NOW), Path::new(HOME)).unwrap();
        let out = p.write.expect("bnt hooks are there");
        let want = r#"{
  "env": {
    "Z": "1",
    "A": "2"
  },
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "/h/.claude/hooks/git-guard.py"
          }
        ]
      }
    ],
    "Notification": []
  },
  "model": "opus"
}
"#;
        assert_eq!(out, want);
        let again = plan(Some(&out), Path::new(HOME)).unwrap();
        assert!(again.write.is_none() && again.diffs.is_empty());
    }

    /// A `claude plugin` that does not end within its limit is stopped and fails with exit 13.
    #[test]
    fn claude_past_its_limit_is_exit_13() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::testdir::TestDir::new("claude-limit");
        let p = dir.join("claude");
        fs::write(&p, "#!/bin/sh\nexec sleep 30\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        let got = claude_within(&p, &["plugin", "list"], Duration::from_millis(200));
        assert_eq!(got.map_err(|f| f.code), Err(Code::External));
    }
}
