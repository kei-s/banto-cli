//! The hc status for an agent that does not report it.
//!
//! Claude Code asks the terminal `OSC 7501 ; ?` once at startup; when the answer is late (high load) it never reports
//! its status for the life of the process, and hc shows `reported: false`, `status: null`. For a lead's, worker's or
//! reviewer's agent (`BANTO_BIND` and `HC_TERMINAL_ID`), the first UserPromptSubmit or PreToolUse hook of the agent
//! process asks `hc get` once whether it reports itself. If not, the hooks write the status into the agent's own pty:
//! working on UserPromptSubmit and PreToolUse, blocked (kind question) on a PreToolUse of the agent's ask tool, blocked
//! (kind permission) on a permission prompt (Notification), idle on a Stop that ends the turn. Best-effort: every
//! failure is ignored.
//!
//! The decision is kept in the ledger meta `<HC_OSC_META>:<bind>` as `<agent pid>\t<pty path>` (an empty path
//! writes nothing). A new agent process in the same bind (another pid) decides again. The Stop and Notification paths
//! read only that row: they do not call hc and do not spawn ps (the 100 ms budget of Stop).

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{FileTypeExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;

use serde_json::Value;

use crate::config::Config;
use crate::env::{Env, HC_TERMINAL_VAR};
use crate::error::Res;
use crate::hc;
use crate::ledger::{self, Ledger};
use crate::names;

/// The test door: a file path that replaces the pty of the agent (only with `BANTO_DEV=1`)
const DEV_TTY: &str = "DEV_CLAUDE_TTY";

/// The state written in the OSC
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Working,
    Idle,
    /// The agent cannot go on until the user does something
    Blocked(BlockKind),
}

/// What a blocked agent waits for (the `kind` of the OSC)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    /// a permission prompt: the user approves or denies
    Permission,
    /// the agent asks the user a question
    Question,
}

impl State {
    /// The fields before `app`: `state=<word>` and, for blocked, `:kind=<kind>`
    fn fields(self) -> &'static str {
        match self {
            State::Working => "state=working",
            State::Idle => "state=idle",
            State::Blocked(BlockKind::Permission) => "state=blocked:kind=permission",
            State::Blocked(BlockKind::Question) => "state=blocked:kind=question",
        }
    }
}

/// `ESC ] 7501 ; state=<state>[:kind=<kind>]:app=<app> BEL` (the form Claude Code writes; every write has app, as each
/// report replaces the record whole)
pub fn sequence(state: State, kind: crate::agent::AgentKind) -> Vec<u8> {
    format!(
        "\x1b]{};{}:app={}\x07",
        names::OSC_STATUS_CODE,
        state.fields(),
        crate::agent::profile(kind).osc_app
    )
    .into_bytes()
}

/// The meta key of the decision for `bind`
pub fn meta_key(bind: &str) -> String {
    format!("{}:{bind}", names::HC_OSC_META)
}

/// The stored decision: (agent pid, pty path; None = write nothing)
fn parse(v: &str) -> Option<(u32, Option<PathBuf>)> {
    let (pid, path) = v.split_once('\t')?;
    let pid = pid.parse().ok()?;
    Some((pid, (!path.is_empty()).then(|| PathBuf::from(path))))
}

fn door(env: &Env) -> Option<PathBuf> {
    env.dev_enabled()
        .then(|| env.banto(DEV_TTY).map(PathBuf::from))
        .flatten()
}

/// The pid of the agent that called the hook: the one the agent put in the hook's env (`CLAUDE_PID`; no ps), else
/// [`crate::agent::caller_pid`]. The dev door `BANTO_DEV_CLAUDE_PID` comes first
pub(super) fn own_pid(env: &Env) -> Option<u32> {
    if env.dev_enabled() && env.banto("DEV_CLAUDE_PID").is_some() {
        return crate::agent::caller_pid(crate::agent::running(env), env);
    }
    crate::agent::env_pid(crate::agent::running(env), env)
        .or_else(|| crate::agent::caller_pid(crate::agent::running(env), env))
}

/// Whether `p` is a character device directly under /dev (a pty such as /dev/ttys003)
fn is_tty_device(p: &Path) -> bool {
    p.parent() == Some(Path::new("/dev"))
        && fs::metadata(p).is_ok_and(|m| m.file_type().is_char_device())
}

/// The pty of the agent `pid`: `ps -o tty= -p <pid>` (`ttys003` → /dev/ttys003). None for `??`, nothing, or not a
/// character device under /dev. The dev door replaces it with a file
fn pty_of(env: &Env, pid: u32) -> Option<PathBuf> {
    if let Some(p) = door(env) {
        return Some(p);
    }
    let o = crate::sys::tool("ps")?
        .args(["-o", "tty=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let tty = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if tty.is_empty() || tty.starts_with('?') || tty.contains('/') && !tty.starts_with("/dev/") {
        return None;
    }
    let p = if tty.starts_with("/dev/") {
        PathBuf::from(tty)
    } else {
        Path::new("/dev").join(tty)
    };
    is_tty_device(&p).then_some(p)
}

/// Write the OSC of `state` to `path` in one write (O_WRONLY|O_NONBLOCK|O_NOCTTY). Only a pty under /dev or the dev
/// door. Failures are ignored
fn write_to(env: &Env, path: &Path, state: State) {
    let is_door = door(env).as_deref() == Some(path);
    if !is_door && !is_tty_device(path) {
        return;
    }
    let mut o = OpenOptions::new();
    o.write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        // The door is a plain file: append, so that a later write does not overwrite an earlier one
        .append(is_door);
    if let Ok(mut f) = o.open(path) {
        let _ = f.write(&sequence(state, crate::agent::running(env)));
    }
}

fn enabled(env: &Env) -> bool {
    Config::load(env).herdr_status_osc(env)
}

/// UserPromptSubmit and PreToolUse of a lead, worker or reviewer (`BANTO_BIND` and `HC_TERMINAL_ID`): decide once per agent
/// process whether it reports its status itself, and if not, write `state` (working, or blocked on a question for the
/// agent's ask tool). Best-effort
pub fn turn_on(env: &Env, deadline: Instant, state: State) {
    let _ = turn_on_res(env, deadline, state);
}

/// The state a PreToolUse of `tool` writes: blocked on a question for the agent's ask tool, else working
pub fn pre_tool_state(env: &Env, tool: Option<&str>) -> State {
    if tool == Some(crate::agent::profile(crate::agent::running(env)).ask_tool) {
        State::Blocked(BlockKind::Question)
    } else {
        State::Working
    }
}

fn turn_on_res(env: &Env, deadline: Instant, state: State) -> Res<()> {
    let (Some(bind), Some(term)) = (env.banto("BIND"), env.get(HC_TERMINAL_VAR)) else {
        return Ok(());
    };
    if env.banto("ROLE").is_none() || !enabled(env) {
        return Ok(());
    }
    let Some(pid) = own_pid(env) else {
        return Ok(());
    };
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(());
    };
    l.space_guard = false;
    l.wait_until(deadline)?;
    let key = meta_key(bind);
    let stored = l
        .read(|tx| ledger::meta_get(tx, &key))?
        .as_deref()
        .and_then(parse);
    let pty = match stored {
        Some((p, pty)) if p == pid => pty,
        _ => {
            // Decide: only `reported: false` with `status: null` counts as "not reporting". hc unreadable: no decision
            let Some(reports) = reports_itself(env, term) else {
                return Ok(());
            };
            let pty = if reports { None } else { pty_of(env, pid) };
            let value = format!(
                "{pid}\t{}",
                pty.as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            );
            l.write_quiet(|tx| ledger::meta_put(tx, &key, &value))?;
            pty
        }
    };
    if let Some(p) = pty {
        write_to(env, &p, state);
    }
    Ok(())
}

/// `hc get <term> --json` within [`hc::GET_TIMEOUT`]: Some(false) only for `reported: false` and `status: null`.
/// None when hc cannot be read
fn reports_itself(env: &Env, term: &str) -> Option<bool> {
    let path = hc::hc_path(env).ok()?;
    let c = hc::get_json(&path, term).ok()?;
    if c.code != Some(0) {
        return None;
    }
    let v = c.json()?;
    let silent = v.get("reported").and_then(Value::as_bool) == Some(false)
        && v.get("status").is_some_and(Value::is_null);
    Some(!silent)
}

/// A permission prompt (Notification) of a lead, worker or reviewer: write blocked (kind permission) if the stored
/// decision says the agent does not report itself. Reads only the meta row, like [`turn_end`]. Best-effort
pub fn permission_prompt(env: &Env, deadline: Instant) {
    let _ = permission_prompt_res(env, deadline);
}

fn permission_prompt_res(env: &Env, deadline: Instant) -> Res<()> {
    let Some(bind) = env.banto("BIND") else {
        return Ok(());
    };
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(());
    };
    l.space_guard = false;
    l.wait_until(deadline)?;
    write_stored(env, &mut l, bind, State::Blocked(BlockKind::Permission));
    Ok(())
}

/// A Stop that ends the turn (does not block) of a lead, worker or reviewer: write idle if the stored decision says the
/// agent does not report itself. Reads only the meta row (no hc, no ps). Best-effort
pub fn turn_end(env: &Env, l: &mut Ledger, bind: &str) {
    write_stored(env, l, bind, State::Idle);
}

/// Write `state` if the stored decision of `bind` says the agent does not report itself. Reads only the meta row (no
/// hc, no ps). When `CLAUDE_PID` is in the env and differs from the stored pid (another agent), nothing is written
fn write_stored(env: &Env, l: &mut Ledger, bind: &str, state: State) {
    if env.get(HC_TERMINAL_VAR).is_none() || env.banto("ROLE").is_none() {
        return;
    }
    let Ok(Some(v)) = l.read(|tx| ledger::meta_get(tx, &meta_key(bind))) else {
        return;
    };
    let Some((pid, Some(pty))) = parse(&v) else {
        return;
    };
    let own = if env.dev_enabled() && env.banto("DEV_CLAUDE_PID").is_some() {
        env.banto("DEV_CLAUDE_PID")
            .and_then(|v| v.parse::<u32>().ok())
    } else {
        crate::agent::env_pid(crate::agent::running(env), env)
    };
    if own.is_some_and(|o| o != pid) || !enabled(env) {
        return;
    }
    write_to(env, &pty, state);
}
