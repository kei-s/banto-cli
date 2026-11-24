//! Checking what hc (Herdr) is. It is called by the absolute path decided in this order: `BANTO_HC_BIN` (for tests),
//! `hc_bin` of the config, `$HOME/.local/bin/hc` (when it exists), `hc` on PATH.
//!
//! On first use (once per process) it checks that `hc --version` starts with `hc ` and that the methods of `hc schema`
//! (OpenRPC) have `events.subscribe` and send. The result is kept in the ledger meta, keyed by the real path (realpath)
//! and mtime; when they are the same, later calls do not run hc (for the 100 ms of hooks). Delivery (`src/deliver.rs`)
//! and the watcher (`src/hook.rs`) call hc through [`call`], [`get_peer`] and [`send_if_idle`].

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::config::Config;
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::ledger::Ledger;
use crate::names::{self, BIN};

/// The time limit of an hc call.
pub const HC_TIMEOUT: Duration = Duration::from_secs(2);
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
            "reinstall Herdr and point {} at hc (check with {BIN} doctor)",
            names::HC_BIN_REL
        ),
    )
}

fn run(path: &Path, arg: &str) -> Res<String> {
    let mut child = Command::new(path)
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            Fail::new(
                Code::External,
                format!("cannot start {} {arg}: {e}", path.display()),
                "check where hc is and that it is executable",
            )
        })?;
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(o) = stdout.as_mut() {
            let _ = o.read_to_end(&mut s);
        }
        s
    });
    let start = Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if start.elapsed() > HC_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Fail::new(
                Code::External,
                format!(
                    "{} {arg} did not return within {:?}",
                    path.display(),
                    HC_TIMEOUT
                ),
                "check that Herdr is running",
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let out = reader.join().unwrap_or_default();
    if !status.success() {
        return Err(Fail::new(
            Code::External,
            format!("{} {arg} failed ({status})", path.display()),
            "check that Herdr is running",
        ));
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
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
    let info = check_uncached(ledger, &path)?;
    if let Ok(mut g) = CHECKED.lock() {
        *g = Some(info.clone());
    }
    Ok(info)
}

fn check_uncached(ledger: &mut Ledger, path: &Path) -> Res<HcInfo> {
    let real = std::fs::canonicalize(path).map_err(|_| {
        Fail::context(
            format!("no hc: {}", path.display()),
            format!(
                "install Herdr (it goes to $HOME/{}), or set config {} or put {} on PATH. Check with {BIN} doctor \
                 (in tests, a fake hc in {})",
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
    let version = run(path, "--version")?.trim().to_string();
    if !version.starts_with("hc ") {
        return Err(not_hc(
            path,
            &real,
            &format!("--version does not start with \"hc \" ({version})"),
        ));
    }
    let schema = run(path, "schema")?;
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

/// The most it reads (the rest is read and dropped; it reads to the end so that the child does not block on its writes).
const READ_CAP: usize = 64 * 1024;

fn read_capped(r: Option<impl std::io::Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(mut o) = r {
            let mut buf = [0u8; 4096];
            while let Ok(n) = o.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let room = READ_CAP.saturating_sub(s.len());
                s.extend_from_slice(&buf[..n.min(room)]);
            }
        }
        s
    })
}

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
    let reader = read_capped(child.stdout.take());
    let err_reader = read_capped(child.stderr.take());
    let start = Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Fail::new(
                Code::External,
                format!(
                    "{} {} did not return within {:?}",
                    path.display(),
                    args.first().copied().unwrap_or(""),
                    timeout
                ),
                "check that Herdr is running",
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let out = reader.join().unwrap_or_default();
    let err = err_reader.join().unwrap_or_default();
    Ok(Called {
        code: status.code(),
        stdout: String::from_utf8_lossy(&out).into_owned(),
        stderr: String::from_utf8_lossy(&err).into_owned(),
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
    /// The turn ended: hc `done` or `error` (a Claude that ended its turn is `done`. docs/probes/hc-send-exit10.md)
    Done,
    /// No status (the terminal does not report to 7501; live worker terminals are like this)
    Other,
}

impl Peer {
    /// The word written in terms.status and deliveries.peer_status.
    pub fn word(self) -> &'static str {
        match self {
            Peer::Idle => "idle",
            Peer::Working => "working",
            Peer::Blocked => "blocked",
            Peer::Gone => "gone",
            Peer::Done => "done",
            Peer::Other => "other",
        }
    }

    /// hc says the terminal is not working and not waiting (idle, or the turn ended: done, error). [`Peer::Other`]
    /// (no status) is not idle by itself: whether an awaiting worker stopped is decided by
    /// [`crate::wait::worker_stopped_since`]
    pub fn is_idle_like(self) -> bool {
        matches!(self, Peer::Idle | Peer::Done)
    }

    /// Delivery may send to it (idle, the turn ended, or no status; hc refuses a blocked one itself)
    pub fn takes_send(self) -> bool {
        matches!(self, Peer::Idle | Peer::Done | Peer::Other)
    }

    pub fn from_word(w: &str) -> Option<Peer> {
        Some(match w {
            "idle" => Peer::Idle,
            "working" => Peer::Working,
            "blocked" => Peer::Blocked,
            "gone" | "finished" => Peer::Gone,
            "done" | "error" => Peer::Done,
            // an older "other" also meant done and error; read it as no status
            "other" => Peer::Other,
            _ => return None,
        })
    }
}

/// Reads the state from an hc Terminal (`hc get --json`, the data of events, the items of a snapshot).
pub fn peer_of_terminal(t: &serde_json::Value) -> Peer {
    if t.get("state")
        .and_then(|s| s.as_str())
        .is_some_and(is_finished_state)
        || t.get("finished_ms").is_some_and(|v| !v.is_null())
    {
        return Peer::Gone;
    }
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

/// Whether the state of a terminal means it ended (`finished`, and `hidden_finished` of ended terminals that Herdr hid,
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
        let p = peer_of_terminal(t);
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
/// ledger).
pub fn get_peer(path: &Path, term: &str) -> Option<Peer> {
    get_peer_within(path, term, GET_TIMEOUT)
}

/// [`get_peer`] with the wait passed in (unit tests use it; production uses [`GET_TIMEOUT`]).
fn get_peer_within(path: &Path, term: &str, timeout: Duration) -> Option<Peer> {
    let c = call(path, &["get", term, "--json"], timeout).ok()?;
    if c.code == Some(0) {
        return c.json().map(|v| peer_of_terminal(&v));
    }
    match c.error_kind().as_deref() {
        Some("not_found" | "finished") => Some(Peer::Gone),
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

/// `hc send --if idle <t> <text> --json` (never `--force`). A Claude that ended its turn is `done` in hc, and
/// `--if idle` then exits 10 (status_mismatch) and types nothing. Use [`send_plain`] for a recipient that is done.
pub fn send_if_idle(path: &Path, term: &str, text: &str) -> SendOutcome {
    send_with(path, &["send", "--if", "idle", "--json", term, text])
}

/// `hc send <t> <text> --json` (neither `--if` nor `--force`). hc refuses when it waits for a permission (blocked), and
/// with a person's draft it waits up to 60 seconds from the last key. It pastes after any text left in the input box and
/// presses Enter, so check the input box before calling ([`input_box_state`]).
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

/// `hc keys <t> ctrl+u` (clears Claude Code's input box to the start of the line; the hc state does not change). True when
/// pressed.
pub fn clear_input(path: &Path, term: &str) -> bool {
    call(path, &["keys", "--json", term, "ctrl+u"], KEYS_TIMEOUT).is_ok_and(|c| c.code == Some(0))
}

/// A line of only box-drawing characters (above and below Claude Code's input box).
fn is_rule(line: &str) -> bool {
    let t = line.trim();
    t.chars().count() >= 3 && t.chars().all(|c| c == '─')
}

/// What the input box on the screen holds ([`input_box_state`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputBox {
    /// no two rules (not Claude Code's input screen: the trust prompt, a plain shell, …)
    Missing,
    /// the content of the input box (empty for an empty box; the faint example `Try "…"` right after start is empty too)
    Text(String),
    /// the text between the two rules does not start with `❯` (the `!` of bash mode, …) or is empty; it holds the text
    /// between the rules
    Unreadable(String),
}

/// Reads the input box from Claude Code's screen (between the last two rules, its first line starting with `❯`). Wrapped
/// lines are joined with their spaces squeezed.
pub fn input_box_state(screen: &str) -> InputBox {
    let lines: Vec<&str> = screen.lines().collect();
    let rules: Vec<usize> = (0..lines.len()).filter(|&i| is_rule(lines[i])).collect();
    let [.., a, b] = rules.as_slice() else {
        return InputBox::Missing;
    };
    let body = &lines[a + 1..*b];
    let raw = body.iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ");
    let Some(first) = body.first().and_then(|l| l.trim_start().strip_prefix('❯')) else {
        return InputBox::Unreadable(raw);
    };
    let mut text = first.trim().to_string();
    for l in &body[1..] {
        text.push_str(l.trim());
    }
    let example = text
        .strip_prefix("Try \"")
        .and_then(|r| r.strip_suffix('"'))
        .is_some_and(|inner| !inner.is_empty() && !inner.contains('"'));
    if example {
        return InputBox::Text(String::new());
    }
    InputBox::Text(text)
}

/// Whether the terminal is live (None when hc does not answer).
pub fn is_live(path: &Path, term: &str) -> Option<bool> {
    is_live_within(path, term, GET_TIMEOUT)
}

/// [`is_live`] with the wait passed in (unit tests use it; production uses [`GET_TIMEOUT`]).
fn is_live_within(path: &Path, term: &str, timeout: Duration) -> Option<bool> {
    get_peer_within(path, term, timeout).map(|p| p != Peer::Gone)
}

/// The names of the live terminals of `hc ls --json --label <k=v>` (exit 13 when hc does not answer).
pub fn live_with_label(path: &Path, label: &str) -> Res<Vec<String>> {
    let c = call(path, &["ls", "--json", "--label", label], GET_TIMEOUT)?;
    if c.code != Some(0) {
        return Err(Fail::new(
            Code::External,
            format!("hc ls --label {label} failed (exit {:?})", c.code),
            "check that Herdr is running",
        ));
    }
    let v = c.json().ok_or_else(|| {
        Fail::new(
            Code::External,
            "hc ls output is not JSON",
            "check the Herdr version (bnt doctor)",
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
            "check that Herdr is running, then run the same command again",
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

/// Starts `hc events --json` (stdout piped, stdin and stderr null). None when it cannot start.
pub fn spawn_events(path: &Path) -> Option<std::process::Child> {
    Command::new(path)
        .args(["events", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// Stops and removes a terminal (`hc kill`, then `hc rm`). A missing or stopped one counts as success.
pub fn kill_and_rm(path: &Path, term: &str) -> Res<()> {
    let k = kill(path, term)?;
    if k.code != Some(0) && !matches!(k.error_kind().as_deref(), Some("not_found" | "finished")) {
        return Err(Fail::new(
            Code::External,
            format!("hc kill {term} failed (exit {:?})", k.code),
            "check that Herdr is running, then run the same command again",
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
        assert_eq!(peer_of_terminal(&t), Peer::Gone);
        let t = serde_json::json!({"name": "a", "state": "live", "status": {"state": "working"}});
        assert_eq!(peer_of_terminal(&t), Peer::Working);
    }

    #[test]
    fn stderr_not_found_and_finished_are_gone_and_unknown_is_none() {
        let p = script(
            "nf",
            r#"echo '{"error":{"kind":"not_found","message":"no terminal"}}' >&2; exit 3"#,
        );
        assert_eq!(get_peer_within(&p, "x", WAIT), Some(Peer::Gone));
        assert_eq!(is_live_within(&p, "x", WAIT), Some(false));
        std::fs::remove_dir_all(p.parent().unwrap()).ok();
        {
            let p = script(
                "fin",
                r#"echo '{"error":{"kind":"finished"}}' >&2; exit 11"#,
            );
            assert_eq!(get_peer_within(&p, "x", WAIT), Some(Peer::Gone));
            std::fs::remove_dir_all(p.parent().unwrap()).ok();
            let p = script("oth", "echo boom >&2; exit 1");
            assert_eq!(get_peer_within(&p, "x", WAIT), None);
            std::fs::remove_dir_all(p.parent().unwrap()).ok();
        }
    }

    #[test]
    fn big_stderr_does_not_hang_and_stdout_error_still_read() {
        let p = script(
            "big",
            r#"head -c 300000 /dev/zero | tr '\0' x >&2; echo '{"error":{"kind":"not_found"}}'; exit 3"#,
        );
        assert_eq!(get_peer_within(&p, "x", WAIT), Some(Peer::Gone));
        std::fs::remove_dir_all(p.parent().unwrap()).ok();
    }

    /// The screen of a real Claude Code 2.1.325 (`hc read` of hc 0.1.21).
    const SCREEN_EMPTY: &str = "\n ▐▛███▛█   Claude Code v2.1.325\n❯ <hc from=\"t1b9 x\">reply with just: ok1</hc>\n\n⏺ ok1\n\n✻ Churned for 2s · done 15:04\n\n────────────────────\n❯ \n────────────────────\n  ⏵⏵ auto mode on (shift+tab to cycle)\n";

    #[test]
    fn input_box_reads_between_the_last_two_rules() {
        assert_eq!(input_box_state(SCREEN_EMPTY), InputBox::Text(String::new()));
        let draft = SCREEN_EMPTY.replace("❯ \n─", "❯ hello\n─");
        assert_eq!(input_box_state(&draft), InputBox::Text("hello".into()));
        // wrapped
        let wrapped = SCREEN_EMPTY.replace(
            "❯ \n─",
            "❯ bnt messages: answer 1, request 2\n  . read with bnt inbox\n─",
        );
        assert_eq!(
            input_box_state(&wrapped),
            InputBox::Text("bnt messages: answer 1, request 2. read with bnt inbox".into())
        );
        // the faint example right after start is empty
        let fresh = SCREEN_EMPTY.replace("❯ \n─", "❯ Try \"fix lint errors\"\n─");
        assert_eq!(input_box_state(&fresh), InputBox::Text(String::new()));
        // no input box (the trust prompt, a plain shell)
        assert_eq!(
            input_box_state(" ❯ No, exit\n   Yes, I trust this folder\n"),
            InputBox::Missing
        );
        assert_eq!(input_box_state("$ ls\n"), InputBox::Missing);
        assert!(matches!(
            input_box_state("──────\nfoo\n──────\n"),
            InputBox::Unreadable(_)
        ));
    }

    #[test]
    fn input_box_try_quote_alone_does_not_panic() {
        // `Try "` is 5 bytes; cutting it out as the example form (`Try "…"`) would give a reversed range
        for t in ["Try \"", "Try \"\"", "Try \"x"] {
            let screen = SCREEN_EMPTY.replace("❯ \n─", &format!("❯ {t}\n─"));
            assert_eq!(input_box_state(&screen), InputBox::Text(t.into()), "{t}");
        }
    }

    #[test]
    fn input_box_without_prompt_mark_is_unreadable() {
        // a line between the two rules that does not start with ❯ (the `!` of bash mode, …) cannot be read (do not send)
        let bang = SCREEN_EMPTY.replace("❯ \n─", "! ls\n─");
        assert!(matches!(input_box_state(&bang), InputBox::Unreadable(_)));
        let empty = SCREEN_EMPTY.replace("❯ \n", "");
        assert!(matches!(input_box_state(&empty), InputBox::Unreadable(_)));
        // a screen without rules has no input box (send as before)
        assert_eq!(input_box_state("$ ls\n"), InputBox::Missing);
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
