//! Checking what hc (herdr-core) is. It is called by the absolute path decided in this order: `BANTO_HC_BIN` (for tests),
//! `hc_bin` of the config, `$HOME/.local/bin/hc` (when it exists), `hc` on PATH.
//!
//! On first use (once per process) it checks that `hc --version` starts with `hc ` and that the methods of `hc schema`
//! (OpenRPC) have `events.subscribe` and send. The result is kept in the ledger meta, keyed by the real path (realpath)
//! and mtime; when they are the same, later calls do not run hc (for the 100 ms of hooks). Delivery (`src/deliver.rs`)
//! and the watcher (`src/hook.rs`) call hc through [`call`], [`get_peer`] and [`send_if_idle`]; the watcher and
//! `bnt wait` (`src/wait.rs`) read `hc events` through [`EventStream`].

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::config::Config;
use crate::context::AskedAt;
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::ext::proc::{Ended, Stop, wait_limited};
use crate::ledger::Ledger;
use crate::names::{self, BIN};

/// The fix line when hc fails or does not answer: what to check with hc itself (the Herdr app is not needed).
pub const FIX_RUNNING: &str = "check that hc answers (hc ls)";

/// Where hc (herdr-core) comes from (the fix line when it is missing or broken).
const HC_SITE: &str = "https://herdr.dev/core/";

/// The time limit of the start check (`hc --version` and `hc schema`); `BANTO_HC_CHECK_TIMEOUT_MS` replaces it
/// ([`check_timeout`]). The check runs once per real file and mtime of hc, so the long limit matters only when hc
/// really hangs; it is the same 10 s as [`RUN_TIMEOUT`] and [`KEYS_TIMEOUT`], because the check runs right after hc
/// is replaced, often on a busy machine, and a false refusal stops every command.
pub const HC_TIMEOUT: Duration = Duration::from_secs(10);
/// What the schema methods need (send is `send` or `terminal.send`).
pub const REQUIRED_SUBSCRIBE: &str = "events.subscribe";
pub const SEND_METHODS: &[&str] = &["send", "terminal.send"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HcInfo {
    /// the path to call (absolute)
    pub path: PathBuf,
    /// the real file (realpath)
    pub real: PathBuf,
    pub version: String,
    /// decided from the ledger record (hc was not called)
    pub cached: bool,
}

static CHECKED: Mutex<Option<HcInfo>> = Mutex::new(None);

/// Where the place of hc came from (the hc line of doctor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Env,
    Config,
    Default,
    /// no `$HOME/.local/bin/hc`; found on PATH
    Path,
}

impl Origin {
    pub fn word(self) -> String {
        match self {
            Origin::Env => names::env_var(names::HC_BIN),
            Origin::Config => format!("config {}", names::CONFIG_KEY_HC_BIN),
            Origin::Default => "default".into(),
            Origin::Path => "PATH".into(),
        }
    }
}

/// The path to call and where it came from. The order is `BANTO_HC_BIN` (an absolute path), the top-level `hc_bin` of
/// the config (absolute or starting with `~/`), `$HOME/.local/bin/hc` (when it exists), `hc` on PATH (absolute dirs only).
/// A relative one is refused with the fix. PATH is searched only when the default is missing (on a machine with the
/// default it costs one stat; for the 100 ms of hooks). When none has it, the default path ([`check`] then says "no hc"
/// with the fix).
pub fn resolve(env: &Env, cfg: &Config) -> Res<(PathBuf, Origin)> {
    if let Some(p) = env.banto(names::HC_BIN) {
        let p = PathBuf::from(p);
        if !p.is_absolute() {
            return Err(Fail::usage(
                format!("{} is not an absolute path", names::env_var(names::HC_BIN)),
                format!("set {} to an absolute path", names::env_var(names::HC_BIN)),
            ));
        }
        return Ok((p, Origin::Env));
    }
    if let Some(v) = cfg.hc_bin() {
        let p = match v.strip_prefix("~/") {
            Some(rest) => env.home()?.join(rest),
            None => PathBuf::from(v),
        };
        if !p.is_absolute() {
            return Err(Fail::usage(
                format!(
                    "config {} is not an absolute path: {v}",
                    names::CONFIG_KEY_HC_BIN
                ),
                format!(
                    "set {} to an absolute path or one starting with ~/ (for example \"~/{}\")",
                    names::CONFIG_KEY_HC_BIN,
                    names::HC_BIN_REL
                ),
            ));
        }
        return Ok((p, Origin::Config));
    }
    let default = env.home()?.join(names::HC_BIN_REL);
    if !default.exists()
        && let Some(p) = on_path(env)
    {
        return Ok((p, Origin::Path));
    }
    Ok((default, Origin::Default))
}

/// The first `hc` on PATH (only files in absolute dirs).
fn on_path(env: &Env) -> Option<PathBuf> {
    std::env::split_paths(env.get("PATH")?)
        .map(|d| d.join(names::HC))
        .find(|p| p.is_absolute() && p.is_file())
}

/// The path to call (reads the config; the order is [`resolve`]).
pub fn hc_path(env: &Env) -> Res<PathBuf> {
    resolve(env, &Config::load(env)).map(|(p, _)| p)
}

fn not_hc(path: &Path, real: &Path, why: &str) -> Fail {
    Fail::context(
        format!(
            "{} (really {}) is not a usable hc: {why}",
            path.display(),
            real.display()
        ),
        format!(
            "reinstall hc (herdr-core, {}) and point {} at it (check with {BIN} doctor)",
            HC_SITE,
            names::HC_BIN_REL
        ),
    )
}

/// The limit of the start check: `BANTO_HC_CHECK_TIMEOUT_MS` (an integer of 1 or more), else [`HC_TIMEOUT`].
fn check_timeout(env: &Env) -> Duration {
    env.banto_num::<u64>(names::HC_CHECK_TIMEOUT_MS)
        .filter(|&ms| ms > 0)
        .map_or(HC_TIMEOUT, Duration::from_millis)
}

fn run(path: &Path, arg: &str, limit: Duration) -> Res<String> {
    let e = run_hc(path, &[arg], limit, usize::MAX)?;
    if !e.status.success() {
        return Err(Fail::new(
            Code::External,
            format!("{} {arg} failed ({})", path.display(), e.status),
            FIX_RUNNING,
        ));
    }
    Ok(String::from_utf8_lossy(&e.stdout).into_owned())
}

/// Runs hc with `args` up to `limit` (stopped with exit 13 past it); stdout and stderr are cut at `cap` bytes each.
fn run_hc(path: &Path, args: &[&str], limit: Duration, cap: usize) -> Res<Ended> {
    let mut child = Command::new(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            Fail::new(
                Code::External,
                format!("cannot start {} {}: {e}", path.display(), args.join(" ")),
                "check where hc is and that it is executable",
            )
        })?;
    wait_limited(&mut child, limit, Stop::Child, cap)?.ok_or_else(|| {
        Fail::new(
            Code::External,
            format!(
                "{} {} did not return within {limit:?}",
                path.display(),
                args.first().copied().unwrap_or("")
            ),
            FIX_RUNNING,
        )
    })
}

/// The names of the methods of the schema (OpenRPC JSON).
pub fn schema_methods(schema: &str) -> Option<Vec<String>> {
    let v: serde_json::Value = serde_json::from_str(schema).ok()?;
    Some(
        v.get("methods")?
            .as_array()?
            .iter()
            .filter_map(|m| m.get("name")?.as_str().map(str::to_string))
            .collect(),
    )
}

fn meta_key(real: &Path) -> String {
    format!("hc_checked:{}", real.display())
}

/// Checks (once per process; when the ledger record has the same real file and mtime, hc is not called).
pub fn check(ledger: &mut Ledger, env: &Env) -> Res<HcInfo> {
    let path = hc_path(env)?;
    if let Ok(g) = CHECKED.lock()
        && let Some(info) = g.as_ref()
        && info.path == path
    {
        return Ok(info.clone());
    }
    let info = check_uncached(ledger, &path, check_timeout(env))?;
    if let Ok(mut g) = CHECKED.lock() {
        *g = Some(info.clone());
    }
    Ok(info)
}

fn check_uncached(ledger: &mut Ledger, path: &Path, limit: Duration) -> Res<HcInfo> {
    let real = std::fs::canonicalize(path).map_err(|_| {
        Fail::context(
            format!("no hc: {}", path.display()),
            format!(
                "install hc (herdr-core, {}; it goes to $HOME/{}), or set config {} or put {} on PATH. Check with \
                 {BIN} doctor (in tests, a fake hc in {})",
                HC_SITE,
                names::HC_BIN_REL,
                names::CONFIG_KEY_HC_BIN,
                names::HC,
                names::env_var(names::HC_BIN)
            ),
        )
    })?;
    let mtime = std::fs::metadata(&real)?
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
        .to_string();
    let key = meta_key(&real);
    if let Some(v) = ledger.meta_get(&key)?
        && let Some((m, ver)) = v.split_once('|')
        && m == mtime
    {
        return Ok(HcInfo {
            path: path.into(),
            real,
            version: ver.into(),
            cached: true,
        });
    }
    let version = run(path, "--version", limit)?.trim().to_string();
    if !version.starts_with("hc ") {
        return Err(not_hc(
            path,
            &real,
            &format!("--version does not start with \"hc \" ({version})"),
        ));
    }
    let schema = run(path, "schema", limit)?;
    let methods =
        schema_methods(&schema).ok_or_else(|| not_hc(path, &real, "schema is not OpenRPC JSON"))?;
    if !methods.iter().any(|m| m == REQUIRED_SUBSCRIBE) {
        return Err(not_hc(
            path,
            &real,
            &format!("schema methods lack {REQUIRED_SUBSCRIBE}"),
        ));
    }
    if !methods.iter().any(|m| SEND_METHODS.contains(&m.as_str())) {
        return Err(not_hc(path, &real, "schema methods lack send"));
    }
    let value = format!("{mtime}|{version}");
    ledger.write_quiet(|tx| crate::ledger::meta_put(tx, &key, &value))?;
    Ok(HcInfo {
        path: path.into(),
        real,
        version,
        cached: false,
    })
}

/// The result of an hc call (exit code and stdout).
#[derive(Debug, Clone)]
pub struct Called {
    /// the exit code (None when a signal ended it)
    pub code: Option<i32>,
    pub stdout: String,
    /// stderr (the real hc prints its failure JSON here)
    pub stderr: String,
}

/// The most a call reads of stdout and of stderr ([`wait_limited`] reads the rest and drops it).
const READ_CAP: usize = 64 * 1024;

fn error_kind_of(text: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    v.get("error")?.get("kind")?.as_str().map(str::to_string)
}

/// The length limit of the output in a failure text, in characters.
const WHY_CHARS: usize = 160;

fn excerpt(s: &str) -> String {
    let t = s.trim().replace('\n', " ");
    let mut out: String = t.chars().take(WHY_CHARS).collect();
    if t.chars().count() > WHY_CHARS {
        out.push('…');
    }
    out
}

impl Called {
    /// The kind of a failure JSON (`{"error":{"kind":…}}`).
    pub fn error_kind(&self) -> Option<String> {
        error_kind_of(&self.stdout).or_else(|| error_kind_of(&self.stderr))
    }

    /// The text of the failure reason: the kind (and message) when there is one, else what it could not read (the start of
    /// stderr and stdout).
    pub fn why(&self) -> String {
        if let Some(k) = self.error_kind() {
            let msg = [&self.stderr, &self.stdout]
                .iter()
                .find_map(|t| {
                    let v: serde_json::Value = serde_json::from_str(t.trim()).ok()?;
                    v.get("error")?.get("message")?.as_str().map(str::to_string)
                })
                .map(|m| format!(": {m}"))
                .unwrap_or_default();
            return format!("{k}{msg}");
        }
        let err = excerpt(&self.stderr);
        let out = excerpt(&self.stdout);
        match (err.is_empty(), out.is_empty()) {
            (true, true) => "cannot read kind (stderr and stdout are both empty)".into(),
            (false, _) => format!("cannot read kind (no error.kind in the stderr JSON: {err})"),
            (true, false) => {
                format!("cannot read kind (no error.kind in the stdout JSON: {out})")
            }
        }
    }

    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_str(self.stdout.trim()).ok()
    }
}

/// Calls hc with arguments (stopped with exit 13 past the limit). A nonzero exit is still Ok.
pub fn call(path: &Path, args: &[&str], timeout: Duration) -> Res<Called> {
    let e = run_hc(path, args, timeout, READ_CAP)?;
    Ok(Called {
        code: e.status.code(),
        stdout: String::from_utf8_lossy(&e.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&e.stderr).into_owned(),
    })
}

/// The current state of a terminal (the words that delivery branches on).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Peer {
    Idle,
    Working,
    Blocked,
    /// ended or not there
    Gone,
    /// The turn ended: hc `done` or `error` (an agent that ended its turn is `done`. docs/probes/hc-send-exit10.md)
    Done,
    /// No status (the terminal does not report to 7501; live worker terminals are like this)
    Other,
    /// The terminal is live but the role's agent is not running in it (it died and left only the shell, as after a
    /// restart with hc keep). hc keeps its last status word; [`agent_dead`] tells it from hc's `foreground` and the
    /// agent pid in the ledger
    Dead,
}

impl Peer {
    /// The word written in deliveries.peer_status (terms.status gets the same word through
    /// [`crate::context::TermStatus`]).
    pub fn word(self) -> &'static str {
        match self {
            Peer::Idle => "idle",
            Peer::Working => "working",
            Peer::Blocked => "blocked",
            Peer::Gone => "gone",
            Peer::Done => "done",
            Peer::Other => "other",
            Peer::Dead => "dead",
        }
    }

    /// hc says the terminal is not working and not waiting (idle, or the turn ended: done, error). [`Peer::Other`]
    /// (no status) is not idle by itself: whether an awaiting worker stopped is decided by
    /// [`crate::wait::worker_stopped_since`]
    pub fn is_idle_like(self) -> bool {
        matches!(self, Peer::Idle | Peer::Done)
    }

    /// The agent is not there: the terminal ended ([`Peer::Gone`]) or its agent died in it ([`Peer::Dead`]). Waiting
    /// on it brings nothing; it is relaunched.
    pub fn is_down(self) -> bool {
        match self {
            Peer::Gone | Peer::Dead => true,
            Peer::Idle | Peer::Working | Peer::Blocked | Peer::Done | Peer::Other => false,
        }
    }

    /// Delivery may send to it (idle, the turn ended, or no status; hc refuses a blocked one itself)
    pub fn takes_send(self) -> bool {
        matches!(self, Peer::Idle | Peer::Done | Peer::Other)
    }
}

/// Reads the state from an hc Terminal (`hc get --json`, the data of events, the items of a snapshot). `agent`: the pid
/// of the role's agent in the ledger (`term_pid:<term>`, [`crate::context::term_pid`]); None reads only hc's words.
/// A live terminal whose agent is gone ([`agent_dead`]) is [`Peer::Dead`], whatever status word hc kept.
pub fn peer_of_terminal(t: &serde_json::Value, agent: Option<u32>) -> Peer {
    if t.get("state")
        .and_then(|s| s.as_str())
        .is_some_and(is_finished_state)
        || t.get("finished_ms").is_some_and(|v| !v.is_null())
    {
        return Peer::Gone;
    }
    if agent_dead(foreground_pid(t), agent) {
        return Peer::Dead;
    }
    status_peer(t)
}

/// The pid of the program in front of an hc Terminal (`foreground.pid`; None when hc gives none).
fn foreground_pid(t: &serde_json::Value) -> Option<u32> {
    t.get("foreground")
        .and_then(|f| f.get("pid"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|p| u32::try_from(p).ok())
}

/// Whether the role's agent no longer runs in its live terminal: the program in front (`fg`, hc's `foreground.pid`) is
/// not the agent pid the ledger has (`agent`), and that pid is not alive. Both must agree, so a reused pid or a child
/// in front of a live agent is never read as dead. False when either pid is unknown (an agent never bound is the start
/// check's case, `workers::wait_started`).
pub fn agent_dead(fg: Option<u32>, agent: Option<u32>) -> bool {
    match (fg, agent) {
        (Some(f), Some(a)) => f != a && !crate::sys::pid_alive(i64::from(a)),
        _ => false,
    }
}

/// The state from hc's status word alone (the terminal is live).
fn status_peer(t: &serde_json::Value) -> Peer {
    match t
        .get("status")
        .and_then(|s| s.get("state"))
        .and_then(|s| s.as_str())
    {
        Some("idle") => Peer::Idle,
        Some("working") => Peer::Working,
        Some("blocked") => Peer::Blocked,
        Some("done" | "error") => Peer::Done,
        _ => Peer::Other,
    }
}

/// Whether the state of a terminal means it ended (`finished`, and `hidden_finished` of ended terminals that hc hid,
/// and so on).
pub fn is_finished_state(state: &str) -> bool {
    state == "finished" || state.ends_with("_finished")
}

/// The terminals among `names` that hc says ended or does not know (show and status read their state as gone). hc is
/// called only once, `hc ls --all --json` (no get per terminal). A terminal listed as live has not ended. A terminal
/// listed with an ended state (finished, `*_finished`) and one not in the list (hc leaves only ended terminals out of the
/// list and puts their count in `hidden_finished`; it never leaves out live ones) are read as ended. None when hc does
/// not answer or the JSON cannot be read.
pub fn gone_among(path: &Path, names: &[String]) -> Option<Vec<String>> {
    if names.is_empty() {
        return Some(vec![]);
    }
    let ls = call(path, &["ls", "--all", "--json"], GET_TIMEOUT).ok()?;
    if ls.code != Some(0) {
        return None;
    }
    let v = ls.json()?;
    let mut listed: std::collections::HashMap<String, Peer> = std::collections::HashMap::new();
    for t in v.get("terminals")?.as_array()? {
        let p = peer_of_terminal(t, None);
        for k in ["name", "address"] {
            if let Some(n) = t.get(k).and_then(|n| n.as_str()) {
                listed.insert(n.to_string(), p);
            }
        }
    }
    Some(
        names
            .iter()
            .filter(|n| listed.get(*n).is_none_or(|p| *p == Peer::Gone))
            .cloned()
            .collect(),
    )
}

/// The time limit of `hc get`.
pub const GET_TIMEOUT: Duration = Duration::from_secs(1);
/// The time limit of `hc send` (hc waits up to 60 seconds for a person's draft before it presses Enter).
pub const SEND_TIMEOUT: Duration = Duration::from_secs(75);

/// `hc get <t> --json`. None when hc does not answer or it cannot be read (the caller falls back to terms.status of the
/// ledger). `agent`: the agent pid of the terminal in the ledger ([`peer_of_terminal`]).
pub fn get_peer(path: &Path, term: &str, agent: Option<u32>) -> Option<Peer> {
    get_peer_within(path, term, agent, GET_TIMEOUT)
}

/// [`get_peer`] with the time to store the answer with ([`crate::deliver::store_status`]): hc's own time of the state
/// ([`known_at`]: `finished_ms` of an ended terminal, `status_ms` of a live one), else the time taken right before the
/// call. Two reads whose calls overlap are ordered by when their states began, not by when they were asked: a read
/// asked later may still answer with the older state. [`Peer::Dead`] gets the ask time, as on an events line
/// ([`TermState::seen`]): hc's status word may be old, the agent pid is current.
pub fn get_state(path: &Path, term: &str, agent: Option<u32>) -> Option<(Peer, AskedAt)> {
    get_state_within(path, term, agent, GET_TIMEOUT)
}

/// Whether the terminal waits for a permission: blocked, and not on a question of the agent. False when hc does not
/// answer.
pub fn waits_for_permission(path: &Path, term: &str, agent: Option<u32>) -> bool {
    call(path, &["get", term, "--json"], GET_TIMEOUT)
        .ok()
        .filter(|c| c.code == Some(0))
        .and_then(|c| c.json())
        .is_some_and(|v| {
            peer_of_terminal(&v, agent) == Peer::Blocked && v["status"]["kind"] != "question"
        })
}

/// [`get_peer`] with the wait passed in (for a caller that has less time than [`GET_TIMEOUT`]).
pub fn get_peer_within(
    path: &Path,
    term: &str,
    agent: Option<u32>,
    timeout: Duration,
) -> Option<Peer> {
    get_state_within(path, term, agent, timeout).map(|(p, _)| p)
}

fn get_state_within(
    path: &Path,
    term: &str,
    agent: Option<u32>,
    timeout: Duration,
) -> Option<(Peer, AskedAt)> {
    let asked = AskedAt::now();
    let c = call(path, &["get", term, "--json"], timeout).ok()?;
    if c.code == Some(0) {
        return c.json().map(|v| {
            let p = peer_of_terminal(&v, agent);
            match p {
                Peer::Dead => (p, asked),
                Peer::Idle
                | Peer::Working
                | Peer::Blocked
                | Peer::Gone
                | Peer::Done
                | Peer::Other => (p, known_at(&v, p, asked)),
            }
        });
    }
    match c.error_kind().as_deref() {
        Some("not_found" | "finished") => Some((Peer::Gone, asked)),
        _ => None,
    }
}

/// The result of `hc send`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    Sent,
    /// `--if idle` did not match (working and so on)
    Mismatch,
    Blocked,
    Gone,
    /// an hc failure (the reason)
    Failed(String),
}

/// `hc send --if idle <t> <text> --json` (never `--force`). An agent that ended its turn is `done` in hc, and
/// `--if idle` then exits 10 (status_mismatch) and types nothing. Use [`send_plain`] for a recipient that is done.
pub fn send_if_idle(path: &Path, term: &str, text: &str) -> SendOutcome {
    send_with(path, &["send", "--if", "idle", "--json", term, text])
}

/// `hc send <t> <text> --json` (neither `--if` nor `--force`). hc refuses when it waits for a permission (blocked), and
/// with a person's draft it waits up to 60 seconds from the last key. It pastes after any text left in the input box and
/// presses Enter, so check the input box before calling ([`crate::agent::input_box`]).
pub fn send_plain(path: &Path, term: &str, text: &str) -> SendOutcome {
    send_with(path, &["send", "--json", term, text])
}

fn send_with(path: &Path, args: &[&str]) -> SendOutcome {
    let c = match call(path, args, SEND_TIMEOUT) {
        Ok(c) => c,
        Err(f) => return SendOutcome::Failed(f.msg),
    };
    if c.code == Some(0) {
        return SendOutcome::Sent;
    }
    match c.error_kind().as_deref() {
        Some("status_mismatch") => SendOutcome::Mismatch,
        Some("blocked") => SendOutcome::Blocked,
        Some("not_found" | "finished") => SendOutcome::Gone,
        _ => SendOutcome::Failed(format!("hc send failed (exit {:?}, {})", c.code, c.why())),
    }
}

/// The time limit of `hc read` (the screen only; no history).
pub const READ_TIMEOUT: Duration = Duration::from_secs(2);
/// The time limit of `hc keys` (hc waits for about 3 seconds of quiet before it presses).
pub const KEYS_TIMEOUT: Duration = Duration::from_secs(10);

/// `hc read <t>` (the screen only). None when it cannot be read.
pub fn read_screen(path: &Path, term: &str) -> Option<String> {
    let c = call(path, &["read", term], READ_TIMEOUT).ok()?;
    (c.code == Some(0)).then_some(c.stdout)
}

/// `hc keys <t> <key>` (with the agent's key that clears its input box to the start of the line,
/// [`crate::agent::Profile::clear_input_key`]; the hc state does not change). True when pressed.
pub fn press(path: &Path, term: &str, key: &str) -> bool {
    call(path, &["keys", "--json", term, key], KEYS_TIMEOUT).is_ok_and(|c| c.code == Some(0))
}

/// Whether the terminal is live (None when hc does not answer).
pub fn is_live(path: &Path, term: &str) -> Option<bool> {
    is_live_within(path, term, GET_TIMEOUT)
}

/// [`is_live`] with the wait passed in (unit tests use it; production uses [`GET_TIMEOUT`]).
fn is_live_within(path: &Path, term: &str, timeout: Duration) -> Option<bool> {
    get_peer_within(path, term, None, timeout).map(|p| p != Peer::Gone)
}

/// What runs in a terminal ([`presence`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// the terminal ended or hc does not know it
    Gone,
    /// the terminal is live but the agent is not running in it (only the shell is left)
    Shell,
    /// the agent runs in the terminal (or it is at its own prompt, or its screen is not read)
    Agent,
}

/// Whether the agent of `kind` runs in the terminal, read from `hc get` and the screen (`hc read`). None when hc does not
/// answer. A live terminal is [`Presence::Shell`] only when the screen shows a shell ([`shows_only_shell`]). Any other
/// screen without an input box (a panel, a prompt, the screen right after start) is [`Presence::Agent`]: it is not
/// stopped by guess.
pub fn presence(path: &Path, term: &str, kind: crate::agent::AgentKind) -> Option<Presence> {
    let peer = get_peer(path, term, None)?;
    if peer == Peer::Gone {
        return Some(Presence::Gone);
    }
    let screen = read_screen(path, term)?;
    Some(if shows_only_shell(kind, &screen) {
        Presence::Shell
    } else {
        Presence::Agent
    })
}

/// Whether a screen shows only the shell, not the agent of `kind`: it has no input box of the agent and either shows the
/// words the agent leaves when it quits at the trust prompt, or its last line is a shell prompt ([`is_shell_prompt`])
/// and no frame of the agent is on it. Used by [`presence`] and by the start check (`workers::wait_started`).
pub(crate) fn shows_only_shell(kind: crate::agent::AgentKind, screen: &str) -> bool {
    use crate::agent::InputBox;
    let quit = crate::agent::profile(kind).trust_prompt.quit_mark;
    match crate::agent::input_box(kind, screen) {
        InputBox::Text(_) | InputBox::Unreadable(_) | InputBox::NotRead => false,
        InputBox::Missing => {
            quit.is_some_and(|m| screen.contains(m))
                || (is_shell_prompt(screen) && !crate::agent::shows_frame(kind, screen))
        }
    }
}

/// Whether the last non-empty line of a screen is a shell prompt: it ends with `$`, `%` or `#` (hc may drop the space
/// after it), or it is zsh's spelling question (`[nyae]?`).
fn is_shell_prompt(screen: &str) -> bool {
    screen
        .lines()
        .map(str::trim_end)
        .rfind(|l| !l.is_empty())
        .is_some_and(|l| l.ends_with(['$', '%', '#']) || l.ends_with("[nyae]?"))
}

/// The names of the live terminals of `hc ls --json --label <k=v>` (exit 13 when hc does not answer).
pub fn live_with_label(path: &Path, label: &str) -> Res<Vec<String>> {
    let c = call(path, &["ls", "--json", "--label", label], GET_TIMEOUT)?;
    if c.code != Some(0) {
        return Err(Fail::new(
            Code::External,
            format!("hc ls --label {label} failed (exit {:?})", c.code),
            FIX_RUNNING,
        ));
    }
    let v = c.json().ok_or_else(|| {
        Fail::new(
            Code::External,
            "hc ls output is not JSON",
            "check the hc version (bnt doctor)",
        )
    })?;
    Ok(v.get("terminals")
        .and_then(|t| t.as_array())
        .map(|a| {
            a.iter()
                .filter(|t| {
                    !t.get("state")
                        .and_then(|s| s.as_str())
                        .is_some_and(is_finished_state)
                })
                .map(|t| {
                    t.get("name")
                        .or_else(|| t.get("address"))
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .to_string()
                })
                .collect()
        })
        .unwrap_or_default())
}

/// The time limit of `hc run` (it only starts it; `--bg` returns at once).
pub const RUN_TIMEOUT: Duration = Duration::from_secs(10);

/// Calls hc; a nonzero exit is exit 13 (`what` goes into the failure text).
pub fn call_ok(path: &Path, args: &[&str], timeout: Duration, what: &str) -> Res<Called> {
    let c = call(path, args, timeout)?;
    if c.code != Some(0) {
        return Err(Fail::new(
            Code::External,
            format!("hc {what} failed (exit {:?}, {})", c.code, c.why()),
            format!("{FIX_RUNNING}, then run the same command again"),
        ));
    }
    Ok(c)
}

pub fn get_json(path: &Path, term: &str) -> Res<Called> {
    call(path, &["get", term, "--json"], GET_TIMEOUT)
}

/// `hc read <term>` (the visible screen only; limit [`GET_TIMEOUT`]).
pub fn read_visible(path: &Path, term: &str) -> Res<Called> {
    call(path, &["read", term], GET_TIMEOUT)
}

pub fn keys(path: &Path, term: &str, keys: &[&str]) -> Res<Called> {
    let mut a = vec!["keys", term];
    a.extend_from_slice(keys);
    call(path, &a, GET_TIMEOUT)
}

pub fn ls_json(path: &Path) -> Res<Called> {
    call(path, &["ls", "--json"], GET_TIMEOUT)
}

pub fn kill(path: &Path, term: &str) -> Res<Called> {
    call(path, &["kill", "--json", term], GET_TIMEOUT)
}

/// The arguments of `hc run`: the terminal name, cwd, labels (`key=value`) and what to start after `--` (`cmd`; the
/// caller builds it).
pub fn run_args(
    term: &str,
    cwd: &Path,
    labels: &[(String, String)],
    cmd: impl IntoIterator<Item = String>,
) -> Vec<String> {
    let mut a: Vec<String> = vec![
        "run".into(),
        "--bg".into(),
        "--json".into(),
        "--no-parent".into(),
        "--keep".into(),
        "--name".into(),
        term.into(),
        "--cwd".into(),
        cwd.display().to_string(),
    ];
    for (k, v) in labels {
        a.push("--label".into());
        a.push(format!("{k}={v}"));
    }
    a.push("--".into());
    a.extend(cmd);
    a
}

/// Runs `hc run` with the arguments of [`run_args`] (limit [`RUN_TIMEOUT`]; nonzero is exit 13).
pub fn run_bg(path: &Path, args: &[String]) -> Res<Called> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    call_ok(path, &refs, RUN_TIMEOUT, "run")
}

/// The gap after which the heartbeat of hc events (every 15 seconds) counts as lost.
pub const HEARTBEAT_GAP: Duration = Duration::from_secs(20);
/// The wait before reconnecting after hc events dropped.
pub const RECONNECT_WAIT: Duration = Duration::from_secs(2);

/// One terminal state on a line of hc events: its name and its address (a change line may give only the address), its
/// state from hc's words (None for a `foreground` line, which says only what runs in front), the pid of the program in
/// front, the time of the state ([`known_at`]) and when the line was read. The agent pid is in the ledger, so the
/// reader turns it into a state with [`TermState::seen`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermState {
    pub name: Option<String>,
    pub address: Option<String>,
    pub peer: Option<Peer>,
    pub fg: Option<u32>,
    pub at: AskedAt,
    pub read: AskedAt,
}

impl TermState {
    /// The state to store for the terminal whose agent pid in the ledger is `agent`, with its time: [`Peer::Dead`]
    /// when the terminal is not gone and its agent is ([`agent_dead`]), at the time the line was read (the program in
    /// front is current; the kept status word may be old); else hc's state at its own time. None when the line tells
    /// nothing about this terminal's state (a `foreground` line of a live agent).
    pub fn seen(&self, agent: Option<u32>) -> Option<(Peer, AskedAt)> {
        match self.peer {
            Some(Peer::Gone) => Some((Peer::Gone, self.at)),
            _ if agent_dead(self.fg, agent) => Some((Peer::Dead, self.read)),
            Some(p) => Some((p, self.at)),
            None => None,
        }
    }
}

/// One line of `hc events --json`, parsed once where it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventLine {
    /// the heartbeat (about every 15 seconds): the stream lives, nothing changed
    Heartbeat,
    /// the state of every terminal hc knows: the first line, or `missed` (hc dropped lines and sends a new snapshot;
    /// a line of another method is taken as one too, with what terminals it has)
    Snapshot(Vec<TermState>),
    /// a change of one terminal (empty when the event carries no state and no program in front)
    Change(Vec<TermState>),
    /// not JSON
    Unreadable,
}

/// The time of the state in an hc Terminal (an events line or `hc get`): hc's own time of it (`finished_ms` for an
/// ended one, `status_ms`, when its status word last changed, for a live one), else `read` (when the line was read, or
/// the get was asked). The state was hc's at its own time, so a store with it loses to a newer state, however long the
/// line waited before it was read or the get took.
fn known_at(t: &serde_json::Value, peer: Peer, read: AskedAt) -> AskedAt {
    let key = match peer {
        Peer::Gone => "finished_ms",
        Peer::Idle | Peer::Working | Peer::Blocked | Peer::Done | Peer::Other | Peer::Dead => {
            "status_ms"
        }
    };
    t.get(key)
        .and_then(serde_json::Value::as_i64)
        .map_or(read, AskedAt::of_hc)
}

fn term_state(t: &serde_json::Value, read: AskedAt) -> TermState {
    let peer = peer_of_terminal(t, None);
    let text = |k: &str| {
        t.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    TermState {
        name: text("name"),
        address: text("address"),
        peer: Some(peer),
        fg: foreground_pid(t),
        at: known_at(t, peer, read),
        read,
    }
}

/// Parses one line of `hc events --json` read at `read`. The state of an `event` line comes from its type: `finished`
/// and `removed` say the terminal ended (their data has no `state`; hc 0.1.23), a `foreground` line gives the pid of
/// the program in front (its data is that program: `name`, `pid`, `argv`; [`TermState::seen`] reads it against the
/// agent pid), other types give a state only when their data has `state` or `status`. The terminal name comes only from a
/// `created` line (and the snapshot): the data of other types gives no name, or another one (`foreground`: the name
/// of the program in front); every event line gives the address in `params.terminal`.
pub fn parse_event_line(line: &str, read: AskedAt) -> EventLine {
    use serde_json::{Value, json};
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return EventLine::Unreadable;
    };
    let list = |ts: Option<&Value>| -> Vec<TermState> {
        ts.and_then(Value::as_array)
            .map(|a| a.iter().map(|t| term_state(t, read)).collect())
            .unwrap_or_default()
    };
    match v.get("method").and_then(Value::as_str) {
        Some("heartbeat") => EventLine::Heartbeat,
        Some("event") => {
            let p = v.get("params").cloned().unwrap_or(Value::Null);
            let kind = p.get("type").and_then(Value::as_str).unwrap_or("");
            let mut data = match p.get("data") {
                Some(Value::Object(o)) => o.clone(),
                _ => serde_json::Map::new(),
            };
            if kind == "foreground" {
                let fg = data
                    .get("pid")
                    .and_then(Value::as_u64)
                    .and_then(|p| u32::try_from(p).ok());
                let address = p
                    .get("terminal")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                return EventLine::Change(
                    fg.map(|fg| TermState {
                        name: None,
                        address,
                        peer: None,
                        fg: Some(fg),
                        at: read,
                        read,
                    })
                    .into_iter()
                    .collect(),
                );
            }
            if kind != "created" {
                data.remove("name");
            }
            if let Some(t) = p.get("terminal") {
                data.insert("address".to_string(), t.clone());
            }
            let ended = matches!(kind, "finished" | "removed");
            if ended {
                data.insert("state".to_string(), json!("finished"));
            }
            if ended || data.contains_key("status") || data.contains_key("state") {
                EventLine::Change(vec![term_state(&Value::Object(data), read)])
            } else {
                EventLine::Change(vec![])
            }
        }
        // missed carries a new snapshot in params
        Some(_) => EventLine::Snapshot(list(v.get("params").and_then(|p| p.get("terminals")))),
        // the first line is a snapshot
        None => EventLine::Snapshot(list(v.get("terminals"))),
    }
}

/// A running `hc events --json` and the reader thread of its lines. Dropping it stops the process (kill, then wait),
/// so no `hc events` is left after its owner returns.
struct Events {
    child: Child,
    /// the lines, each with when it was read (the time of a state whose line gives none)
    rx: Receiver<(AskedAt, String)>,
    /// when the last line came
    last: Instant,
}

impl Drop for Events {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts `hc events --json` (stdout piped, stdin and stderr null) and a thread that reads its lines. None when it
/// cannot start. `hold`: the test door between the read of a line and its time ([`names::DEV_WATCH_LINE_HOLD`]).
fn spawn_events(path: &Path, hold: Option<PathBuf>) -> Option<Events> {
    let mut child = Command::new(path)
        .args(["events", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let Some(out) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            if let Some(h) = &hold {
                crate::sys::dev_hold(h);
            }
            if tx.send((AskedAt::now(), line)).is_err() {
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

/// What [`EventStream::next`] heard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// a line
    Line(EventLine),
    /// the stream dropped (hc ended) or its heartbeat stopped ([`HEARTBEAT_GAP`]): what it said may be old, so the
    /// caller reads again; it reconnects after [`RECONNECT_WAIT`]
    Lost,
    /// nothing within the time (or no stream: no hc, or not reconnected yet)
    Quiet,
}

/// The subscription to `hc events --json` that the banto's watcher and `bnt wait` share: it connects, reconnects
/// after [`RECONNECT_WAIT`] when the stream drops, and counts a heartbeat gap over [`HEARTBEAT_GAP`] as a drop. Not
/// connected (no hc, or between a drop and the reconnect), its owner falls back to asking hc ([`get_peer`]) or the
/// ledger. It gives each state the terminal's name: a change line names only the address, so the stream keeps the
/// address → name pairs of the snapshot and the `created` lines ([`parse_event_line`]). Dropping it stops the
/// `hc events` process.
pub struct EventStream {
    path: Option<PathBuf>,
    hold: Option<PathBuf>,
    ev: Option<Events>,
    reconnect_at: Instant,
    /// hc address → terminal name (a snapshot replaces them)
    names: BTreeMap<String, String>,
}

impl EventStream {
    /// A stream of hc at `path` (None: no hc; it never connects). It connects on the first [`EventStream::next`].
    pub fn new(path: Option<PathBuf>, hold: Option<PathBuf>) -> EventStream {
        EventStream {
            path,
            hold,
            ev: None,
            reconnect_at: Instant::now(),
            names: BTreeMap::new(),
        }
    }

    /// Whether the stream is connected now (what it said is current, up to the line in the pipe).
    pub fn live(&self) -> bool {
        self.ev.is_some()
    }

    /// Waits up to `max` for one line, connecting first when it is not connected and the reconnect is due. Without a
    /// stream it sleeps up to `max`, but not past the reconnect.
    pub fn next(&mut self, max: Duration) -> Heard {
        if self.ev.is_none()
            && let Some(p) = &self.path
            && Instant::now() >= self.reconnect_at
        {
            self.ev = spawn_events(p, self.hold.clone());
            self.reconnect_at = Instant::now() + RECONNECT_WAIT;
        }
        let heard = match self.ev.as_mut() {
            Some(e) => match e.rx.recv_timeout(max) {
                Ok((at, line)) => {
                    e.last = Instant::now();
                    Heard::Line(self.name(parse_event_line(&line, at)))
                }
                Err(RecvTimeoutError::Timeout) => Heard::Quiet,
                Err(RecvTimeoutError::Disconnected) => {
                    self.stop();
                    return Heard::Lost;
                }
            },
            None => {
                let until_reconnect = match self.path {
                    Some(_) => self.reconnect_at.saturating_duration_since(Instant::now()),
                    None => max,
                };
                std::thread::sleep(max.min(until_reconnect));
                Heard::Quiet
            }
        };
        if self
            .ev
            .as_ref()
            .is_some_and(|e| e.last.elapsed() > HEARTBEAT_GAP)
        {
            // the heartbeat stopped: take it as a drop and reconnect at once
            self.stop();
            self.reconnect_at = Instant::now();
            return Heard::Lost;
        }
        heard
    }

    /// Learns the address → name pairs of `line` (a snapshot replaces them all) and names the states that give only
    /// an address. A state of an address no line named keeps no name.
    fn name(&mut self, mut line: EventLine) -> EventLine {
        let ts = match &mut line {
            EventLine::Snapshot(ts) => {
                self.names.clear();
                ts
            }
            EventLine::Change(ts) => ts,
            EventLine::Heartbeat | EventLine::Unreadable => return line,
        };
        for t in ts.iter_mut() {
            match (&t.name, &t.address) {
                (Some(n), Some(a)) => {
                    self.names.insert(a.clone(), n.clone());
                }
                (None, Some(a)) => t.name = self.names.get(a).cloned(),
                (_, None) => {}
            }
        }
        line
    }

    /// Stops the `hc events` process (the next [`EventStream::next`] reconnects when it is due).
    pub fn stop(&mut self) {
        self.ev = None;
    }
}

/// Stops and removes a terminal (`hc kill`, then `hc rm`). A missing or stopped one counts as success.
pub fn kill_and_rm(path: &Path, term: &str) -> Res<()> {
    let k = kill(path, term)?;
    if k.code != Some(0) && !matches!(k.error_kind().as_deref(), Some("not_found" | "finished")) {
        return Err(Fail::new(
            Code::External,
            format!("hc kill {term} failed (exit {:?})", k.code),
            format!("{FIX_RUNNING}, then run the same command again"),
        ));
    }
    let _ = call(path, &["rm", "--json", term], GET_TIMEOUT);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// How long the tests wait for the fake hc. Each test writes a new script, so the first exec, with the first-run content
    /// check of macOS (about 0.2 seconds) plus load, can exceed the production GET_TIMEOUT (1 second) and get_peer would
    /// return the timeout None. The tests check how hc's answers are read, so the wait is long enough.
    const WAIT: Duration = Duration::from_secs(60);

    fn script(name: &str, body: &str) -> PathBuf {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("hc-unit-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("hc");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// A program that is not hc is refused as a context error (exit 3), and the fix names where hc goes.
    #[test]
    fn a_program_that_is_not_hc_is_refused_with_where_hc_goes() {
        let p = script("nothc", "echo 'other 1.0'");
        let mut l = crate::ledger::Ledger::open(&p.parent().unwrap().join("state")).unwrap();
        let env = Env::from_pairs([(names::env_var(names::HC_BIN), p.display().to_string())]);
        let f = check(&mut l, &env).unwrap_err();
        assert_eq!(f.code.exit(), 3, "{}", f.msg);
        assert!(f.fix.contains(names::HC_BIN_REL), "{}", f.fix);
        std::fs::remove_dir_all(p.parent().unwrap()).ok();
    }

    #[test]
    fn hidden_finished_terminal_is_gone() {
        let t = serde_json::json!({"name": "a", "state": "hidden_finished", "status": {"state": "working"}});
        assert_eq!(peer_of_terminal(&t, None), Peer::Gone);
        let t = serde_json::json!({"name": "a", "state": "live", "status": {"state": "working"}});
        assert_eq!(peer_of_terminal(&t, None), Peer::Working);
    }

    #[test]
    fn stderr_not_found_and_finished_are_gone_and_unknown_is_none() {
        let p = script(
            "nf",
            r#"echo '{"error":{"kind":"not_found","message":"no terminal"}}' >&2; exit 3"#,
        );
        assert_eq!(get_peer_within(&p, "x", None, WAIT), Some(Peer::Gone));
        assert_eq!(is_live_within(&p, "x", WAIT), Some(false));
        std::fs::remove_dir_all(p.parent().unwrap()).ok();
        {
            let p = script(
                "fin",
                r#"echo '{"error":{"kind":"finished"}}' >&2; exit 11"#,
            );
            assert_eq!(get_peer_within(&p, "x", None, WAIT), Some(Peer::Gone));
            std::fs::remove_dir_all(p.parent().unwrap()).ok();
            let p = script("oth", "echo boom >&2; exit 1");
            assert_eq!(get_peer_within(&p, "x", None, WAIT), None);
            std::fs::remove_dir_all(p.parent().unwrap()).ok();
        }
    }

    #[test]
    fn big_stderr_does_not_hang_and_stdout_error_still_read() {
        let p = script(
            "big",
            r#"head -c 300000 /dev/zero | tr '\0' x >&2; echo '{"error":{"kind":"not_found"}}'; exit 3"#,
        );
        assert_eq!(get_peer_within(&p, "x", None, WAIT), Some(Peer::Gone));
        std::fs::remove_dir_all(p.parent().unwrap()).ok();
    }

    /// An hc that does not return within the limit is stopped: exit 13 for a call and for the start check's run.
    #[test]
    fn hc_past_its_limit_is_exit_13() {
        let p = script("slow", "exec sleep 30");
        let limit = Duration::from_millis(200);
        let called = call(&p, &["ls"], limit).map(|_| ());
        let ran = run(&p, "--version", limit).map(|_| ());
        std::fs::remove_dir_all(p.parent().unwrap()).ok();
        assert_eq!(called.map_err(|f| f.code), Err(Code::External));
        assert_eq!(ran.map_err(|f| f.code), Err(Code::External));
    }

    #[test]
    fn real_exit_10_is_status_mismatch_read_from_stderr() {
        let p = script(
            "mm",
            r#"echo '{"error":{"hint":"nothing was typed","kind":"status_mismatch","message":"t1bd is done, not idle"}}' >&2; exit 10"#,
        );
        assert_eq!(send_if_idle(&p, "x", "hi"), SendOutcome::Mismatch);
        std::fs::remove_dir_all(p.parent().unwrap()).ok();
    }

    #[test]
    fn failure_without_kind_says_what_was_seen() {
        let p = script("nokind", "echo 'core is restarting' >&2; exit 10");
        let SendOutcome::Failed(why) = send_if_idle(&p, "x", "hi") else {
            panic!("Failed without a kind");
        };
        assert!(why.contains("exit Some(10)"), "{why}");
        assert!(why.contains("stderr"), "{why}");
        assert!(why.contains("core is restarting"), "{why}");
        assert!(!why.contains("unknown reason"), "{why}");
        std::fs::remove_dir_all(p.parent().unwrap()).ok();
        let p = script("empty", "exit 10");
        let SendOutcome::Failed(why) = send_if_idle(&p, "x", "hi") else {
            panic!("Failed without a kind");
        };
        assert!(why.contains("stderr and stdout are both empty"), "{why}");
        std::fs::remove_dir_all(p.parent().unwrap()).ok();
    }
}
