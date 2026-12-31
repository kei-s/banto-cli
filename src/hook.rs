//! `bnt hook session-start|stop|watch|pre-tool|ask-answer|user-prompt|stop-failure|notification|permission|tool-done` (called by Claude Code's hooks;
//! people do not run them), and the internal `bnt hook redeliver` (the redelivery child process).
//!
//! The hook rules: the entry catches panics, exits 0 and writes one `incident` line in events (nothing when it cannot).
//! A session without a bnt role, or a root without a ledger, does nothing (exit 0, no output). No ledger is made at a root
//! without one.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{IsTerminal as _, Read as _, Seek as _, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::askall::Asks;
use crate::config::Config;
use crate::context::{self, Binding, Role};
use crate::deliver;
use crate::env::{Env, HC_TERMINAL_VAR};
use crate::error::{Fail, Res};
use crate::hc::{self, Peer};
use crate::ledger::{self, Ledger};
use crate::message;
use crate::names::{self, BIN, OP_WATCH_WAKE};
use crate::queue;
use crate::timefmt;
use crate::wake::{self, WakeReason};
use crate::workers;

pub mod hcstatus;
mod inputlog;
pub mod limited;
pub mod permission;
pub mod prompt;

/// How long stop waits for the ledger lock in all (the hook returns within 100 ms).
pub const STOP_BUSY_MS: u64 = 50;
/// How often the watcher looks at the ledger again (ledger writes do not show in hc events, so it reads data_version).
pub const WATCH_POLL_MS: u64 = 1000;
/// The watcher's timed re-read: it reads the ledger again this often even when no hc event comes and the
/// ledger does not change, so the time-based wakes (the ask rewake, a free slot after the load falls) run
/// for a terminal banto too. The same period as the SDK host's `bnt sdk tick`.
pub const WATCH_TICK_MS: u64 = 60_000;

/// The tick period in ms: [`WATCH_TICK_MS`], or `BANTO_WATCH_TICK_MS` ([`names::WATCH_TICK_MS_VAR`]). The one source for
/// the terminal watcher's timed re-read and the SDK banto host's `bnt sdk tick` (bnt passes it to the host as
/// [`names::SDK_HOST_TICK_ARG`]).
pub fn tick_ms(env: &Env) -> u64 {
    env_ms(env, names::WATCH_TICK_MS_VAR, WATCH_TICK_MS)
}
/// How long to wait and gather before waking.
pub const WATCH_SETTLE_MS: u64 = 2000;
/// The watcher's lifetime (it ends itself 10 minutes before the registered timeout of 86400 seconds).
pub const WATCH_MAX_MS: u64 = (86_400 - 600) * 1000;
/// How long to wait for an old watcher to let the lock go.
pub const WATCH_LOCK_WAIT: Duration = Duration::from_secs(3);
/// The actor of the watcher's events and marks.
const WATCH_ACTOR: &str = "hook:watch";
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
    /// the digest in `stdout` (the seq of its row), told once it is printed
    digest: Option<i64>,
}

impl HookOut {
    fn silent() -> Self {
        Self::default()
    }

    fn json(v: &Value) -> Self {
        HookOut {
            code: 0,
            stdout: Some(v.to_string()),
            ..Self::default()
        }
    }

    /// The asyncRewake wake (exit 2, the reason on stderr).
    fn wake(msg: String) -> Self {
        HookOut {
            code: 2,
            stderr: Some(msg),
            ..Self::default()
        }
    }
}

/// The end of short ledger lock waits, [`STOP_BUSY_MS`] from now. A synchronous hook ([`Hook::shares_deadline`]) makes
/// it once at its start and passes it to every ledger it opens ([`Ledger::wait_until`]), so that all its lock waits
/// together stay within the limit.
fn lock_deadline() -> Instant {
    Instant::now() + Duration::from_millis(STOP_BUSY_MS)
}

/// The hooks of `bnt hook <name>`.
#[derive(Clone, Copy)]
enum Hook {
    SessionStart,
    Stop,
    Watch,
    PreTool,
    AskAnswer,
    UserPrompt,
    StopFailure,
    Notification,
    Permission,
    ToolDone,
    Redeliver,
    HeldPr,
}

impl Hook {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "session-start" => Self::SessionStart,
            "stop" => Self::Stop,
            "watch" => Self::Watch,
            names::HOOK_PRE_TOOL => Self::PreTool,
            names::HOOK_ASK_ANSWER => Self::AskAnswer,
            names::HOOK_USER_PROMPT => Self::UserPrompt,
            names::HOOK_STOP_FAILURE => Self::StopFailure,
            names::HOOK_NOTIFICATION => Self::Notification,
            names::HOOK_PERMISSION => Self::Permission,
            names::HOOK_TOOL_DONE => Self::ToolDone,
            "redeliver" => Self::Redeliver,
            names::HOOK_HELD_PR => Self::HeldPr,
            _ => return None,
        })
    }

    /// Does one deadline made at the start bound all the lock waits of the run, its failure's incident line too? Yes for
    /// the hooks Claude Code waits for (within 100 ms). The others run longer (the watcher, a redelivery, a held PR, the
    /// ask answer record, the wait for a permission answer) or beside the agent (tool-done), so the incident line of their failure waits [`STOP_BUSY_MS`] from the failure.
    fn shares_deadline(self) -> bool {
        match self {
            Self::Stop
            | Self::PreTool
            | Self::UserPrompt
            | Self::StopFailure
            | Self::Notification => true,
            Self::SessionStart
            | Self::Watch
            | Self::AskAnswer
            | Self::Permission
            | Self::ToolDone
            | Self::Redeliver
            | Self::HeldPr => false,
        }
    }
}

/// The entry of `bnt hook …`. Returns the exit code (panics and failures are exit 0).
pub fn main(args: &[String], env: &Env) -> u8 {
    let deadline = lock_deadline();
    let name = args.first().cloned().unwrap_or_default();
    let hook = Hook::parse(&name);
    let rest = args.get(1..).unwrap_or(&[]).to_vec();
    // the deadline of the failure's incident line, taken when it failed
    let incident_deadline = || match hook {
        Some(h) if h.shares_deadline() => deadline,
        _ => lock_deadline(),
    };
    // no default panic message on stderr: with asyncRewake, stderr becomes the wake text
    panic::set_hook(Box::new(|_| {}));
    let r = panic::catch_unwind(AssertUnwindSafe(|| {
        dispatch(hook, &name, &rest, env, deadline)
    }));
    let out = match r {
        Ok(Ok(out)) => out,
        Ok(Err(f)) => {
            incident(
                env,
                &name,
                &format!("{} (exit {})", f.msg, f.code.exit()),
                incident_deadline(),
            );
            HookOut::silent()
        }
        Err(p) => {
            let msg = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "panic".into());
            incident(env, &name, &format!("panic: {msg}"), incident_deadline());
            HookOut::silent()
        }
    };
    // no panic on a pipe the reader closed (Rust ignores SIGPIPE, so println! panics on EPIPE)
    if let Some(s) = out.stdout {
        let printed = writeln!(std::io::stdout().lock(), "{s}").is_ok();
        if printed && let Some(seq) = out.digest {
            // when this cannot be written, the next message of the user gets the items again
            let _ = crate::digest::told(env, seq);
        }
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
fn dispatch(
    hook: Option<Hook>,
    name: &str,
    rest: &[String],
    env: &Env,
    deadline: Instant,
) -> Res<HookOut> {
    if env.dev_enabled() && env.banto("DEV_PANIC") == Some(name) {
        panic!("test panic by {}", names::env_var("DEV_PANIC"));
    }
    match hook {
        Some(Hook::SessionStart) => Ok(session_start(env, &read_input())),
        Some(Hook::Stop) => stop(env, &read_input(), deadline),
        Some(Hook::Watch) => watch(env, &read_input()),
        Some(Hook::PreTool) => pre_tool(env, &read_input(), deadline),
        Some(Hook::AskAnswer) => {
            crate::apprledger::ask_answer(env, &read_input()).map(|()| HookOut::silent())
        }
        Some(Hook::UserPrompt) => user_prompt(env, &read_input(), deadline),
        Some(Hook::StopFailure) => {
            limited::record(env, &read_input(), deadline).map(|()| HookOut::silent())
        }
        Some(Hook::Notification) => {
            prompt::record(env, &read_input(), deadline).map(|()| HookOut::silent())
        }
        Some(Hook::Permission) => permission::wait(env, &read_input()).map(|()| HookOut::silent()),
        Some(Hook::ToolDone) => permission::tool_done(env).map(|()| HookOut::silent()),
        Some(Hook::Redeliver) => redeliver(env, rest),
        Some(Hook::HeldPr) => held_pr(env),
        None => Err(Fail::usage(
            format!("unknown hook: {name}"),
            format!(
                "{BIN} hook session-start|stop|watch|pre-tool|{}|{}|{}|{}|{}|{}",
                names::HOOK_ASK_ANSWER,
                names::HOOK_USER_PROMPT,
                names::HOOK_STOP_FAILURE,
                names::HOOK_NOTIFICATION,
                names::HOOK_PERMISSION,
                names::HOOK_TOOL_DONE
            ),
        )),
    }
}

/// The hook JSON from stdin (Null when it cannot be read).
///
/// Unlike the body (`ctx::read_body`), it reads a socket too: Claude Code passes the hook input on a socketpair and
/// closes it after writing, and refusing a socket would leave every hook without its input.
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

/// One incident line in events (nothing when it cannot write by `deadline`; keeps stop within 100 ms).
fn incident(env: &Env, hook: &str, msg: &str, deadline: Instant) {
    let Ok(root) = env.state_root() else { return };
    let Ok(Some(mut l)) = Ledger::open_existing(&root) else {
        return;
    };
    if l.wait_until(deadline).is_err() {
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

/// `env` with the hook input's session ID in the agent's session variable (as is without either), so that
/// `context::resolve` finds the binding.
fn with_session(env: &Env, session_id: Option<&str>) -> Env {
    match (
        session_id,
        crate::agent::profile(crate::agent::running(env)).session_id_var,
    ) {
        (Some(sid), Some(var)) => env.with(var, sid),
        _ => env.clone(),
    }
}

// ---- session-start -------------------------------------------------------------------------

/// UserPromptSubmit: keeps the banto's words in the approval records (`apprledger::user_prompt`) and, when the registered
/// banto ([`context::is_banto`] by the session ID) is not in auto mode, returns [`crate::agent::banto_mode_warning`] as
/// additionalContext. Another session without a role (the user's own claude, or another program's on the same machine)
/// is not told. The SessionStart input does not get `permission_mode` (measured with Claude Code 2.1.329) and
/// UserPromptSubmit does, so the mode warning is only here. With the user's first message of a day it also returns the
/// digest ([`crate::digest::at_prompt`]).
fn user_prompt(env: &Env, input: &Value, deadline: Instant) -> Res<HookOut> {
    // A lead's, worker's or reviewer's agent that does not report its status to hc: write working
    hcstatus::turn_on(env, deadline, hcstatus::State::Working);
    // a normal turn: the usage-limit mark goes (best-effort)
    let _ = limited::clear(env, input_str(input, "session_id"), deadline);
    // the agent moved on: the permission prompt mark goes (best-effort)
    let _ = prompt::clear(env, input_str(input, "session_id"), deadline);
    // and its open permission prompts close (best-effort)
    let _ = permission::turn_ended(env, input_str(input, "session_id"), deadline);
    let by_user = crate::apprledger::user_prompt(env, input)?;
    if env.banto("ROLE").is_some() {
        return Ok(HookOut::silent());
    }
    // best-effort: a digest that cannot be made now is made at the next message
    let digest = by_user
        .then(|| crate::digest::at_prompt(env, deadline))
        .transpose()
        .unwrap_or_else(|f| {
            incident(env, names::HOOK_USER_PROMPT, &f.msg, deadline);
            None
        })
        .flatten();
    let (digest, digest_text) = digest.unzip();
    let texts: Vec<String> = taken_notice(env, input, deadline)
        .into_iter()
        .chain(
            session_is_banto(env, input, deadline)
                .then(|| crate::agent::banto_mode_warning(crate::agent::running(env), input))
                .flatten(),
        )
        .chain(digest_text)
        .collect();
    Ok(match (!texts.is_empty()).then(|| texts.join("\n\n")) {
        None => HookOut::silent(),
        Some(text) => HookOut {
            digest,
            ..HookOut::json(&json!({
                "hookSpecificOutput": {
                    "hookEventName": "UserPromptSubmit",
                    "additionalContext": text,
                }
            }))
        },
    })
}

/// The notice for the old banto that was taken over (the hook input's session_id has the mark
/// [`names::BANTO_TAKEN_META_PREFIX`]). The mark is removed after once. When the ledger cannot be opened or written,
/// nothing is said (so it does not block every time).
fn taken_notice(env: &Env, input: &Value, deadline: Instant) -> Option<String> {
    let sid = input_str(input, "session_id").filter(|s| !s.is_empty())?;
    let mut l = Ledger::open_existing(&env.state_root().ok()?).ok()??;
    l.space_guard = false;
    l.wait_until(deadline).ok()?;
    let to = l
        .write_quiet(|tx| context::take_taken_notice(tx, sid))
        .ok()??;
    Some(taken_reason(&to))
}

/// The text returned to the old banto that was taken over.
fn taken_reason(to: &str) -> String {
    format!(
        "The banto was taken over by terminal {to} (--{}). This agent session is no longer the banto: it cannot write with {BIN}, and no message reminders come. \
         Tell the user in one line that the banto moved to {to}, and stop. Only to bring it back to this terminal, run {BIN} banto register --{}",
        names::TAKE_OVER_FLAG,
        names::TAKE_OVER_FLAG
    )
}

/// When the registered terminal has an SDK conversation waiting for its claim (not the one of this SessionStart's own
/// agent): that terminal and the path of the handoff note (the side of [`context::live_other_banto`] without a pid;
/// None when it cannot be read).
fn claim_pending_banto(env: &Env, input: &Value) -> Option<(String, PathBuf)> {
    let root = env.state_root().ok()?;
    let mut l = Ledger::open_existing(&root).ok()??;
    let sid = input_str(input, "session_id");
    let pid = crate::agent::caller_pid(crate::agent::running(env), env);
    match l.read(|tx| context::live_other_banto(tx, pid, sid)).ok()? {
        Some((t, None)) => Some((t, crate::handoff::memo_dir(&root).join(names::HANDOFF_FILE))),
        _ => None,
    }
}

/// SessionStart binds the input session_id in terms (startup binds only unbound ones; clear, compact and resume bind
/// again only from the same terminal). It also checks that ~/.local/share/banto/bin/bnt is the real bnt and tells through
/// additionalContext when not, and adds a line when the version of the first bnt on PATH differs from production
/// ([`path_bnt`]). Leads, workers and reviewers also get the merged always-ask list. An agent without a role (the banto)
/// only looks at waking up again ([`crate::handoff::wake`]).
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
                    lock_deadline(),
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
                    let kind = crate::agent::running(env);
                    let pid = crate::agent::caller_pid(kind, env);
                    // a resumed session may keep its saved permission mode: compare with the mode bnt launches with
                    let mode = match input_str(input, "permission_mode") {
                        None => context::ModeSeen::Unknown,
                        Some(m) if m == crate::agent::profile(kind).auto_mode => {
                            context::ModeSeen::Same
                        }
                        Some(m) => context::ModeSeen::Other(m),
                    };
                    l.write_quiet(|tx| {
                        // A new or resumed session: the turn goes on
                        clear_turn_end(tx, bind)?;
                        context::bind_session(
                            tx,
                            bind,
                            sid,
                            source,
                            env.get(HC_TERMINAL_VAR),
                            pid,
                            mode,
                        )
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
                    lock_deadline(),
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
        let asks = Asks::open(env, &cfg, env.banto("JOB"));
        let block = cfg.ask_block_for(&asks, env.banto("ROLE"));
        notes.push(block.trim_end().to_string());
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

/// The "outside tools" line of doctor: NG without ps (roles cannot be told apart and the approval gate does not work).
pub fn doctor_tools(ng: &mut Vec<String>) {
    if crate::sys::tool_path("ps").is_none() {
        ng.push(
            "ps is not in /bin, /usr/bin or PATH. Roles cannot be told apart, so the approval gate (stopping merges into main, [[guard]]) does not work (fix: install ps, for example with procps, and put it in /bin, /usr/bin or PATH)"
                .into(),
        );
    }
}

/// Whether `~/.local/share/banto/bin/bnt`, which the guides call, is the real bnt (name, bin and the schema major of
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

/// PreToolUse: denies the forbidden operations of workers' and reviewers' agents, and a lead's `bnt wait … &`, merges
/// into main and publishing that do not go through bnt, `hc keys` and `hc send`; for the banto all but the first become
/// ask (src/pretool.rs). When it cannot decide, it lets it through (a failure becomes an incident at the entry and exit 0).
fn pre_tool(env: &Env, input: &Value, deadline: Instant) -> Res<HookOut> {
    // A tool is about to run: the turn goes on (best-effort; a failure does not stop the tool)
    if let Some(bind) = env.banto("BIND") {
        let _ = turn_goes_on(env, bind, deadline);
        // the agent moved on: the permission prompt mark goes (best-effort)
        let _ = prompt::clear(env, input_str(input, "session_id"), deadline);
        // working, or blocked on a question for the agent's ask tool (the last write of this hook)
        let state = hcstatus::pre_tool_state(env, input_str(input, "tool_name"));
        hcstatus::turn_on(env, deadline, state);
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
/// do not write). The ledger lock waits until `deadline`
fn turn_goes_on(env: &Env, bind: &str, deadline: Instant) -> Res<()> {
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(());
    };
    l.wait_until(deadline).map_err(Fail::from)?;
    let key = turn_end_key(bind);
    let marked = l.read(|tx| ledger::meta_get(tx, &key))?.is_some();
    if marked {
        l.write_quiet(|tx| clear_turn_end(tx, bind))?;
    }
    Ok(())
}

/// A Stop that did not block: the turn ended now. An agent that does not report its status to hc gets idle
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
fn stop(env: &Env, input: &Value, deadline: Instant) -> Res<HookOut> {
    // a turn that ended normally: the usage-limit mark goes (best-effort)
    let _ = limited::clear(env, input_str(input, "session_id"), deadline);
    // the agent moved on: the permission prompt mark goes (best-effort)
    let _ = prompt::clear(env, input_str(input, "session_id"), deadline);
    // and its open permission prompts close (best-effort)
    let _ = permission::turn_ended(env, input_str(input, "session_id"), deadline);
    // The ledger decides whether this is the banto (`context::is_banto_stop`), not the absence of BANTO_ROLE: then
    // measure the context and ask for a handoff memo (src/handoff.rs), have the approval line written
    // (src/apprnotice.rs), and name unrelayed asks (src/askrelay.rs), in one block
    if stop_is_banto(env, input, deadline) {
        return banto_stop(env, input, deadline);
    }
    let Some(bind) = env.banto("BIND") else {
        return Ok(HookOut::silent());
    };
    let env = with_session(env, input_str(input, "session_id"));
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(HookOut::silent());
    };
    l.wait_until(deadline).map_err(Fail::from)?;
    // nothing when the context is not decided or not bound (a child agent)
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
        let now = timefmt::now_ms();
        let minute = deliver::minute_ms(&env);
        let pending: Vec<i64> = deliver::undelivered(tx, Some(&addr), Some(job))?
            .into_iter()
            .filter(|p| p.at_once(now, minute))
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
        // a worker or reviewer without unread messages that owes a report, and a lead whose next step is the background
        // wait or land with none running, are reminded once per span. A block keeps the turn going; only a Stop that
        // does not block ends it
        let reason = unreported(&mut l, role, job, bind)
            .or_else(|| idle_without_wait(&env, &mut l, role, job, bind));
        return Ok(match reason {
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
    // while a wait for messages to the same address holds the lock, do not block (that wait returns with the unread
    // messages and wakes the agent. The lock is a flock, so it is free once the wait dies, and the next Stop blocks as
    // before)
    if crate::wait::waiting_for_message(&l.root, job, &addr) {
        turn_ended(&env, &mut l, role, bind);
        return Ok(HookOut::silent());
    }
    let max = unread.last().map(|(i, _)| *i).unwrap_or(0);
    // in a continuation turn (stop_hook_active), only for unread messages newer than those given in the earlier block.
    // The turn ends with them unread: the delivered ones go back to the undelivered ones (`deliver::hand_back`), so that
    // a redelivery by time or the stale notice reaches them again (best-effort, like the mark below: Stop must not wait)
    if active && max <= last {
        let ids: Vec<i64> = unread.iter().map(|(i, _)| *i).collect();
        let _ = l.write_quiet(|tx| deliver::hand_back(tx, &ids));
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
fn stop_is_banto(env: &Env, input: &Value, deadline: Instant) -> bool {
    banto_ledger_says(env, input, deadline, context::is_banto_stop)
}

/// Is this hook's session the registered banto ([`context::is_banto`] by the session ID)? No session ID or no ledger: no
fn session_is_banto(env: &Env, input: &Value, deadline: Instant) -> bool {
    banto_ledger_says(env, input, deadline, |tx, sid| {
        context::is_banto(tx, Some(sid), None)
    })
}

/// `is` on the ledger with the hook input's session ID, within the short lock wait of Stop (false without a session
/// ID, a ledger or an answer).
fn banto_ledger_says(
    env: &Env,
    input: &Value,
    deadline: Instant,
    is: impl Fn(&rusqlite::Connection, &str) -> Res<bool>,
) -> bool {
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
    if l.wait_until(deadline).is_err() {
        return false;
    }
    l.read(|tx| is(tx, sid)).unwrap_or(false)
}

/// The banto's Stop: the context break (handoff), the approval notice (apprnotice) and asks whose answer was not passed on
/// (askrelay). When one fails, the other's block is still given. It returns the failure only when none blocks (the entry
/// turns it into an incident and exit 0).
fn banto_stop(env: &Env, input: &Value, deadline: Instant) -> Res<HookOut> {
    // the old banto that was taken over gets only the notice, once (the other reminders do not come, since its registration
    // is gone)
    if let Some(text) = taken_notice(env, input, deadline) {
        return Ok(HookOut::json(&json!({"decision": "block", "reason": text})));
    }
    let mut reasons = Vec::new();
    let mut err = None;
    for r in [
        crate::handoff::stop(env, input, deadline),
        crate::apprnotice::stop(env, input, deadline),
        crate::askrelay::stop(env, input, deadline),
        crate::nextcheck::stop(env, input, deadline),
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

/// The mark of the wait span ([`crate::wait::last_span`]) whose killed wait the lead's Stop told (a meta key, per
/// binding).
pub(crate) fn idle_key(bind: &str) -> String {
    format!("hook_stop_idle:{bind}")
}

/// When a lead stops while its last wait or land was killed (memory pressure, a time limit, a restart: its span is open,
/// [`crate::wait::last_span`], and no wait holds the lock, [`crate::wait::waiting_for_message`]), its next step is the
/// background wait or land ([`crate::guide::lead_bg_cmd`]) and no question or final waits for the banto, returns the
/// block reason with the command to run again. Once per killed span: a Stop with no wait run since passes, and a wait
/// that returns (also at once, as a land that stops) ends its span, so a lead that cannot run it is not looped. The check
/// and the mark are one write; when the ledger lock is held (past the run's deadline) it does not block.
fn idle_without_wait(
    env: &Env,
    l: &mut Ledger,
    role: &Role,
    job: &str,
    bind: &str,
) -> Option<String> {
    match role {
        Role::Lead => {}
        Role::Banto | Role::Worker(_) | Role::Reviewer(_) | Role::Ui => return None,
    }
    let addr = role.addr();
    let crate::wait::Span::Open(span) = crate::wait::last_span(&l.root, job, &addr) else {
        return None;
    };
    if crate::wait::waiting_for_message(&l.root, job, &addr) {
        return None;
    }
    let bin = env.home().ok()?.join(names::BIN_LINK_REL);
    let cfg = Config::load(env);
    let wave_parallel = cfg.wave_parallel(env);
    let root = l.root.clone();
    let key = idle_key(bind);
    l.write_quiet(|tx| {
        if ledger::meta_get(tx, &key)?.as_deref() == Some(span.as_str()) {
            return Ok(None);
        }
        if message::unanswered(tx, Some(job))?.0 > 0 {
            return Ok(None);
        }
        let merge_asked = Asks::read(tx, &cfg, Some(job))?.has(crate::flow::ASK_MERGE);
        let Some(cmd) = crate::guide::lead_bg_cmd(tx, &root, job, wave_parallel, merge_asked)?
        else {
            return Ok(None);
        };
        ledger::meta_put(tx, &key, &span)?;
        Ok(Some(idle_reason(&bin, &cmd)))
    })
    .ok()
    .flatten()
    // a wait that took the lock since the first look runs now (its span is new, so the mark does not hide a later kill)
    .filter(|_| !crate::wait::waiting_for_message(&l.root, job, &addr))
}

/// The reason returned to a lead that stops with no wait running while its next step needs one ([`idle_without_wait`]).
pub fn idle_reason(bin: &Path, cmd: &str) -> String {
    format!(
        "Your last {BIN} wait or land was stopped before it returned (memory pressure, a time limit or a restart), and the next step of {BIN} needs one in the background \
         (a notice that said not to start it again does not apply to this step). Run {} {cmd} with Bash run_in_background now. \
         If you cannot, end the turn as it is (this reminder comes once for each wait that was stopped)",
        bin.display()
    )
}

/// The mark of the span that owes a report (a meta key; the value is the mark of the reminded span, `message:<ID>` or
/// `event:<seq>`; [`workers::report_due`]). Kept per binding (a worker restarted with bnt worker starts a new span).
pub(crate) fn report_key(bind: &str) -> String {
    format!("hook_stop_report:{bind}")
}

/// When a worker or reviewer stops while it owes a report ([`workers::report_due`]), returns the block reason only the
/// first time in the span. Later times do nothing: it often ends the turn to wait for background work such as VERIFY,
/// and telling the lead would be a false alarm; a worker that stays stopped without reporting is picked up by the lead's
/// wait and next. The check and the mark are one write; when the ledger lock is held (past the run's deadline) it does not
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
    let stuck = if who == context::RoleKind::Reviewer.as_str() {
        crate::pretool::reviewer_raise()
    } else {
        format!(
            "write STATUS: BLOCKED (the question and the recommended option) or STATUS: NEEDS_CONTEXT in the report and run {BIN} report"
        )
    };
    format!(
        "{BIN} report has not been run yet ({who} {task}). If you are done, write the report file and run {BIN} report; \
         if you cannot go on, {stuck}. \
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

/// `bnt hook held-pr`: the child of the watcher and of `bnt sdk tick` that reads the PRs of held and done jobs
/// with gh (`heldpr::read_locked`).
fn held_pr(env: &Env) -> Res<HookOut> {
    if let Some(mut l) = Ledger::open_existing(&env.state_root()?)? {
        crate::heldpr::read_locked(&mut l, env, tick_ms(env))?;
    }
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
/// - When a reason is due (`wake::due`: unread messages to the banto, the stale notice, the rewake, the free slot, a
///   held job's PR, an alarm, the kick), it wakes it with exit 2, once per reason (`wake::mark`)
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
    // (the writer's send, [`crate::sdk::after_idle`], `bnt sdk tick`) and its time-based wakes from the tick, so no watcher runs for it
    if l.read(|tx| crate::ask::banto_is_sdk(tx))? {
        return Ok(HookOut::silent());
    }
    if l.read(|tx| context::banto_term(tx))?.as_deref() != Some(me) {
        return Ok(HookOut::silent());
    }
    // only the banto's agent (a child agent in the same terminal inherits HC_TERMINAL_ID, so the terminal alone does not
    // tell). The agent pid remembered at register must equal the pid of the agent that called the hook (when it cannot be
    // read, the watcher does not run)
    let pid = crate::agent::caller_pid(crate::agent::running(env), env);
    let fpid = l.read(|tx| context::banto_pid(tx))?;
    if fpid.is_none() || pid != fpid {
        // when the remembered agent has ended (the banto restarted the agent), there is no watcher until register runs again;
        // keep a note so that it can be noticed later. When the remembered agent lives, this is a child agent, so keep nothing
        if let Some(f) = fpid
            && !crate::sys::pid_alive(i64::from(f))
        {
            note_mismatch(&mut l, "registered-claude-gone", None, None);
        }
        return Ok(HookOut::silent());
    }
    // the session_id is matched too; update it only when clear or resume (of the banto's own agent) changed it
    let source = input_str(input, "source");
    let event = input_str(input, "hook_event_name");
    let known = l.read(|tx| context::banto_session(tx))?;
    if known.as_deref() != Some(sid) {
        let rebind = event == Some("SessionStart") && matches!(source, Some("clear" | "resume"));
        if !rebind || known.is_none() {
            // the banto's agent, but it disagrees with the ledger: end quietly, but keep a note so that it can be noticed (status
            // shows it)
            note_mismatch(&mut l, "session-mismatch", event, source);
            return Ok(HookOut::silent());
        }
        l.write_quiet(|tx| context::rebind_banto_session(tx, me, sid))?;
    }
    if event == Some("Stop") {
        // the turn already ran (the user sent first): the wake for waking up again is not needed, remove it quietly
        let _ = l.write_quiet(|tx| wake::del_kick(tx, sid));
    }
    let Some(lock) = take_watch_lock(&root)? else {
        return Ok(HookOut::silent());
    };
    let _ = l.write_quiet(|tx| {
        message::event(
            tx,
            None,
            WATCH_ACTOR,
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
        events: hc::EventStream::new(
            hc_path.clone(),
            env.banto(names::DEV_WATCH_LINE_HOLD)
                .filter(|_| env.dev_enabled())
                .map(PathBuf::from),
        ),
        known: HashSet::new(),
        minute_ms: minute,
        spawned: HashMap::new(),
        idle_terms: HashSet::new(),
        hc_path: hc_path.clone(),
        held_child: None,
    };
    let out = w.run(settle, poll, max, tick);
    w.events.stop();
    release_watch_lock(lock);
    out
}

/// Keeps in events that the watcher disagreed with the banto's ledger and ended quietly (`bnt status` reads it).
fn note_mismatch(l: &mut Ledger, why: &str, event: Option<&str>, source: Option<&str>) {
    let _ = l.write_quiet(|tx| {
        message::event(
            tx,
            None,
            WATCH_ACTOR,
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

struct Watch {
    l: Ledger,
    /// the environment passed to the redelivery child process
    env: Env,
    me: String,
    /// the banto's session_id (when the ledger value changes, end quietly)
    session: String,
    /// hc events (connects, reconnects and stops; [`hc::EventStream`])
    events: hc::EventStream,
    /// the names in terms (where the status is copied to)
    known: HashSet<String>,
    /// the watcher's "minute" (ms; the unit of the redelivery intervals and of "undelivered 30 minutes")
    minute_ms: i64,
    /// the redeliveries handed to a child process and not recorded by it yet (message ID → hand-off; `wake::redeliver`)
    spawned: HashMap<i64, wake::Handed>,
    /// terminals that became idle or done (not working) by hc events (with undelivered messages they are redelivered at once)
    idle_terms: HashSet<String>,
    /// hc (before waking for a free slot, the concurrency is checked the same way as start; without hc, no wake)
    hc_path: Option<PathBuf>,
    /// The child reading the PRs of held jobs (`bnt hook held-pr`; at most one at a time)
    held_child: Option<Child>,
}

impl Watch {
    fn run(
        &mut self,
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
                // gh can take up to its timeout, so a child reads the PRs and writes the ledger; the change of
                // data_version brings the result to `check`
                self.spawn_held_read();
                // the permission prompts whose hook was killed before it told; `check` below wakes for the message
                let _ = crate::permnotice::sweep(
                    &mut self.l,
                    &self.env,
                    self.hc_path.as_deref(),
                    crate::permnotice::Most::PerTerminal,
                );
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
            match self.events.next(poll) {
                hc::Heard::Line(line) => {
                    if self.on_line(line) {
                        need = true;
                    }
                }
                hc::Heard::Quiet => {}
                // dropped, or the heartbeat stopped: read the ledger again (it reconnects)
                hc::Heard::Lost => need = true,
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
    /// 10, 20 minutes after the last attempt), whose recipient became idle, or that a killed wait had
    /// ([`deliver::hand_back_lost_waits`]). When the recipient waits for a permission, the
    /// child only records and does not send. True (wake) when an undelivered message is past 30 minutes and not woken for
    /// yet.
    fn redeliver_due(&mut self) -> Res<bool> {
        let now = timefmt::now_ms();
        let minute = self.minute_ms;
        // the messages of a wait that was killed go back and out at once
        let lost = deliver::hand_back_lost_waits(&mut self.l, now, minute)?;
        let pending = self.l.read(|tx| deliver::watched_undelivered(tx))?;
        let idle = std::mem::take(&mut self.idle_terms);
        let mut due: Vec<i64> = Vec::new();
        for p in &pending {
            // handing to a child counts as an attempt (not handed again until the child records); once the child recorded, the
            // ledger's attempts decide (keeping the hand-off time could be read as later than the record time and stretch the
            // interval)
            if self.spawned.get(&p.id).is_some_and(|h| h.recorded(p)) {
                self.spawned.remove(&p.id);
            }
            let go = lost.contains(&p.id)
                || match wake::redeliver(p, self.spawned.get(&p.id).copied(), now, minute) {
                    wake::Redeliver::Now => true,
                    wake::Redeliver::IfIdle => {
                        !idle.is_empty()
                            && self
                                .l
                                .read(|tx| {
                                    crate::context::latest_term(tx, &p.recipient, Some(&p.job))
                                })?
                                .is_some_and(|t| idle.contains(&t.name))
                    }
                    wake::Redeliver::NotYet => false,
                };
            if go {
                due.push(p.id);
            }
        }
        self.spawned
            .retain(|id, _| pending.iter().any(|p| p.id == *id));
        if !due.is_empty() {
            deliver::spawn_redeliver(&self.env, &due, 0)?;
            for id in &due {
                let attempts = pending
                    .iter()
                    .find(|p| p.id == *id)
                    .map_or(0, |p| p.attempts);
                self.spawned.insert(*id, wake::Handed { at: now, attempts });
            }
        }
        Ok(self
            .l
            .read(|tx| deliver::stale_wake(tx, now, minute))?
            .is_some())
    }

    /// Spawn `bnt hook held-pr` when it has a PR to read and the last child has ended. No target, no child
    /// (and so no gh).
    fn spawn_held_read(&mut self) {
        if let Some(c) = self.held_child.as_mut() {
            if matches!(c.try_wait(), Ok(None)) {
                return;
            }
            self.held_child = None;
        }
        let env = self.env.clone();
        self.held_child = self
            .l
            .read(|tx| crate::heldpr::spawn_read(tx, &env))
            .ok()
            .flatten();
    }

    /// One line of hc events. True when it should trigger a reread of the ledger (false for the heartbeat).
    fn on_line(&mut self, line: hc::EventLine) -> bool {
        match line {
            hc::EventLine::Heartbeat => false,
            hc::EventLine::Unreadable => true,
            hc::EventLine::Snapshot(terms) | hc::EventLine::Change(terms) => {
                let _ = self.mirror(&terms);
                true
            }
        }
    }

    /// Copies terminal states into terms.status (only for terminals in the ledger; `dead` when the program in front
    /// says the agent died), each with the time of its state ([`hc::TermState::seen`]), so a line that waited in the pipe does not overwrite a newer state another reader stored.
    fn mirror(&mut self, terms: &[hc::TermState]) -> Res<()> {
        let mut writes: Vec<(String, Peer, context::AskedAt)> = Vec::new();
        for t in terms {
            for n in t.name.iter().chain(&t.address) {
                if !self.known.contains(n) {
                    continue;
                }
                // the agent pid in the ledger tells a live terminal whose agent died ([`hc::TermState::seen`])
                let agent = self.l.read(|tx| context::term_pid(tx, n))?;
                if let Some((p, at)) = t.seen(agent) {
                    writes.push((n.clone(), p, at));
                }
            }
        }
        if writes.is_empty() {
            return Ok(());
        }
        let changed = self.l.write_quiet(|tx| {
            let mut changed = Vec::new();
            for (n, p, at) in &writes {
                if deliver::store_status(tx, n, *p, *at)? {
                    changed.push((n.clone(), *p));
                }
            }
            Ok(changed)
        })?;
        for (n, p) in changed {
            // an agent that ended its turn is done in hc (Peer::Done); like idle and terminals without status, redeliver at once
            if p.takes_send() {
                self.idle_terms.insert(n);
            }
        }
        Ok(())
    }

    /// Reads why the banto is woken (`wake::due`, surface terminal). Some when it wakes: it waits only for settle, reads
    /// again, gives every reason in one exit 2 and writes the mark of each just before it (`wake::mark`).
    /// `timed`: this is the timed re-read (only it gives the ask rewake)
    fn check(&mut self, settle: Duration, timed: bool) -> Res<Option<HookOut>> {
        self.known = self.l.read(|tx| {
            let mut stmt = tx.prepare("SELECT name FROM terms")?;
            let names = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<HashSet<_>>>()?;
            Ok(names)
        })?;
        if self.due(timed)?.is_empty() {
            return Ok(None);
        }
        std::thread::sleep(settle);
        let due = self.due(timed)?;
        if due.is_empty() {
            return Ok(None);
        }
        if let Some(hold) = self
            .env
            .banto(names::DEV_WATCH_MARK_HOLD)
            .filter(|_| self.env.dev_enabled())
        {
            crate::sys::dev_hold(Path::new(&hold));
        }
        let now = timefmt::now_ms();
        let mut lines = Vec::new();
        // the count per wake reason (events op=wake, for measuring)
        let mut reasons = serde_json::Map::new();
        let mut count = |k: &str, n: usize| {
            if n > 0 {
                let v = reasons.get(k).and_then(Value::as_u64).unwrap_or(0);
                reasons.insert(k.to_string(), json!(v + n as u64));
            }
        };
        // One time-based wake at a time, the same order as `bnt sdk tick`: the rewake for an answer the user
        // is waiting on first; the free-slot wake waits for the next read
        let mut rewoken = false;
        for r in &due {
            match r {
                WakeReason::Unread(u) => {
                    // The wakers are marked delivered (`sent`), the same mark a Posted SDK input leaves: one message
                    // wakes the banto once (bundled infos ride along and are not marked).
                    self.l
                        .write_quiet(|tx| wake::mark(tx, r, now, WATCH_ACTOR))?;
                    for (_, why) in &u.wakers {
                        count(why, 1);
                    }
                    count(
                        "bundled",
                        u.unread
                            .iter()
                            .filter(|(id, _)| !u.wakers.iter().any(|(w, _)| w == id))
                            .count(),
                    );
                    lines.push(deliver::marked(&wake_reason(&u.unread)));
                }
                WakeReason::Stale(st) => {
                    self.l
                        .write_quiet(|tx| wake::mark(tx, r, now, WATCH_ACTOR))?;
                    lines.extend(st.lines.iter().cloned());
                    count("stale", st.message.len());
                }
                WakeReason::Rewake(_) => {
                    if let Some(t) = self.ask_rewake() {
                        lines.push(t);
                        count("rewake", 1);
                        rewoken = true;
                    }
                }
                // The free slot is checked the same way as start (hc's live lead terminals too), and the pair is
                // remembered only when it wakes. When hc does not answer or the live lead terminals fill the slots, it
                // neither wakes nor remembers (right after a job is done its lead's terminal is still live; remembering
                // then would never wake for the same pair after the terminal goes and the slot frees). While the gate's
                // turn token is held ([`crate::loadgate::turn_live`]) or cannot be read, it neither wakes nor remembers
                // either.
                WakeReason::Queue(c) => {
                    if !rewoken
                        && let Some(n) = queue::wake_free(&mut self.l, self.hc_path.as_deref(), c)
                    {
                        let _ = self.l.write_quiet(|tx| wake::mark(tx, r, now, WATCH_ACTOR));
                        lines.push(deliver::marked(&queue::wake_line(n, c)));
                        count("queue", 1);
                    }
                }
                WakeReason::HeldPr(h) => {
                    self.l
                        .write_quiet(|tx| wake::mark(tx, r, now, WATCH_ACTOR))?;
                    lines.extend(h.lines.iter().cloned());
                    count("held-pr", h.items.len());
                }
                WakeReason::Alarm(a) => {
                    self.l
                        .write_quiet(|tx| wake::mark(tx, r, now, WATCH_ACTOR))?;
                    lines.extend(a.lines.iter().cloned());
                    count("alarm", a.keys.len());
                }
                // Read again inside the write: the banto is still a terminal one, and each hold is still released
                // and not woken for (the SDK tick may have woken for it since the read above). Only the holds marked
                // here are given.
                WakeReason::Backlog(b) => {
                    let marked = self.l.write_quiet(|tx| {
                        if crate::ask::banto_is_sdk(tx)? {
                            return Ok(None);
                        }
                        crate::backlog::mark_woken(tx, b, WATCH_ACTOR)
                    })?;
                    if let Some(m) = marked {
                        lines.extend(m.lines);
                        count("backlog-hold", m.items.len());
                    }
                }
                // the same for the queue holds whose after: jobs ended without success
                WakeReason::QueueEnded(q) => {
                    let marked = self.l.write_quiet(|tx| {
                        if crate::ask::banto_is_sdk(tx)? {
                            return Ok(None);
                        }
                        queue::mark_end_woken(tx, q, WATCH_ACTOR)
                    })?;
                    if let Some(m) = marked {
                        lines.extend(m.lines);
                        count("queue-hold-ended", m.items.len());
                    }
                }
                // the wake-up mark is used just before exit 2 (only the one that removed it wakes; with 0 rows, kick does
                // not wake)
                WakeReason::Kick { memo, .. } => {
                    if self
                        .l
                        .write_quiet(|tx| wake::mark(tx, r, now, WATCH_ACTOR))
                        .unwrap_or(false)
                    {
                        lines.insert(0, kick_reason(*memo));
                        count("kick", 1);
                    }
                }
            }
        }
        if lines.is_empty() {
            return Ok(None);
        }
        let _ = self.l.write_quiet(|tx| {
            message::event(
                tx,
                None,
                WATCH_ACTOR,
                "note",
                &json!({"op": OP_WATCH_WAKE, "reasons": reasons}),
            )?;
            Ok(())
        });
        Ok(Some(HookOut::wake(lines.join("\n"))))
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
                let text = deliver::marked(&r.text);
                wake::mark(tx, &WakeReason::Rewake(r), now, WATCH_ACTOR)?;
                Ok(Some(text))
            })
            .ok()
            .flatten()
    }

    /// Why the banto is woken now (`wake::due`; the watcher's conversation and whether this is the timed re-read).
    fn due(&mut self, timed: bool) -> Res<Vec<WakeReason>> {
        let surface = wake::Surface::Terminal {
            session: &self.session,
            timed,
        };
        wake::due(&mut self.l, &self.env, timefmt::now_ms(), surface)
    }
}

/// The wake text when waking up again after /clear (it points at the memo only when one was carried).
fn kick_reason(memo: wake::KickMemo) -> String {
    deliver::marked(&match memo {
        wake::KickMemo::Carried => format!(
            "{BIN} wake: go on from the handoff memo (it is in the context). Check {BIN} status, inbox and queue"
        ),
        wake::KickMemo::Missing => format!(
            "{BIN} wake: this conversation started after /clear with no handoff memo. Check {BIN} inbox, status and queue"
        ),
    })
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
/// (restart it, or discard the task), per message. Messages pushed `deliver::REDELIVER_MAX` times get their own line
/// that says the pushes stopped.
pub fn stale_reason(stale: &[deliver::Pending]) -> Vec<String> {
    let (capped, stale): (Vec<&deliver::Pending>, Vec<&deliver::Pending>) =
        stale.iter().partition(|p| p.capped());
    let (gone, waiting): (Vec<&deliver::Pending>, Vec<&deliver::Pending>) =
        stale.into_iter().partition(|p| p.recipient_gone());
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
    if !capped.is_empty() {
        let list: Vec<String> = capped
            .iter()
            .take(REASON_LIST_MAX)
            .map(|p| {
                format!(
                    "{} {} → {} ({}. Lead's step if the recipient is stuck: {}. If only the message is not needed, {BIN} withdraw {})",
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
            "{BIN} stopped redelivering after {} pushes, still unread (it stays in the recipient's {BIN} inbox): {}{}. Read the job with {BIN} status and tell the lead",
            deliver::REDELIVER_MAX,
            list.join(", "),
            more(capped.len())
        ));
    }
    out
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
    let Some(mut ps) = crate::sys::tool("ps") else {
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

/// Whether the terminal banto's watcher runs (`status`, `status --json` as `banto_watcher`, and `doctor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", content = "why", rename_all = "kebab-case")]
pub enum WatcherState {
    /// no banto is registered, or it is the SDK banto (its wakes come from `bnt sdk tick`)
    NotApplicable,
    Running,
    /// no live watcher, but hc says the banto is in a turn (working, blocked): the watcher ends when it wakes the banto,
    /// and the Stop of that turn starts it again, so this is not a fault
    InTurn,
    Down(WatcherDown),
}

/// Why no live watcher holds `locks/watch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WatcherDown {
    NoLock,
    NoPid,
    DeadPid,
    NotWatcher,
}

impl WatcherDown {
    fn label(self) -> &'static str {
        match self {
            Self::NoLock => "no lock file",
            Self::NoPid => "the lock has no pid",
            Self::DeadPid => "the pid in the lock is dead",
            Self::NotWatcher => "the pid in the lock is not a watcher",
        }
    }

    /// The line of `status` and the text of the `doctor` warning (it ends with the fix).
    pub fn line(self) -> String {
        format!(
            "Watcher down: no live {BIN} hook watch for the terminal banto ({}), so the banto is not woken while idle (messages wait for its next turn). Fix: end one banto turn (the Stop hook starts the watcher again)",
            self.label()
        )
    }
}

/// Reads the state of the terminal banto's watcher from the ledger (registered, SDK), the lock `locks/watch` and, when
/// no live watcher holds it, the banto terminal's state from hc (`hc`: None when hc is not to be called, as with
/// `status --no-hc`; then an unknown state counts as idle).
pub fn watcher_state(conn: &Connection, root: &Path, hc: Option<&Path>) -> Res<WatcherState> {
    let Some(term) = context::banto_term(conn)? else {
        return Ok(WatcherState::NotApplicable);
    };
    if crate::ask::banto_is_sdk(conn)? {
        return Ok(WatcherState::NotApplicable);
    }
    let path = lock_path(root);
    let down = match lock_pid(&path) {
        _ if !path.exists() => WatcherDown::NoLock,
        None => WatcherDown::NoPid,
        Some(pid) if !crate::sys::pid_alive(i64::from(pid)) => WatcherDown::DeadPid,
        Some(pid) if !is_watch_pid(pid) => WatcherDown::NotWatcher,
        Some(_) => return Ok(WatcherState::Running),
    };
    let agent = context::banto_pid(conn)?;
    let peer = hc.and_then(|p| hc::get_peer(p, &term, agent));
    Ok(match peer {
        Some(Peer::Working | Peer::Blocked) => WatcherState::InTurn,
        Some(Peer::Idle | Peer::Done | Peer::Other | Peer::Gone | Peer::Dead) | None => {
            WatcherState::Down(down)
        }
    })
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
