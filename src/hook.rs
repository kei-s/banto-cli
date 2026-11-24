//! `bnt hook session-start|stop|watch|pre-tool|ask-answer|user-prompt` (called by Claude Code's hooks; people do not run
//! them), and the internal `bnt hook redeliver` (the redelivery child process).
//!
//! The hook rules: the entry catches panics, exits 0 and writes one `incident` line in events (nothing when it cannot).
//! A session without a bnt role, or a root without a ledger, does nothing (exit 0, no output). No ledger is made at a root
//! without one.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead as _, BufReader, IsTerminal as _, Read as _, Seek as _, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::config::Config;
use crate::context::{self, Binding, Role};
use crate::deliver;
use crate::env::{Env, HC_TERMINAL_VAR, SESSION_ID_VAR};
use crate::error::{Fail, Res};
use crate::hc::{self, Peer};
use crate::ledger::{self, Ledger};
use crate::message;
use crate::names::{self, ASK_DELETE_EVENT, BIN, OP_WATCH_WAKE};
use crate::queue;
use crate::timefmt;
use crate::workers;

pub mod hcstatus;

/// How long stop waits for the ledger lock (the hook returns within 100 ms).
pub const STOP_BUSY_MS: u64 = 50;
/// How often the watcher looks at the ledger again (ledger writes do not show in hc events, so it reads data_version).
pub const WATCH_POLL_MS: u64 = 1000;
/// The watcher's timed re-read: it reads the ledger again this often even when no hc event comes and the
/// ledger does not change, so the time-based wakes (the ask rewake, a free slot after the load falls) run
/// for a Herdr banto too. The same period as the SDK host's `bnt sdk tick`.
pub const WATCH_TICK_MS: u64 = 60_000;

/// The tick period in ms: [`WATCH_TICK_MS`], or `BANTO_WATCH_TICK_MS` ([`names::WATCH_TICK_MS_VAR`]). The one source for
/// the Herdr watcher's timed re-read and the SDK banto host's `bnt sdk tick` (bnt passes it to the host as
/// [`names::SDK_HOST_TICK_ARG`]).
pub fn tick_ms(env: &Env) -> u64 {
    env_ms(env, names::WATCH_TICK_MS_VAR, WATCH_TICK_MS)
}
/// How long to wait and gather before waking.
pub const WATCH_SETTLE_MS: u64 = 2000;
/// The gap after which the heartbeat of hc events (every 15 seconds) counts as lost.
pub const HEARTBEAT_GAP: Duration = Duration::from_secs(20);
/// The wait before reconnecting after hc events dropped.
pub const RECONNECT_WAIT: Duration = Duration::from_secs(2);
/// The watcher's lifetime (it ends itself 10 minutes before the registered timeout of 86400 seconds).
pub const WATCH_MAX_MS: u64 = (86_400 - 600) * 1000;
/// How long to wait for an old watcher to let the lock go.
pub const WATCH_LOCK_WAIT: Duration = Duration::from_secs(3);
/// How many messages the block reason of stop lists.
pub const REASON_LIST_MAX: usize = 20;
/// The most it reads from stdin (the hook JSON).
const STDIN_MAX: u64 = 1 << 20;

/// The hook's output.
#[derive(Debug, Default)]
struct HookOut {
    code: u8,
    stdout: Option<String>,
    stderr: Option<String>,
}

impl HookOut {
    fn silent() -> Self {
        Self::default()
    }

    fn json(v: &Value) -> Self {
        HookOut {
            code: 0,
            stdout: Some(v.to_string()),
            stderr: None,
        }
    }

    /// The asyncRewake wake (exit 2, the reason on stderr).
    fn wake(msg: String) -> Self {
        HookOut {
            code: 2,
            stdout: None,
            stderr: Some(msg),
        }
    }
}

/// The entry of `bnt hook …`. Returns the exit code (panics and failures are exit 0).
pub fn main(args: &[String], env: &Env) -> u8 {
    let name = args.first().cloned().unwrap_or_default();
    let rest = args.get(1..).unwrap_or(&[]).to_vec();
    // no default panic message on stderr: with asyncRewake, stderr becomes the wake text
    panic::set_hook(Box::new(|_| {}));
    let r = panic::catch_unwind(AssertUnwindSafe(|| dispatch(&name, &rest, env)));
    let out = match r {
        Ok(Ok(out)) => out,
        Ok(Err(f)) => {
            incident(env, &name, &format!("{} (exit {})", f.msg, f.code.exit()));
            HookOut::silent()
        }
        Err(p) => {
            let msg = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "panic".into());
            incident(env, &name, &format!("panic: {msg}"));
            HookOut::silent()
        }
    };
    // no panic on a pipe the reader closed (Rust ignores SIGPIPE, so println! panics on EPIPE)
    if let Some(s) = out.stdout {
        let _ = writeln!(std::io::stdout().lock(), "{s}");
    }
    if let Some(s) = out.stderr {
        let _ = writeln!(std::io::stderr().lock(), "{s}");
    }
    out.code
}

#[expect(
    clippy::panic,
    reason = "the development switch DEV_PANIC tests that a panic in a hook ends with exit 0"
)]
fn dispatch(name: &str, rest: &[String], env: &Env) -> Res<HookOut> {
    if env.dev_enabled() && env.banto("DEV_PANIC") == Some(name) {
        panic!("test panic by {}", names::env_var("DEV_PANIC"));
    }
    match name {
        "session-start" => Ok(session_start(env, &read_input())),
        "stop" => stop(env, &read_input()),
        "watch" => watch(env, &read_input()),
        names::HOOK_PRE_TOOL => pre_tool(env, &read_input()),
        names::HOOK_ASK_ANSWER => {
            crate::apprledger::ask_answer(env, &read_input()).map(|()| HookOut::silent())
        }
        names::HOOK_USER_PROMPT => user_prompt(env, &read_input()),
        "redeliver" => redeliver(env, rest),
        other => Err(Fail::usage(
            format!("unknown hook: {other}"),
            format!(
                "{BIN} hook session-start|stop|watch|pre-tool|{}|{}",
                names::HOOK_ASK_ANSWER,
                names::HOOK_USER_PROMPT
            ),
        )),
    }
}

/// The hook JSON from stdin (Null when it cannot be read).
fn read_input() -> Value {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Value::Null;
    }
    let mut buf = Vec::new();
    if stdin.lock().take(STDIN_MAX).read_to_end(&mut buf).is_err() {
        return Value::Null;
    }
    serde_json::from_slice(&buf).unwrap_or(Value::Null)
}

/// One incident line in events (nothing when it cannot write within a short lock wait; keeps stop within 100 ms).
fn incident(env: &Env, hook: &str, msg: &str) {
    let Ok(root) = env.state_root() else { return };
    let Ok(Some(mut l)) = Ledger::open_existing(&root) else {
        return;
    };
    if l.conn
        .busy_timeout(Duration::from_millis(STOP_BUSY_MS))
        .is_err()
    {
        return;
    }
    let _ = l.write_quiet(|tx| {
        message::event(
            tx,
            None,
            &format!("hook:{hook}"),
            "incident",
            &json!({"hook": hook, "msg": msg}),
        )?;
        Ok(())
    });
}

fn input_str<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

// ---- session-start -------------------------------------------------------------------------

/// SessionStart binds the input session_id in terms (startup binds only unbound ones; clear, compact and resume bind
/// again only from the same terminal). It also checks that ~/.claude/banto/bin/bnt is the real bnt and tells through
/// additionalContext when not, and adds a line when the version of the first bnt on PATH differs from production
/// ([`path_bnt`]). Leads, workers and reviewers also get the merged always-ask list. A claude without a role (the banto)
/// only looks at waking up again ([`crate::handoff::wake`]).
/// When the claude of the banto (no role) is not in auto mode, one sentence with the current mode and how to switch.
/// None when the hook input has no `permission_mode` (one of the Common input fields of the official hooks; some events
/// lack it) or it is auto. Measured with Claude Code 2.1.329: SessionStart does not get it, UserPromptSubmit does.
fn banto_mode_warning(input: &Value) -> Option<String> {
    let mode = input_str(input, "permission_mode")?;
    if mode == names::CLAUDE_PERMISSION_MODE_AUTO {
        return None;
    }
    let auto = names::CLAUDE_PERMISSION_MODE_AUTO;
    Some(format!(
        "Note: the banto's claude is in permission mode {mode}, not {auto} (it asks for permission on most actions). The banto always runs in {auto}. \
         Ask the user to switch to {auto} with Shift+Tab, or relaunch with claude {} {auto} and run {BIN} banto register",
        names::CLAUDE_PERMISSION_MODE_ARG
    ))
}

/// UserPromptSubmit: keeps the banto's words in the approval records (`apprledger::user_prompt`) and, when the banto (no
/// role) is not in auto mode, returns [`banto_mode_warning`] as additionalContext. The SessionStart input does not get
/// `permission_mode` (measured with Claude Code 2.1.329) and UserPromptSubmit does, so the mode warning is only here.
fn user_prompt(env: &Env, input: &Value) -> Res<HookOut> {
    // A lead's, worker's or reviewer's claude that does not report its status to Herdr: write working
    hcstatus::turn_on(env);
    crate::apprledger::user_prompt(env, input)?;
    if env.banto("ROLE").is_some() {
        return Ok(HookOut::silent());
    }
    let texts: Vec<String> = taken_notice(env, input)
        .into_iter()
        .chain(banto_mode_warning(input))
        .collect();
    Ok(match (!texts.is_empty()).then(|| texts.join("\n\n")) {
        None => HookOut::silent(),
        Some(text) => HookOut::json(&json!({
            "hookSpecificOutput": {
                "hookEventName": "UserPromptSubmit",
                "additionalContext": text,
            }
        })),
    })
}

/// The notice for the old banto that was taken over (the hook input's session_id has the mark
/// [`names::BANTO_TAKEN_META_PREFIX`]). The mark is removed after once. When the ledger cannot be opened or written,
/// nothing is said (so it does not block every time).
fn taken_notice(env: &Env, input: &Value) -> Option<String> {
    let sid = input_str(input, "session_id").filter(|s| !s.is_empty())?;
    let mut l = Ledger::open_existing(&env.state_root().ok()?).ok()??;
    l.space_guard = false;
    l.conn
        .busy_timeout(Duration::from_millis(STOP_BUSY_MS))
        .ok()?;
    let to = l
        .write_quiet(|tx| context::take_taken_notice(tx, sid))
        .ok()??;
    Some(taken_reason(&to))
}

/// The text returned to the old banto that was taken over.
fn taken_reason(to: &str) -> String {
    format!(
        "The banto was taken over by terminal {to} (--{}). This claude is no longer the banto: it cannot write with {BIN}, and no message reminders come. \
         Tell the user in one line that the banto moved to {to}, and stop. Only to bring it back to this terminal, run {BIN} banto register --{}",
        names::TAKE_OVER_FLAG,
        names::TAKE_OVER_FLAG
    )
}

/// When the registered terminal has an SDK conversation waiting for its claim (not the one of this SessionStart's own
/// claude): that terminal and the path of the handoff note (the side of [`context::live_other_banto`] without a pid;
/// None when it cannot be read).
fn claim_pending_banto(env: &Env, input: &Value) -> Option<(String, PathBuf)> {
    let root = env.state_root().ok()?;
    let mut l = Ledger::open_existing(&root).ok()??;
    let sid = input_str(input, "session_id");
    let pid = claude_pid(env);
    match l.read(|tx| context::live_other_banto(tx, pid, sid)).ok()? {
        Some((t, None)) => Some((t, crate::handoff::memo_dir(&root).join(names::HANDOFF_FILE))),
        _ => None,
    }
}

fn session_start(env: &Env, input: &Value) -> HookOut {
    if env.banto("ROLE").is_none() {
        // the mode is not checked here: the SessionStart input has no permission_mode (the warning is in user_prompt)
        let mut texts: Vec<String> = Vec::new();
        match crate::handoff::wake(env, input) {
            Ok(None) => {}
            Ok(Some(t)) => texts.push(t),
            Err(f) => {
                incident(
                    env,
                    "session-start",
                    &format!("{} (exit {})", f.msg, f.code.exit()),
                );
                texts.push(match claim_pending_banto(env, input) {
                    // refused because of an SDK conversation waiting for its claim: do not let it run register (the registration must not
                    // be overwritten with an address)
                    Some((t, memo)) => format!(
                        "Note: the {BIN} wake (handoff memo and banto registration) failed ({}). The SDK conversation of terminal {t} has not been claimed yet. \
                         Do not run {BIN} banto register (it would switch the registration to the hc address, and message for the banto would stop arriving). \
                         Wait for the claim: check that {BIN} whoami returns `role=banto terminal={t} binding=yes`, or that terminal {t} has a state \
                         in the convs of {BIN} status --json, then read the handoff memo ({})",
                        f.msg,
                        memo.display()
                    ),
                    None => format!(
                        "Note: the {BIN} wake (handoff memo and banto registration) failed ({}). Run {BIN} banto register and read the memo",
                        f.msg
                    ),
                });
            }
        }
        if texts.is_empty() {
            return HookOut::silent();
        }
        let text = texts.join("\n\n");
        return HookOut::json(&json!({
            "hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": text,
            }
        }));
    }
    let mut notes: Vec<String> = Vec::new();
    // a binding failure (no root decided, the ledger cannot be opened or written) becomes one note line, and the list below
    // is always given
    if let (Some(bind), Some(sid)) = (env.banto("BIND"), input_str(input, "session_id")) {
        let source = input_str(input, "source").unwrap_or("startup");
        let bound = (|| -> Res<Option<String>> {
            let root = env.state_root()?;
            match Ledger::open_existing(&root)? {
                Some(mut l) => {
                    let pid = claude_pid(env);
                    l.write_quiet(|tx| {
                        // A new or resumed session: the turn goes on
                        clear_turn_end(tx, bind)?;
                        context::bind_session(tx, bind, sid, source, env.get(HC_TERMINAL_VAR), pid)
                    })?;
                    Ok(None)
                }
                None => Ok(Some(format!(
                    "the {BIN} ledger ({}) does not exist. The {BIN} steps cannot be used. Tell the banto",
                    ledger::Ledger::db_path(&root).display()
                ))),
            }
        })();
        match bound {
            Ok(None) => {}
            Ok(Some(n)) => notes.push(n),
            Err(f) => {
                incident(
                    env,
                    "session-start",
                    &format!("{} (exit {})", f.msg, f.code.exit()),
                );
                notes.push(format!(
                    "Note: cannot write to the {BIN} ledger ({}). Stop the {BIN} steps and tell the banto (a worker tells the lead)",
                    f.msg
                ));
            }
        }
    }
    if let Some(p) = identity_problem(env) {
        notes.push(p);
    }
    // one line when the version of the first bnt on PATH differs from production (no child for the same file; quiet when it
    // cannot be read)
    if let PathBanto::Differs {
        path,
        against,
        path_ver,
        against_ver,
    } = path_banto(env)
    {
        notes.push(path_version_warning(
            &path,
            &against,
            &path_ver,
            &against_ver,
        ));
    }
    // the merged always-ask list and the output rule (given again on every startup, clear, compact and resume; the banto
    // sees them in inbox)
    if env.banto("ROLE") != Some(Role::Banto.kind().as_str()) {
        let cfg = Config::load(env);
        notes.push(cfg.ask_block_for(env.banto("ROLE")).trim_end().to_string());
        // the output rule (config [output]; the guides only say "follow this")
        if let Some(r) = cfg.output_rule(env) {
            notes.push(format!("Output rule ({BIN} config [output]): {r}"));
        }
        // the user-facing language ([output] user_lang; always, whatever narration is; a warning line first when its form is
        // wrong)
        notes.push(format!(
            "{}{}",
            cfg.user_lang_warning(env),
            cfg.user_lang_rule(env)
        ));
    }
    if notes.is_empty() {
        return HookOut::silent();
    }
    HookOut::json(&json!({
        "hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": notes.join("\n"),
        }
    }))
}

/// Where outside tools (ps) are looked for first, in this order, then PATH. Not a config key (no way to swap the tools'
/// place by config).
const TOOL_DIRS: &[&str] = &["/bin", "/usr/bin"];

/// Where the outside tool `name` is: `/bin/<name>`, `/usr/bin/<name>`, then `<name>` on PATH (absolute entries only). None
/// when none has it (the caller treats it as "no tool", and doctor shows NG).
pub(crate) fn tool_path(name: &str) -> Option<PathBuf> {
    let cands: Vec<PathBuf> = TOOL_DIRS.iter().map(|d| Path::new(d).join(name)).collect();
    find_tool(name, &cands, std::env::var_os("PATH").as_deref())
}

/// The body of [`tool_path`] (gets the candidates and PATH as arguments).
fn find_tool(name: &str, cands: &[PathBuf], path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let on_path = path
        .into_iter()
        .flat_map(std::env::split_paths)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name));
    cands
        .iter()
        .cloned()
        .chain(on_path)
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

/// The Command that starts the outside tool `name` (None when not found).
pub(crate) fn tool(name: &str) -> Option<Command> {
    tool_path(name).map(Command::new)
}

/// The "outside tools" line of doctor: NG without ps (roles cannot be told apart and the approval gate does not work).
pub fn doctor_tools(ng: &mut Vec<String>) {
    if tool_path("ps").is_none() {
        ng.push(
            "ps is not in /bin, /usr/bin or PATH. Roles cannot be told apart, so the approval gate (stopping merges into main, [[guard]]) does not work (fix: install ps, for example with procps, and put it in /bin, /usr/bin or PATH)"
                .into(),
        );
    }
}

/// The pid of the claude that called the hook: up from the parent, the first process that is not a shell. Tests can
/// replace it with `BANTO_DEV_CLAUDE_PID`, only with `BANTO_DEV=1`.
pub fn claude_pid(env: &Env) -> Option<u32> {
    if env.dev_enabled()
        && let Some(p) = env.banto("DEV_CLAUDE_PID").and_then(|v| v.parse().ok())
    {
        return Some(p);
    }
    let mut pid = std::os::unix::process::parent_id();
    for _ in 0..8 {
        let o = tool("ps")?
            .args(["-o", "ppid=,comm=", "-p", &pid.to_string()])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let line = String::from_utf8_lossy(&o.stdout).trim().to_string();
        let (ppid, comm) = line.split_once(char::is_whitespace)?;
        let comm = comm.trim();
        let base = Path::new(comm)
            .file_name()
            .map(|n| n.to_string_lossy().trim_start_matches('-').to_string())
            .unwrap_or_default();
        if !crate::shell::NAMES.contains(&base.as_str()) {
            return Some(pid);
        }
        pid = ppid.trim().parse().ok()?;
    }
    None
}

/// Whether `~/.claude/banto/bin/bnt`, which the guides call, is the real bnt (name, bin and the schema major of
/// `version --json`).
pub fn identity_problem(env: &Env) -> Option<String> {
    let link: PathBuf = env.home().ok()?.join(names::BIN_LINK_REL);
    let shown = format!("~/{}", names::BIN_LINK_REL);
    let stop = "Stop the bnt steps and tell the banto (a worker tells the lead)";
    let Ok(real) = fs::canonicalize(&link) else {
        return Some(format!("Note: {shown} does not exist. {stop}"));
    };
    let me = std::env::current_exe().and_then(fs::canonicalize).ok();
    if me.as_ref() == Some(&real) {
        return None;
    }
    let said = hc::call(&link, &["version", "--json"], Duration::from_secs(1))
        .ok()
        .filter(|c| c.code == Some(0))
        .and_then(|c| c.json());
    let Some(v) = said else {
        return Some(format!(
            "Note: cannot read version --json of {shown} ({}). {stop}",
            real.display()
        ));
    };
    let name = v.get("name").and_then(Value::as_str).unwrap_or("");
    let bin = v.get("bin").and_then(Value::as_str).unwrap_or("");
    let major = v
        .get("schema")
        .and_then(Value::as_str)
        .and_then(ledger::parse_version)
        .map(|(m, _)| m);
    if name != names::CRATE || bin != names::BIN {
        return Some(format!(
            "Note: {shown} ({}) is not the real {BIN} (name={name:?} bin={bin:?}; the real one is name={:?} bin={:?}). {stop}",
            real.display(),
            names::CRATE,
            names::BIN
        ));
    }
    if major != Some(ledger::SCHEMA_MAJOR) {
        return Some(format!(
            "Note: the ledger version {1:?} of {shown} ({0}) does not match the hook's version {2}. {stop}",
            real.display(),
            v.get("schema"),
            ledger::schema_version()
        ));
    }
    None
}

/// How long to wait for the child that gives the version (`version --json`); session-start must stay light, so no answer
/// means quiet.
pub const VERSION_ASK_MS: u64 = 1000;

/// The first `BIN` found on PATH.
pub fn first_on_path(env: &Env) -> Option<PathBuf> {
    let path = env.get("PATH")?;
    std::env::split_paths(path)
        .map(|d| d.join(BIN))
        .find(|p| p.is_file())
}

/// The first bnt on PATH compared with the other side (production `~/BIN_LINK_REL`, else itself).
pub enum PathBanto {
    /// not on PATH
    Missing,
    /// the same file as the other side (no child)
    SameFile { path: PathBuf, against: String },
    /// other files, but the same `version --json`
    SameVersion { path: PathBuf, against: String },
    /// `version --json` differs
    Differs {
        path: PathBuf,
        against: String,
        path_ver: String,
        against_ver: String,
    },
    /// the version of one side cannot be read
    Unknown { path: PathBuf, against: String },
}

/// Asks `version --json` (no child for itself).
fn version_of(real: &Path, me: Option<&PathBuf>) -> Option<Value> {
    if me.map(PathBuf::as_path) == Some(real) {
        return Some(crate::version_json());
    }
    hc::call(
        real,
        &["version", "--json"],
        Duration::from_millis(VERSION_ASK_MS),
    )
    .ok()
    .filter(|c| c.code == Some(0))
    .and_then(|c| c.json())
}

/// How a version is shown (`<version>+<git>`; the JSON as it is otherwise).
fn version_label(v: &Value) -> String {
    match (
        v.get("version").and_then(Value::as_str),
        v.get("git").and_then(Value::as_str),
    ) {
        (Some(ver), Some(git)) => format!("{ver}+{git}"),
        _ => v.to_string(),
    }
}

/// Compares the first bnt on PATH with production (else with itself). No child for the same file.
pub fn path_banto(env: &Env) -> PathBanto {
    let Some(path) = first_on_path(env) else {
        return PathBanto::Missing;
    };
    let me = std::env::current_exe().and_then(fs::canonicalize).ok();
    let prod = env
        .home()
        .ok()
        .and_then(|h| fs::canonicalize(h.join(names::BIN_LINK_REL)).ok());
    let (against, against_real) = match (prod, &me) {
        (Some(p), _) => (format!("production ~/{}", names::BIN_LINK_REL), p),
        (None, Some(m)) => ("this bnt".to_string(), m.clone()),
        (None, None) => {
            return PathBanto::Unknown {
                path,
                against: "this bnt".into(),
            };
        }
    };
    let Ok(real) = fs::canonicalize(&path) else {
        return PathBanto::Unknown { path, against };
    };
    if real == against_real {
        return PathBanto::SameFile { path, against };
    }
    let (Some(pv), Some(av)) = (
        version_of(&real, me.as_ref()),
        version_of(&against_real, me.as_ref()),
    ) else {
        return PathBanto::Unknown { path, against };
    };
    if pv == av {
        return PathBanto::SameVersion { path, against };
    }
    PathBanto::Differs {
        path,
        against,
        path_ver: version_label(&pv),
        against_ver: version_label(&av),
    }
}

/// The one-line warning about the version mismatch (the same text in doctor and session-start).
pub fn path_version_warning(
    path: &Path,
    against: &str,
    path_ver: &str,
    against_ver: &str,
) -> String {
    format!(
        "Warning: the first {BIN} on PATH, {} (version {path_ver}), differs in version from {against} (version {against_ver}). Run {BIN} by hand with the absolute path ~/{}",
        path.display(),
        names::BIN_LINK_REL
    )
}

// ---- pre-tool -----------------------------------------------------------------------------

/// PreToolUse: denies the forbidden operations of workers' and reviewers' claudes, and a lead's `bnt wait … &`, merges
/// into main and publishing that do not go through bnt; for the banto the latter become ask (src/pretool.rs). When it
/// cannot decide, it lets it through (a failure becomes an incident at the entry and exit 0).
fn pre_tool(env: &Env, input: &Value) -> Res<HookOut> {
    // A tool is about to run: the turn goes on (best-effort; a failure does not stop the tool)
    if let Some(bind) = env.banto("BIND") {
        let _ = turn_goes_on(env, bind);
        hcstatus::turn_on(env);
    }
    Ok(match crate::pretool::decide(env, input)? {
        Some(v) => HookOut::json(&v),
        None => HookOut::silent(),
    })
}

/// The meta key of the last Stop that ended the turn of the terminal bound by `bind` ([`names::TURN_END_META`])
pub fn turn_end_key(bind: &str) -> String {
    format!("{}:{bind}", names::TURN_END_META)
}

/// Remove the turn-end mark of `bind` (PreToolUse, SessionStart: the turn goes on)
pub fn clear_turn_end(tx: &Connection, bind: &str) -> Res<()> {
    ledger::meta_del(tx, &turn_end_key(bind))?;
    Ok(())
}

/// PreToolUse: remove the turn-end mark if there is one (read first; write only after a Stop, so most tool calls
/// do not write). The ledger lock waits at most [`STOP_BUSY_MS`]
fn turn_goes_on(env: &Env, bind: &str) -> Res<()> {
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(());
    };
    l.conn
        .busy_timeout(Duration::from_millis(STOP_BUSY_MS))
        .map_err(Fail::from)?;
    let key = turn_end_key(bind);
    let marked = l.read(|tx| ledger::meta_get(tx, &key))?.is_some();
    if marked {
        l.write_quiet(|tx| clear_turn_end(tx, bind))?;
    }
    Ok(())
}

/// A Stop that did not block: the turn ended now. A claude that does not report its status to Herdr gets idle
/// written (any role), and a worker or reviewer gets the turn-end mark (best-effort)
fn turn_ended(env: &Env, l: &mut Ledger, role: &Role, bind: &str) {
    hcstatus::turn_end(env, l, bind);
    mark_turn_end(l, role, bind);
}

/// A worker's or reviewer's Stop that did not block: the turn ended now (best-effort)
fn mark_turn_end(l: &mut Ledger, role: &Role, bind: &str) {
    if !matches!(role, Role::Worker(_) | Role::Reviewer(_)) {
        return;
    }
    let _ = l.write_quiet(|tx| {
        ledger::meta_put(tx, &turn_end_key(bind), &timefmt::now_ms().to_string())
    });
}

// ---- stop ---------------------------------------------------------------------------------

pub(crate) fn stop_key(bind: &str) -> String {
    format!("hook_stop_last:{bind}")
}

/// Stop (synchronous, within 100 ms): blocks on unread messages to itself, and redelivers the undelivered to-lead and
/// to-worker messages it sent (handed to a child process, no wait). hc is not called. A worker or reviewer without unread
/// messages that owes a report gets [`unreported`] (one block per span).
fn stop(env: &Env, input: &Value) -> Res<HookOut> {
    // The ledger decides whether this is the banto (`context::is_banto_stop`), not the absence of BANTO_ROLE: then
    // measure the context and ask for a handoff memo (src/handoff.rs), have the approval line written
    // (src/apprnotice.rs), and name unrelayed asks (src/askrelay.rs), in one block
    if stop_is_banto(env, input) {
        return banto_stop(env, input);
    }
    let Some(bind) = env.banto("BIND") else {
        return Ok(HookOut::silent());
    };
    let env = match input_str(input, "session_id") {
        Some(sid) => env.with(SESSION_ID_VAR, sid),
        None => env.clone(),
    };
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(HookOut::silent());
    };
    l.conn
        .busy_timeout(Duration::from_millis(STOP_BUSY_MS))
        .map_err(Fail::from)?;
    // nothing when the context is not decided or not bound (a child claude)
    let Ok(ctx) = l.read(|tx| context::resolve(tx, &env)) else {
        return Ok(HookOut::silent());
    };
    let (Some(role), Some(job), Binding::Bound) = (&ctx.role, &ctx.job, &ctx.binding) else {
        return Ok(HookOut::silent());
    };
    let addr = role.addr();
    let active = input
        .get("stop_hook_active")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (unread, pending, last) = l.read(|tx| {
        let unread = id_kinds(
            tx,
            &format!(
                "SELECT m.id, m.kind FROM messages m WHERE m.recipient=?1 AND m.job=?2 AND {} ORDER BY m.id",
                message::UNREAD_WHERE
            ),
            &addr,
            job,
        )?;
        // The same "undelivered" as the watcher and `bnt status` (`deliver::UNDELIVERED_WHERE`)
        let pending: Vec<i64> = deliver::undelivered(tx, Some(&addr), Some(job))?
            .into_iter()
            .map(|p| p.id)
            .collect();
        let last: i64 = ledger::meta_get(tx, &stop_key(bind))
            .ok()
            .flatten()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        Ok((unread, pending, last))
    })?;
    if !pending.is_empty() {
        // return the block even when this fails (the watcher and the next Stop redeliver too)
        let _ = deliver::spawn_redeliver(&env, &pending, 0);
    }
    if unread.is_empty() {
        // a worker or reviewer without unread messages that owes a report is reminded once per span.
        // A block keeps the turn going; only a Stop that does not block ends it
        return Ok(match unreported(&mut l, role, job, bind) {
            Some(reason) => HookOut::json(&json!({
                "decision": "block",
                "reason": reason,
            })),
            None => {
                turn_ended(&env, &mut l, role, bind);
                HookOut::silent()
            }
        });
    }
    let max = unread.last().map(|(i, _)| *i).unwrap_or(0);
    // in a continuation turn (stop_hook_active), only for unread messages newer than those given in the earlier block
    if active && max <= last {
        turn_ended(&env, &mut l, role, bind);
        return Ok(HookOut::silent());
    }
    // the largest ID given is best-effort (the block is given even when the lock is held and it cannot be written; then the
    // continuation turn just gives the same unread messages again)
    let _ = l.write_quiet(|tx| ledger::meta_put(tx, &stop_key(bind), &max.to_string()));
    Ok(HookOut::json(&json!({
        "decision": "block",
        "reason": block_reason(&unread),
    })))
}

/// Is this Stop the banto's ([`context::is_banto_stop`] on the ledger)? No session ID or no ledger: no
fn stop_is_banto(env: &Env, input: &Value) -> bool {
    let Some(sid) = input_str(input, "session_id").filter(|s| !s.is_empty()) else {
        return false;
    };
    let Ok(root) = env.state_root() else {
        return false;
    };
    let Ok(Some(mut l)) = Ledger::open_existing(&root) else {
        return false;
    };
    l.space_guard = false;
    if l.conn
        .busy_timeout(Duration::from_millis(STOP_BUSY_MS))
        .is_err()
    {
        return false;
    }
    l.read(|tx| context::is_banto_stop(tx, sid))
        .unwrap_or(false)
}

/// The banto's Stop: the context break (handoff), the approval notice (apprnotice) and asks whose answer was not passed on
/// (askrelay). When one fails, the other's block is still given. It returns the failure only when none blocks (the entry
/// turns it into an incident and exit 0).
fn banto_stop(env: &Env, input: &Value) -> Res<HookOut> {
    // the old banto that was taken over gets only the notice, once (the other reminders do not come, since its registration
    // is gone)
    if let Some(text) = taken_notice(env, input) {
        return Ok(HookOut::json(&json!({"decision": "block", "reason": text})));
    }
    let mut reasons = Vec::new();
    let mut err = None;
    for r in [
        crate::handoff::stop(env, input, STOP_BUSY_MS),
        crate::apprnotice::stop(env, input, STOP_BUSY_MS),
        crate::askrelay::stop(env, input, STOP_BUSY_MS),
    ] {
        match r {
            Ok(Some(s)) => reasons.push(s),
            Ok(None) => {}
            Err(e) => err = err.or(Some(e)),
        }
    }
    if reasons.is_empty() {
        return match err {
            Some(e) => Err(e),
            None => Ok(HookOut::silent()),
        };
    }
    Ok(HookOut::json(
        &json!({"decision": "block", "reason": reasons.join("\n\n")}),
    ))
}

/// The mark of the span that owes a report (a meta key; the value is the mark of the reminded span, `message:<ID>` or
/// `event:<seq>`; [`workers::report_due`]). Kept per binding (a worker restarted with bnt worker starts a new span).
pub(crate) fn report_key(bind: &str) -> String {
    format!("hook_stop_report:{bind}")
}

/// When a worker or reviewer stops while it owes a report ([`workers::report_due`]), returns the block reason only the
/// first time in the span. Later times do nothing: it often ends the turn to wait for background work such as VERIFY,
/// and telling the lead would be a false alarm; a worker that stays stopped without reporting is picked up by the lead's
/// wait and next. The check and the mark are one write; when the ledger lock is held (past [`STOP_BUSY_MS`]) it does not
/// block (blocking without the mark would remind every time).
fn unreported(l: &mut Ledger, role: &Role, job: &str, bind: &str) -> Option<String> {
    let (who, task) = match role {
        Role::Worker(t) => ("worker", t.as_str()),
        Role::Reviewer(t) => ("reviewer", t.as_str()),
        _ => return None,
    };
    let key = report_key(bind);
    l.write_quiet(|tx| {
        let Some(mark) = workers::report_due(tx, job, role)? else {
            return Ok(None);
        };
        let done = ledger::meta_get(tx, &key)?;
        if done.as_deref() == Some(mark.as_str()) {
            return Ok(None);
        }
        ledger::meta_put(tx, &key, &mark)?;
        Ok(Some(unreported_reason(who, task)))
    })
    .ok()
    .flatten()
}

/// The reason returned on the first Stop in the span of a worker or reviewer that has not reported.
pub fn unreported_reason(who: &str, task: &str) -> String {
    format!(
        "{BIN} report has not been run yet ({who} {task}). If you are done, write the report file and run {BIN} report; \
         if you cannot go on, write STATUS: BLOCKED (the question and the recommended option) or STATUS: NEEDS_CONTEXT in the report and run {BIN} report. \
         If you are only waiting for background work (such as VERIFY), you may end the turn as it is (this reminder does not come again)"
    )
}

fn id_kinds(
    conn: &rusqlite::Connection,
    sql: &str,
    a: &str,
    b: &str,
) -> Res<Vec<(i64, message::MessageKind)>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params![a, b], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Gathers the unread messages into one block (inbox gives the content 20KB at a time).
pub fn block_reason(unread: &[(i64, crate::message::MessageKind)]) -> String {
    let mut list: Vec<String> = unread
        .iter()
        .take(REASON_LIST_MAX)
        .map(|(id, k)| format!("{k} {id}"))
        .collect();
    if unread.len() > REASON_LIST_MAX {
        list.push(format!("{} more", unread.len() - REASON_LIST_MAX));
    }
    format!(
        "{BIN} new message: {} unread ({}). Read it with {BIN} inbox, then go on (repeat while the line \"(N left for the next {BIN} inbox)\" appears)",
        unread.len(),
        list.join(", ")
    )
}

fn redeliver(env: &Env, rest: &[String]) -> Res<HookOut> {
    let mut delay = 0u64;
    let mut ids = Vec::new();
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        if a == "--delay-ms" {
            delay = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        } else if let Ok(id) = a.parse::<i64>() {
            ids.push(id);
        }
    }
    let res = deliver::run_redeliver(env, &ids, delay);
    // written after the ledger record (the commit), also on failure (so tests can wait for the end)
    deliver::trace_redeliver(env, &format!("done {}", std::process::id()));
    res?;
    Ok(HookOut::silent())
}

// ---- watch --------------------------------------------------------------------------------

fn env_ms(env: &Env, suffix: &str, default: u64) -> u64 {
    env.banto(suffix)
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// The watcher (banto only; registered as async and asyncRewake on Stop and SessionStart).
///
/// - It runs only when the banto's terminal in the ledger equals HC_TERMINAL_ID (exit 0 without a register)
/// - When there are unread messages to the banto, it wakes it with exit 2 (once per message; `message::banto_wakers`,
///   `message::mark_banto_woken`)
/// - The lock `locks/watch` (its first line is only the pid). An old watcher is stopped with SIGTERM and the lock taken
///   again
/// - hc events only trigger it. It reads the ledger again at start, on reconnect (missed too), when the heartbeat stops,
///   and when the ledger changes (data_version): level-triggered. Also every [`WATCH_TICK_MS`] with no trigger (the ask
///   rewake and the free-slot wake)
/// - It opens only the state root
/// - The registered banto is an SDK conversation (`ask::banto_is_sdk`): exit 0 at once (for an SDK banto, the host's
///   tick, `bnt sdk tick`, carries the time-based wakes)
fn watch(env: &Env, input: &Value) -> Res<HookOut> {
    let Some(me) = env.get(HC_TERMINAL_VAR) else {
        return Ok(HookOut::silent());
    };
    let Some(sid) = input_str(input, "session_id") else {
        return Ok(HookOut::silent());
    };
    let root = env.state_root()?;
    let Some(mut l) = Ledger::open_existing(&root)? else {
        return Ok(HookOut::silent());
    };
    // An SDK banto (the ledger's convs, `ask::banto_is_sdk`; not BANTO_SURFACE) gets its message through the socket
    // ([`crate::sdk::after_idle`]) and its time-based wakes from `bnt sdk tick`, so no watcher runs for it
    if l.read(|tx| crate::ask::banto_is_sdk(tx))? {
        return Ok(HookOut::silent());
    }
    if l.read(|tx| context::banto_term(tx))?.as_deref() != Some(me) {
        return Ok(HookOut::silent());
    }
    // only the banto's claude (a child claude in the same terminal inherits HC_TERMINAL_ID, so the terminal alone does not
    // tell). The claude pid remembered at register must equal the pid of the claude that called the hook (when it cannot be
    // read, the watcher does not run)
    let pid = claude_pid(env);
    let fpid = l.read(|tx| context::banto_pid(tx))?;
    if fpid.is_none() || pid != fpid {
        // when the remembered claude has ended (the banto restarted claude), there is no watcher until register runs again;
        // keep a note so that it can be noticed later. When the remembered claude lives, this is a child claude, so keep nothing
        if let Some(f) = fpid
            && !crate::sys::pid_alive(i64::from(f))
        {
            note_mismatch(&mut l, "registered-claude-gone", None, None);
        }
        return Ok(HookOut::silent());
    }
    // the session_id is matched too; update it only when clear or resume (of the banto's own claude) changed it
    let source = input_str(input, "source");
    let event = input_str(input, "hook_event_name");
    let known = l.read(|tx| context::banto_session(tx))?;
    if known.as_deref() != Some(sid) {
        let rebind = event == Some("SessionStart") && matches!(source, Some("clear" | "resume"));
        if !rebind || known.is_none() {
            // the banto's claude, but it disagrees with the ledger: end quietly, but keep a note so that it can be noticed (status
            // shows it)
            note_mismatch(&mut l, "session-mismatch", event, source);
            return Ok(HookOut::silent());
        }
        l.write_quiet(|tx| context::rebind_banto_session(tx, me, sid))?;
    }
    if event == Some("Stop") {
        // the turn already ran (the user sent first): the wake for waking up again is not needed, remove it quietly
        let _ = l.write_quiet(|tx| ledger::meta_del_if(tx, names::BANTO_KICK_META, sid));
    }
    let Some(lock) = take_watch_lock(&root)? else {
        return Ok(HookOut::silent());
    };
    let _ = l.write_quiet(|tx| {
        message::event(
            tx,
            None,
            "hook:watch",
            "note",
            &json!({"op": "watch-start", "pid": std::process::id()}),
        )?;
        Ok(())
    });
    let settle = Duration::from_millis(env_ms(env, "WATCH_SETTLE_MS", WATCH_SETTLE_MS));
    let poll = Duration::from_millis(env_ms(env, "WATCH_POLL_MS", WATCH_POLL_MS));
    let max = Duration::from_millis(env_ms(env, "WATCH_MAX_MS", WATCH_MAX_MS));
    let tick = Duration::from_millis(tick_ms(env));
    let minute = deliver::minute_ms(env);
    let hc_path = hc::check(&mut l, env).ok().map(|i| i.path);
    let mut w = Watch {
        l,
        env: env.clone(),
        me: me.to_string(),
        session: sid.to_string(),
        events: None,
        reconnect_at: Instant::now(),
        known: HashSet::new(),
        minute_ms: minute,
        spawned: HashMap::new(),
        idle_terms: HashSet::new(),
        root: root.clone(),
        hc_path: hc_path.clone(),
    };
    let out = w.run(hc_path.as_deref(), settle, poll, max, tick);
    w.stop_events();
    release_watch_lock(lock);
    out
}

/// Keeps in events that the watcher disagreed with the banto's ledger and ended quietly (`bnt status` reads it).
fn note_mismatch(l: &mut Ledger, why: &str, event: Option<&str>, source: Option<&str>) {
    let _ = l.write_quiet(|tx| {
        message::event(
            tx,
            None,
            "hook:watch",
            "note",
            &json!({"op": "watch-mismatch", "why": why, "event": event, "source": source}),
        )?;
        Ok(())
    });
}

/// A pid that may get a signal (None for 0 and for values that would become negative, which address process groups).
fn signal_pid(pid: u32) -> Option<libc::pid_t> {
    libc::pid_t::try_from(pid).ok().filter(|p| *p > 0)
}

pub(crate) struct Events {
    pub(crate) child: Child,
    pub(crate) rx: Receiver<String>,
    pub(crate) last: Instant,
}

struct Watch {
    l: Ledger,
    /// the environment passed to the redelivery child process
    env: Env,
    me: String,
    /// the banto's session_id (when the ledger value changes, end quietly)
    session: String,
    events: Option<Events>,
    reconnect_at: Instant,
    /// the names in terms (where the status is copied to)
    known: HashSet<String>,
    /// the watcher's "minute" (ms; the unit of the redelivery intervals and of "undelivered 30 minutes")
    minute_ms: i64,
    /// when a redelivery was handed to a child process and how many attempts there were then (message ID → (ms, count)). It
    /// is not handed again until the child records an attempt (the ledger's attempt count grows); after that the ledger's
    /// attempts alone decide the next one
    spawned: HashMap<i64, (i64, i64)>,
    /// terminals that became idle or done (not working) by hc events (with undelivered messages they are redelivered at once)
    idle_terms: HashSet<String>,
    /// the state root (for the free space)
    root: PathBuf,
    /// hc (before waking for a free slot, the concurrency is checked the same way as start; without hc, no wake)
    hc_path: Option<PathBuf>,
}

/// The unread messages to the banto, and those among them that trigger a wake (`message::banto_wakers`).
struct Eligible {
    /// all unread messages (ID, kind); the wake text counts them (bundled info rides along)
    unread: Vec<(i64, message::MessageKind)>,
    /// the IDs of the messages among them that trigger a wake and are not delivered yet, with the reason
    /// (`message::wakes_banto`)
    wakers: Vec<(i64, &'static str)>,
}

/// Why the watcher wakes.
struct WakeWhy {
    /// None when no message triggers a wake (all of them were delivered)
    unread: Option<Eligible>,
    /// The stale notice due (`deliver::stale_wake`; undelivered past 30 min or terminal gone past 5 min, not yet woken)
    stale: Option<deliver::StaleWake>,
    /// a lead slot is free and the queue has an item that can start (the ledger's view; hc checks it before the wake)
    queue: Option<queue::WakeCand>,
    /// Answered asks not relayed and due for a rewake (`askrelay::rewake`). Counted again and marked in one
    /// write just before the wake
    rewake: bool,
    /// the mark for waking up again after /clear (meta [`names::BANTO_KICK_META`]) holds this conversation's session_id
    kick: bool,
}

impl WakeWhy {
    fn any(&self) -> bool {
        self.unread.is_some()
            || self.stale.is_some()
            || self.queue.is_some()
            || self.rewake
            || self.kick
    }
}

impl Watch {
    fn run(
        &mut self,
        hc_path: Option<&Path>,
        settle: Duration,
        poll: Duration,
        max: Duration,
        tick: Duration,
    ) -> Res<HookOut> {
        let start = Instant::now();
        let mut version: Option<i64> = None;
        let mut need = true; // read at start
        // The clock of the timed re-read. Other reads do not reset it, so a busy ledger cannot starve it
        let mut last_tick = Instant::now();
        let mut timed = false;
        loop {
            if start.elapsed() >= max {
                return Ok(HookOut::wake(format!(
                    "{BIN} watcher restart: end the turn without doing anything (ending it restarts the watcher)"
                )));
            }
            // redelivery (the due ones and those whose recipient became idle) and "undelivered 30 minutes" happen by time, so look
            // every time; hand off the redeliveries before waking and ending
            if self.redeliver_due().unwrap_or(false) {
                need = true;
            }
            // The timed re-read: time-based wakes do not come with a trigger
            if last_tick.elapsed() >= tick {
                last_tick = Instant::now();
                need = true;
                timed = true;
            }
            if need {
                need = false;
                // when the banto's registration moved to another terminal, end quietly
                if self.l.read(|tx| context::banto_term(tx))?.as_deref() != Some(&self.me)
                    || self.l.read(|tx| context::banto_session(tx))?.as_deref()
                        != Some(&self.session)
                {
                    return Ok(HookOut::silent());
                }
                let on_tick = std::mem::take(&mut timed);
                if let Some(out) = self.check(settle, on_tick)? {
                    return Ok(out);
                }
            }
            if self.events.is_none()
                && let Some(p) = hc_path
                && Instant::now() >= self.reconnect_at
            {
                self.events = spawn_events(p);
                self.reconnect_at = Instant::now() + RECONNECT_WAIT;
            }
            match self.events.as_mut() {
                Some(ev) => match ev.rx.recv_timeout(poll) {
                    Ok(line) => {
                        ev.last = Instant::now();
                        if self.on_line(&line) {
                            need = true;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        self.stop_events();
                        need = true;
                    }
                },
                None => std::thread::sleep(poll),
            }
            if self
                .events
                .as_ref()
                .is_some_and(|e| e.last.elapsed() > HEARTBEAT_GAP)
            {
                // the heartbeat stopped: take it as a disconnect, reconnect and read the ledger again
                self.stop_events();
                self.reconnect_at = Instant::now();
                need = true;
            }
            let v: Option<i64> = self
                .l
                .conn
                .query_row("PRAGMA data_version", [], |r| r.get(0))
                .ok();
            if v != version {
                version = v;
                need = true;
            }
        }
    }

    /// Hands to a child process (`bnt hook redeliver`) the undelivered to-lead and to-worker messages that are due (1, 2, 5,
    /// 10, 20 minutes after the last attempt) or whose recipient became idle. When the recipient waits for a permission, the
    /// child only records and does not send. True (wake) when an undelivered message is past 30 minutes and not woken for
    /// yet.
    fn redeliver_due(&mut self) -> Res<bool> {
        let now = timefmt::now_ms();
        let minute = self.minute_ms;
        let pending = self.l.read(|tx| deliver::watched_undelivered(tx))?;
        let idle = std::mem::take(&mut self.idle_terms);
        let mut due: Vec<i64> = Vec::new();
        for p in &pending {
            // handing to a child counts as an attempt (not handed again until the child records); once the child recorded, the
            // ledger's attempts decide (keeping the hand-off time could be read as later than the record time and stretch the
            // interval)
            if self
                .spawned
                .get(&p.id)
                .is_some_and(|(_, n)| p.attempts > *n)
            {
                self.spawned.remove(&p.id);
            }
            let spawned = self.spawned.get(&p.id).map(|(t, _)| *t);
            let scheduled = deliver::next_due(
                &deliver::Pending {
                    last_at: p.last_at.max(spawned),
                    attempts: p.attempts + i64::from(spawned.is_some()),
                    ..p.clone()
                },
                minute,
            ) <= now;
            let woke = !idle.is_empty()
                && spawned.is_none_or(|t| now - t >= minute)
                && self
                    .l
                    .read(|tx| deliver::target_term(tx, &p.job, &p.recipient))?
                    .is_some_and(|(t, _)| idle.contains(&t));
            if scheduled || woke {
                due.push(p.id);
            }
        }
        self.spawned
            .retain(|id, _| pending.iter().any(|p| p.id == *id));
        if !due.is_empty() {
            deliver::spawn_redeliver(&self.env, &due, 0)?;
            for id in &due {
                let n = pending
                    .iter()
                    .find(|p| p.id == *id)
                    .map_or(0, |p| p.attempts);
                self.spawned.insert(*id, (now, n));
            }
        }
        Ok(!self
            .l
            .read(|tx| deliver::stale_due(tx, now, minute))?
            .is_empty())
    }

    fn stop_events(&mut self) {
        if let Some(mut e) = self.events.take() {
            let _ = e.child.kill();
            let _ = e.child.wait();
        }
    }

    /// One line of hc events. True when it should trigger a reread of the ledger (false for the heartbeat).
    fn on_line(&mut self, line: &str) -> bool {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return true;
        };
        let mut terms: Vec<Value> = Vec::new();
        match v.get("method").and_then(Value::as_str) {
            Some("heartbeat") => return false,
            Some("event") => {
                let p = v.get("params").cloned().unwrap_or(Value::Null);
                let kind = p.get("type").and_then(Value::as_str).unwrap_or("");
                let mut data = p.get("data").cloned().unwrap_or(Value::Null);
                if let (Some(obj), Some(t)) = (data.as_object_mut(), p.get("terminal")) {
                    obj.entry("address").or_insert(t.clone());
                }
                if kind == "removed" {
                    data["state"] = json!("finished");
                }
                if kind == "removed" || data.get("status").is_some() || data.get("state").is_some()
                {
                    terms.push(data);
                }
            }
            // missed carries a new snapshot in params (reread even when its shape differs)
            Some(_) => {
                if let Some(ts) = v
                    .get("params")
                    .and_then(|p| p.get("terminals"))
                    .and_then(Value::as_array)
                {
                    terms.extend(ts.iter().cloned());
                }
            }
            // the first line is a snapshot
            None => {
                if let Some(ts) = v.get("terminals").and_then(Value::as_array) {
                    terms.extend(ts.iter().cloned());
                }
            }
        }
        let _ = self.mirror(&terms);
        true
    }

    /// Copies terminal states into terms.status (only for terminals in the ledger).
    fn mirror(&mut self, terms: &[Value]) -> Res<()> {
        let mut writes: Vec<(String, Peer)> = Vec::new();
        for t in terms {
            let peer = hc::peer_of_terminal(t);
            for key in ["name", "address"] {
                if let Some(n) = t.get(key).and_then(Value::as_str)
                    && self.known.contains(n)
                {
                    writes.push((n.to_string(), peer));
                }
            }
        }
        if writes.is_empty() {
            return Ok(());
        }
        let changed = self.l.write_quiet(|tx| {
            let mut changed = Vec::new();
            for (n, p) in &writes {
                if deliver::store_status(tx, n, *p)? {
                    changed.push((n.clone(), *p));
                }
            }
            Ok(changed)
        })?;
        for (n, p) in changed {
            // a Claude that ended its turn is done in hc (Peer::Done); like idle and terminals without status, redeliver at once
            if p.takes_send() {
                self.idle_terms.insert(n);
            }
        }
        Ok(())
    }

    /// Counts the unread messages to the banto. Some when it wakes (it waits only for settle, then counts again).
    /// `timed`: this is the timed re-read (only it gives the ask rewake)
    fn check(&mut self, settle: Duration, timed: bool) -> Res<Option<HookOut>> {
        self.known = self.l.read(|tx| {
            let mut stmt = tx.prepare("SELECT name FROM terms")?;
            let names = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<HashSet<_>>>()?;
            Ok(names)
        })?;
        if !self.why(timed)?.any() {
            return Ok(None);
        }
        std::thread::sleep(settle);
        let why = self.why(timed)?;
        if !why.any() {
            return Ok(None);
        }
        let mut lines = Vec::new();
        // the count per wake reason (events op=wake, for measuring)
        let mut reasons = serde_json::Map::new();
        let mut count = |k: &str, n: usize| {
            if n > 0 {
                let v = reasons.get(k).and_then(Value::as_u64).unwrap_or(0);
                reasons.insert(k.to_string(), json!(v + n as u64));
            }
        };
        if let Some(Eligible { unread, wakers }) = &why.unread {
            // The wakers are marked delivered (`sent`), the same mark a Posted SDK input leaves: one message wakes the
            // banto once (bundled infos ride along and are not marked).
            let ids: Vec<i64> = wakers.iter().map(|(id, _)| *id).collect();
            self.l
                .write_quiet(|tx| message::mark_banto_woken(tx, &ids))?;
            for (_, why) in wakers {
                count(why, 1);
            }
            count(
                "bundled",
                unread
                    .iter()
                    .filter(|(id, _)| !wakers.iter().any(|(w, _)| w == id))
                    .count(),
            );
            lines.push(wake_reason(unread));
        }
        if let Some(st) = &why.stale {
            // The shared mark (`deliver::mark_stale_woken`), written just before exit 2
            let ids: Vec<i64> = st.message.iter().map(|p| p.id).collect();
            self.l
                .write_quiet(|tx| deliver::mark_stale_woken(tx, &ids))?;
            lines.extend(st.lines.iter().cloned());
            count("stale", st.message.len());
        }
        // One time-based wake at a time, the same order as `bnt sdk tick`: the rewake for an answer the user
        // is waiting on first; the free-slot wake waits for the next read
        let rewoken = why.rewake
            && self.ask_rewake().is_some_and(|t| {
                lines.push(t);
                count("rewake", 1);
                true
            });
        if !rewoken
            && let Some(c) = &why.queue
            && let Some(line) = self.queue_wake(c)
        {
            lines.push(line);
            count("queue", 1);
        }
        // the wake-up mark is used just before exit 2 (only the one that removed it wakes; with 0 rows, kick does not wake)
        if why.kick && self.take_kick() {
            lines.insert(0, kick_reason());
            count("kick", 1);
        }
        if lines.is_empty() {
            return Ok(None);
        }
        let _ = self.l.write_quiet(|tx| {
            message::event(
                tx,
                None,
                "hook:watch",
                "note",
                &json!({"op": OP_WATCH_WAKE, "reasons": reasons}),
            )?;
            Ok(())
        });
        Ok(Some(HookOut::wake(lines.join("\n"))))
    }

    /// The wake for a free slot: the free slot is checked the same way as start (hc's live lead terminals too). The pair is
    /// remembered only when it wakes. When hc does not answer or the live lead terminals fill the slots, it neither wakes nor
    /// remembers (right after a job is done its lead's terminal is still live; remembering then would never wake for the same
    /// pair after the terminal goes and the slot frees). While the gate's turn token is held ([`crate::loadgate::turn_live`])
    /// or cannot be read, it neither wakes nor remembers either.
    fn queue_wake(&mut self, c: &queue::WakeCand) -> Option<String> {
        let n = queue::wake_free(&mut self.l, self.hc_path.as_deref(), c)?;
        let _ = self.l.write_quiet(|tx| queue::mark_woken(tx, c));
        Some(queue::wake_line(n, c))
    }

    /// The ask rewake: read the due asks again and count them in one write (the count is written only for the
    /// wake this watcher gives right after with exit 2). None when none is due or the write fails
    fn ask_rewake(&mut self) -> Option<String> {
        let now = timefmt::now_ms();
        self.l
            .write_quiet(|tx| {
                if crate::ask::banto_is_sdk(tx)? {
                    return Ok(None);
                }
                let Some(r) = crate::askrelay::rewake(tx, now)? else {
                    return Ok(None);
                };
                crate::askrelay::mark_rewoken(tx, &r.asks, now)?;
                Ok(Some(r.text))
            })
            .ok()
            .flatten()
    }

    /// Removes the wake-up mark (whose value is this conversation's session_id). True when removed.
    fn take_kick(&mut self) -> bool {
        self.l
            .write_quiet(|tx| ledger::meta_del_if(tx, names::BANTO_KICK_META, &self.session))
            .unwrap_or(false)
    }

    /// Why it wakes (unread messages to the banto, an "undelivered 30 minutes" not woken for yet, the wake-up mark after
    /// /clear).
    fn why(&mut self, timed: bool) -> Res<WakeWhy> {
        let unread = self.eligible()?;
        let now = timefmt::now_ms();
        let minute = self.minute_ms;
        // Only while the registered banto is not an SDK conversation: then `bnt sdk tick` gives the stale notice
        // with the same judgment and mark, so the two paths never both act for one ledger
        let stale = self.l.read(|tx| {
            if crate::ask::banto_is_sdk(tx)? {
                return Ok(None);
            }
            deliver::stale_wake(tx, now, minute)
        })?;
        // write the queue items released by after: in events once (the same as next)
        queue::note_released(&mut self.l);
        // on failure, lean to not waking. When it sees the gate closed, remove the wake mark
        let queue = queue::wake_scan(&mut self.l, &self.env, &self.root);
        // Only on the timed re-read, like `bnt sdk tick` (not `sdk state … idle`): at the read right after Stop the
        // Stop check has just named the same asks. And only while the registered banto is not an SDK
        // conversation: then `bnt sdk tick` gives the rewake (`ask::banto_sdk_conv`), so the two paths never
        // both act for one ledger
        let rewake = timed
            && self.l.read(|tx| {
                Ok(!crate::ask::banto_is_sdk(tx)?
                    && crate::askrelay::rewake(tx, timefmt::now_ms())?.is_some())
            })?;
        let kick = self.l.read(|tx| {
            Ok(ledger::meta_get(tx, names::BANTO_KICK_META)?.as_deref()
                == Some(self.session.as_str()))
        })?;
        Ok(WakeWhy {
            unread,
            stale,
            queue,
            rewake,
            kick,
        })
    }

    /// The unread messages to the banto (None when nothing triggers a wake or all were delivered, that is, woken for). The
    /// judgment is `message::banto_wakers` (the same as the SDK idle). Triggers are `message::wakes_banto` (question, final,
    /// a declaration info, an info with `--wake`); an ordinary info never triggers, whatever the job's state.
    fn eligible(&mut self) -> Res<Option<Eligible>> {
        let found = self.l.read(|tx| {
            let w = message::banto_wakers(tx)?;
            let mut wakers = Vec::new();
            for id in &w.wakers {
                let (kind, body): (message::MessageKind, String) = tx.query_row(
                    "SELECT kind, body FROM messages WHERE id=?1",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                wakers.push((*id, waker_reason(tx, *id, kind, &body)?));
            }
            Ok((w.unread, wakers))
        })?;
        let (unread, wakers) = found;
        Ok((!wakers.is_empty()).then_some(Eligible { unread, wakers }))
    }
}

/// The reason of a triggering message (the key in `reasons` of the events op=wake).
fn waker_reason(
    conn: &Connection,
    id: i64,
    kind: message::MessageKind,
    body: &str,
) -> Res<&'static str> {
    Ok(match kind {
        crate::message::MessageKind::Question => {
            let askdel: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE ev=?1 AND json_extract(data, '$.message')=?2)",
                params![ASK_DELETE_EVENT, id],
                |r| r.get(0),
            )?;
            if askdel { "ask-delete" } else { "question" }
        }
        crate::message::MessageKind::Final => "final",
        crate::message::MessageKind::Info if message::is_declare(conn, id, kind, body)? => {
            "declare"
        }
        crate::message::MessageKind::Info => "wake-info",
        _ => "other",
    })
}

/// The wake text when waking up again after /clear.
fn kick_reason() -> String {
    format!(
        "{BIN} wake: go on from the handoff memo (it is in the context). Check {BIN} status, inbox and queue"
    )
}

/// The wake text (counts and kinds, `bnt inbox`).
pub fn wake_reason(unread: &[(i64, crate::message::MessageKind)]) -> String {
    let mut kinds: Vec<(crate::message::MessageKind, usize)> = Vec::new();
    for (_, k) in unread {
        match kinds.iter_mut().find(|(x, _)| x == k) {
            Some((_, n)) => *n += 1,
            None => kinds.push((*k, 1)),
        }
    }
    let kinds: Vec<String> = kinds.iter().map(|(k, n)| format!("{k} {n}")).collect();
    format!(
        "{BIN} new message: {} unread for the banto ({}). Read it with {BIN} inbox",
        unread.len(),
        kinds.join(", ")
    )
}

/// The wake text for "undelivered 30 minutes" (per message: ID, kind, recipient, job). Messages whose recipient's terminal
/// has ended (the last attempt was gone) get their own lines that say they cannot be delivered and the lead's next step
/// (restart it, or discard the task), per message.
pub fn stale_reason(stale: &[deliver::Pending]) -> Vec<String> {
    let (gone, waiting): (Vec<&deliver::Pending>, Vec<&deliver::Pending>) =
        stale.iter().partition(|p| p.recipient_gone());
    let more = |n: usize| {
        if n > REASON_LIST_MAX {
            format!(", {} more", n - REASON_LIST_MAX)
        } else {
            String::new()
        }
    };
    let mut out = Vec::new();
    if !waiting.is_empty() {
        let list: Vec<String> = waiting
            .iter()
            .take(REASON_LIST_MAX)
            .map(|p| format!("{} {} → {} ({})", p.id, p.kind, p.recipient, p.job))
            .collect();
        out.push(format!(
            "{BIN} undelivered {} min: {}{}. Look with {BIN} status (if the recipient is down, {BIN} reopen)",
            deliver::STALE_MINUTES,
            list.join(", "),
            more(waiting.len())
        ));
    }
    if !gone.is_empty() {
        let list: Vec<String> = gone
            .iter()
            .take(REASON_LIST_MAX)
            .map(|p| {
                format!(
                    "{} {} → {} ({}. Lead's step: {}. If only the message is not needed, {BIN} withdraw {})",
                    p.id,
                    p.kind,
                    p.recipient,
                    p.job,
                    deliver::gone_fix(&p.job, &p.recipient),
                    p.id
                )
            })
            .collect();
        out.push(format!(
            "{BIN} undelivered (the recipient's terminal has ended, so it cannot arrive): {}{}. Tell the lead",
            list.join(", "),
            more(gone.len())
        ));
    }
    out
}

pub(crate) fn spawn_events(hc_path: &Path) -> Option<Events> {
    let mut child = hc::spawn_events(hc_path)?;
    let out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    Some(Events {
        child,
        rx,
        last: Instant::now(),
    })
}

fn lock_path(root: &Path) -> PathBuf {
    root.join(names::LOCKS_DIR).join("watch")
}

/// The pid on the first line of the lock file.
fn lock_pid(path: &Path) -> Option<u32> {
    let s = fs::read_to_string(path).ok()?;
    s.lines().next()?.split_whitespace().next()?.parse().ok()
}

/// Whether the pid is a bnt watcher (a reused pid must not be stopped; the same check as bnt-rollback).
fn is_watch_pid(pid: u32) -> bool {
    let Some(mut ps) = tool("ps") else {
        return false;
    };
    let Ok(o) = ps
        .args(["-p", &pid.to_string(), "-o", "args="])
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    let args = String::from_utf8_lossy(&o.stdout);
    let mut words = args.split_whitespace();
    let exe_is_banto = words
        .next()
        .and_then(|e| Path::new(e).file_name())
        .is_some_and(|n| n == BIN);
    exe_is_banto && args.contains(" hook watch")
}

/// Takes the lock (an old watcher is stopped). None when it cannot.
fn take_watch_lock(root: &Path) -> Res<Option<File>> {
    let path = lock_path(root);
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let mut f = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)?;
    let mut locked = f.try_lock().is_ok();
    if !locked {
        if let Some(pid) = lock_pid(&path)
            && pid != std::process::id()
            && is_watch_pid(pid)
            && let Some(p) = signal_pid(pid)
        {
            // SAFETY: SIGTERM goes only to one positive pid that was checked to be a watcher
            unsafe {
                libc::kill(p, libc::SIGTERM);
            }
        }
        let start = Instant::now();
        while start.elapsed() < WATCH_LOCK_WAIT {
            if f.try_lock().is_ok() {
                locked = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if !locked {
        return Ok(None);
    }
    f.set_len(0)?;
    f.rewind()?;
    writeln!(f, "{}", std::process::id())?;
    f.flush()?;
    Ok(Some(f))
}

fn release_watch_lock(f: File) {
    let _ = f.set_len(0);
    drop(f);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn find_tool_falls_back_to_path_then_none() {
        let tmp = std::env::temp_dir().join(format!("bnt-find-tool-{}", std::process::id()));
        let bin = tmp.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let ps = bin.join("ps");
        fs::write(&ps, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&ps, fs::Permissions::from_mode(0o755)).unwrap();
        let cands = [PathBuf::from("/no/such/ps")];
        let got = find_tool("ps", &cands, Some(bin.as_os_str()));
        let none = find_tool("ps", &cands, None);
        let _ = fs::remove_dir_all(&tmp);
        assert_eq!(got, Some(ps));
        assert_eq!(none, None);
    }
}
