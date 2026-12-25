//! The permission prompts of the agents in the ledger (table perms): one row per prompt that a hook of a lead, worker or
//! reviewer waits on, so that the user can answer it on the screen (the `ui` role) as well as in the terminal.
//!
//! - This module is the only place that reads and writes the rows and the private files. Every write of a row is one of
//!   [`open`], [`answer`], [`mark_delivered`], [`mark_ran`], [`mark_told`], [`mark_covered`], [`set_deadline`] and [`close`],
//!   and puts its line in events (none for `ran`, `mark_covered` and the deadline). The commands are in src/cli/perm.rs, the hooks in src/hook/permission.rs
//! - What an agent or a person wrote freely (the tool input, the description, the text of the terminal screen, the deny
//!   reason) is only in the private files under `perms/` ([`names::PERMS_DIR`]): never in the ledger, the events, the
//!   backups or `status --json`. The ledger has the name of the tool and of the command ([`summary`]) and hashes mixed
//!   with a random salt
//! - A row waits only while its hook runs ([`hook_alive`]): the pid and the start time, because the system gives the pid
//!   of an ended process to another one
//! - Why a row no longer waits is decided in one place ([`stale`]); [`waiting`] (the reads) and [`clean`] (the writes)
//!   use it
//! - A permission answer is not an approval: no approval is read from this table or its events

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::context::Role;
use crate::error::{Code, Fail, Reason, Res};
use crate::ledger::Ledger;
use crate::message;
use crate::names::{self, BIN};
use crate::{sha, sys, timefmt};

crate::word::word_enum! {
    /// `perms.state` (the words of the CHECK of the table).
    pub enum PermState {
        /// the hook waits for an answer
        Open => "open",
        Allowed => "allowed",
        Denied => "denied",
        /// over without an answer, or with one that did not reach the agent ([`ClosedWhy`])
        Closed => "closed",
    }
}

crate::word::word_enum! {
    /// `perms.closed_why`: why a row closed.
    pub enum ClosedWhy {
        /// the user answered in the terminal
        Terminal => "terminal",
        /// the waiting hook ended (also when the user said no in the terminal)
        HookGone => "hook-gone",
        /// the countdown on the terminal screen ended and the agent denied by itself
        AutoDenied => "auto-denied",
        /// the hook waited as long as it may
        Timeout => "timeout",
        AgentGone => "agent-gone",
        /// the turn ended, or the agent got new input
        TurnEnded => "turn-ended",
        /// the job is held or done
        JobEnded => "job-ended",
        /// an approval gate of bnt stops the call
        Gate => "gate",
        /// answered, and the hook ended before it took the answer
        Undelivered => "undelivered",
        /// `[permission] ui` was turned off
        SwitchedOff => "switched-off",
    }
}

crate::word::word_enum! {
    /// What the user answered.
    pub enum Decision {
        Allow => "allow",
        Deny => "deny",
    }
}

crate::word::word_enum! {
    /// `why` of the event `perm-tell`: why the banto was told of a prompt.
    pub enum ToldWhy {
        /// nobody looks at the screen
        Unseen => "unseen",
        /// the screen reads, and nobody answers
        Unanswered => "unanswered",
        /// the same, sooner because the agent denies by itself soon
        Countdown => "countdown",
        /// the hook stopped waiting, and the terminal still waits
        Ended => "ended",
        /// the hook was killed before it told, and the terminal still waits
        Killed => "killed",
        /// the notice of the Notification hook named the role that waits
        Notified => "notification",
    }
}

impl ToldWhy {
    /// Whether the prompt `p` still needs the banto for this reason (never after an answer).
    fn holds(self, p: &Perm) -> bool {
        match self {
            ToldWhy::Unseen | ToldWhy::Unanswered | ToldWhy::Countdown => {
                p.state == PermState::Open
            }
            ToldWhy::Ended => matches!(
                p.closed_why,
                Some(ClosedWhy::Timeout | ClosedWhy::SwitchedOff)
            ),
            ToldWhy::Killed | ToldWhy::Notified => hook_lost(p),
        }
    }
}

impl Decision {
    /// The state of a row with this answer.
    const fn state(self) -> PermState {
        match self {
            Decision::Allow => PermState::Allowed,
            Decision::Deny => PermState::Denied,
        }
    }
}

impl PermState {
    /// The answer of a row in this state (none while it is open, and not told once it closed).
    const fn decision(self) -> Option<Decision> {
        match self {
            PermState::Allowed => Some(Decision::Allow),
            PermState::Denied => Some(Decision::Deny),
            PermState::Open | PermState::Closed => None,
        }
    }
}

crate::word::word_enum! {
    /// `perms.scope`: how far an answer goes.
    pub enum Scope {
        /// this one call
        Once => "once",
        /// the same command for the rest of the job (no row can be answered with it yet: [`SCOPES`])
        Job => "job",
    }
}

/// The scopes a row can be answered for.
const SCOPES: &[Scope] = &[Scope::Once];

/// The longest tool input (bytes of its JSON text) that may be allowed on the screen: a longer one is not read to its end
/// before the button is pressed.
pub const VIEW_MAX: i64 = 64 * 1024;
/// The longest deny reason (bytes).
pub const REASON_MAX: usize = 16 * 1024;
/// The longest `--from` (characters).
const FROM_MAX: usize = 100;
/// The longest command name in a summary (characters).
const COMMAND_NAME_MAX: usize = 32;
/// How long [`wait_delivered`] waits between two reads.
const DELIVERED_STEP: Duration = Duration::from_millis(50);

/// Who answered, as the screen says (bnt cannot check it): `local`, `tailnet` or `tailnet:<login>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsweredFrom(String);

impl AnsweredFrom {
    pub fn parse(s: &str) -> Option<AnsweredFrom> {
        let known = match s.split_once(':') {
            None => matches!(s, "local" | "tailnet"),
            Some(("tailnet", login)) => {
                !login.is_empty() && !login.chars().any(|c| c.is_whitespace() || c.is_control())
            }
            Some(_) => false,
        };
        (known && s.chars().count() <= FROM_MAX).then(|| AnsweredFrom(s.to_string()))
    }
}

/// One permission prompt.
#[derive(Debug, Clone)]
pub struct Perm {
    pub id: i64,
    pub at: i64,
    pub expires_at: i64,
    pub job: String,
    /// The address of the role ([`Role::addr`]).
    pub role: String,
    pub term: String,
    pub cwd: String,
    pub session_id: String,
    /// The subagent that asks (None: the main conversation).
    pub agent_id: Option<String>,
    pub agent_pid: Option<i64>,
    pub hook_pid: i64,
    /// [`sys::proc_started`] of the hook.
    pub hook_started: i64,
    pub tool: String,
    pub summary: String,
    pub hash: String,
    /// The length of the tool input (its canonical JSON text).
    pub bytes: i64,
    /// What "the same command" is ([`rule_key`]).
    pub rule_key: String,
    pub state: PermState,
    pub scope: Option<Scope>,
    pub rule_id: Option<i64>,
    pub answered_at: Option<i64>,
    pub answered_from: Option<String>,
    pub delivered_at: Option<i64>,
    pub ran_at: Option<i64>,
    pub closed_at: Option<i64>,
    pub closed_why: Option<ClosedWhy>,
    /// When the countdown on the terminal screen ends.
    pub deadline_at: Option<i64>,
    pub told_at: Option<i64>,
}

/// The columns [`row`] reads.
const COLS: &str = "id, at, expires_at, job, role, term, cwd, session_id, agent_id, agent_pid, hook_pid, hook_started, tool, summary, hash, bytes, rule_key, state, scope, rule_id, answered_at, answered_from, delivered_at, ran_at, closed_at, closed_why, deadline_at, told_at";

/// The rows still to settle: open, or answered and not taken by the hook (the terms of the index perms_unsettled).
const UNSETTLED: &str = "delivered_at IS NULL AND closed_at IS NULL";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Perm> {
    Ok(Perm {
        id: r.get(0)?,
        at: r.get(1)?,
        expires_at: r.get(2)?,
        job: r.get(3)?,
        role: r.get(4)?,
        term: r.get(5)?,
        cwd: r.get(6)?,
        session_id: r.get(7)?,
        agent_id: r.get(8)?,
        agent_pid: r.get(9)?,
        hook_pid: r.get(10)?,
        hook_started: r.get(11)?,
        tool: r.get(12)?,
        summary: r.get(13)?,
        hash: r.get(14)?,
        bytes: r.get(15)?,
        rule_key: r.get(16)?,
        state: r.get(17)?,
        scope: r.get(18)?,
        rule_id: r.get(19)?,
        answered_at: r.get(20)?,
        answered_from: r.get(21)?,
        delivered_at: r.get(22)?,
        ran_at: r.get(23)?,
        closed_at: r.get(24)?,
        closed_why: r.get(25)?,
        deadline_at: r.get(26)?,
        told_at: r.get(27)?,
    })
}

impl Perm {
    pub fn label(&self) -> String {
        fmt_id(self.id)
    }

    /// Whether nothing is left to do for it: the hook took the answer, or it closed.
    fn settled(&self) -> bool {
        self.delivered_at.is_some() || self.closed_at.is_some()
    }
}

pub fn fmt_id(id: i64) -> String {
    format!("{}{id}", names::PERM_ID_PREFIX)
}

/// Takes `p12` only (to tell `show p<N>` apart from a job and a message).
pub fn parse_id(s: &str) -> Option<i64> {
    let d = s.strip_prefix(names::PERM_ID_PREFIX)?;
    if !d.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    d.parse().ok()
}

pub(crate) fn no_perm(id: i64) -> Fail {
    Fail::new(
        Code::Unanswerable,
        format!("no permission prompt {}", fmt_id(id)),
        format!("see the IDs with {BIN} {} list --all", names::PERM_CMD),
    )
    .with_reason(Reason::NoPerm)
}

// ---------------------------------------------------------------- what the ledger may hold of a tool call

/// The name of the tool and, for Bash, of the command (`Bash: gh`): the only words of a call that reach the ledger.
pub fn summary(tool: &str, input: &Value) -> String {
    let name = (tool == "Bash")
        .then(|| input["command"].as_str())
        .flatten()
        .and_then(command_name);
    match name {
        Some(n) => format!("{tool}: {n}"),
        None => tool.to_string(),
    }
}

/// What ends a word for the shell. Every other white space is part of the word.
fn ends_word(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n')
}

/// The characters of a command name.
fn in_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}

/// The name of the first command of a Bash line, without its folder. This keeps secrets out of the ledger: the line is
/// read only while every character is a known plain one, and anything else gives None, so that no part of a value or of
/// a path is taken for a name.
fn command_name(command: &str) -> Option<&str> {
    let mut rest = command.trim_start_matches(ends_word);
    while let Some(after) = after_assignment(rest) {
        rest = after.trim_start_matches(ends_word);
    }
    let word = rest.split(ends_word).next()?;
    let mut left = word;
    while let Some(c) = left.chars().next() {
        left = match c {
            '$' => after_variable(left)?,
            c if in_name(c) || matches!(c, '/' | '~' | '@' | '+') => &left[1..],
            _ => return None,
        };
    }
    let name = word.rsplit('/').next()?;
    ((1..=COMMAND_NAME_MAX).contains(&name.len()) && name.chars().all(in_name)).then_some(name)
}

/// The text after a leading `$NAME` or `${NAME}`. None for every other use of `$`.
fn after_variable(s: &str) -> Option<&str> {
    let s = s.strip_prefix('$')?;
    let (braced, s) = match s.strip_prefix('{') {
        Some(s) => (true, s),
        None => (false, s),
    };
    if !s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        return None;
    }
    let after = s.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
    if braced {
        after.strip_prefix('}')
    } else {
        Some(after)
    }
}

/// The text after a leading `NAME=value` word. None when there is none, or when its value has anything but plain
/// characters, variables and simply quoted text (the command word then has the `=`, which no command name has).
fn after_assignment(s: &str) -> Option<&str> {
    let (name, mut rest) = s.split_once('=')?;
    let mut cs = name.chars();
    if !cs
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        || !cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    let mut quoted = false;
    while let Some(c) = rest.chars().next() {
        rest = match c {
            '"' => {
                quoted = !quoted;
                &rest[1..]
            }
            '$' => after_variable(rest)?,
            '`' | '\\' => return None,
            _ if quoted => &rest[c.len_utf8()..],
            '\'' => rest[1..].split_once('\'')?.1,
            _ if ends_word(c) => return Some(rest),
            _ if in_name(c) || matches!(c, '/' | '~' | '@' | '+' | ':' | ',' | '=' | '%') => {
                &rest[1..]
            }
            _ => return None,
        };
    }
    (!quoted).then_some(rest)
}

/// The hash of a call, which the screen gives back with the answer: the salt, the tool and its input. The salt keeps a
/// short command from being guessed from the ledger. The keys of a JSON object are sorted, so the text is canonical.
fn call_hash(salt: &str, tool: &str, input: &Value) -> String {
    sha::hex(json!([salt, tool, input]).to_string().as_bytes())
}

/// The key of "the same command": for Bash the command, the folder and how it runs (not its description or timeout), for
/// another tool the whole input and the folder.
fn rule_key(salt: &str, tool: &str, input: &Value, cwd: &str) -> String {
    let what = if tool == "Bash" {
        json!({
            "command": input["command"],
            "cwd": cwd,
            "unsandboxed": input["dangerouslyDisableSandbox"] == json!(true),
            "background": input["run_in_background"] == json!(true),
        })
    } else {
        json!({"input": input, "cwd": cwd})
    };
    sha::hex(json!([salt, tool, what]).to_string().as_bytes())
}

// ---------------------------------------------------------------- the private files

/// `p<N>.json`: what the card shows of a prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Private {
    /// The tool input in full.
    pub input: Value,
    /// The reason for the prompt, read from the terminal screen ([`set_screen`]).
    #[serde(default)]
    pub screen: Option<String>,
}

impl Private {
    /// The description the agent gave with the call.
    pub fn description(&self) -> Option<&str> {
        self.input["description"].as_str()
    }
}

fn dir(root: &Path) -> PathBuf {
    root.join(names::PERMS_DIR)
}

fn private_path(root: &Path, id: i64) -> PathBuf {
    dir(root).join(format!("{}.json", fmt_id(id)))
}

fn reason_path(root: &Path, id: i64) -> PathBuf {
    dir(root).join(format!("{}.reason", fmt_id(id)))
}

/// Writes a file that only this user can read (0600), in the folder that only this user can enter (0700), whatever the
/// umask is.
fn write_file(root: &Path, path: &Path, text: &str) -> Res<()> {
    let d = dir(root);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&d)?;
    fs::set_permissions(&d, fs::Permissions::from_mode(0o700))?;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    f.set_permissions(fs::Permissions::from_mode(0o600))?;
    f.write_all(text.as_bytes())?;
    Ok(())
}

/// The name a file of a prompt has while it is written (`p12.json.<pid>-<n>.tmp`): no two writers share one, and
/// [`files`] knows it, so one that a dead process left goes with the other files of the prompt.
fn tmp_path(path: &Path) -> PathBuf {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    path.with_added_extension(format!("{}-{n}.tmp", std::process::id()))
}

/// Writes a file of a prompt whole under another name and renames it, so a reader sees the old text or the new one.
fn write_private(root: &Path, path: &Path, text: &str) -> Res<()> {
    let tmp = tmp_path(path);
    write_file(root, &tmp, text)?;
    Ok(fs::rename(&tmp, path)?)
}

/// The text of a private file (None when it is not there).
fn read_if_there(path: &Path) -> Res<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The private text of a prompt. None when it is missing or cannot be read.
pub fn read_private(root: &Path, id: i64) -> Option<Private> {
    let text = read_if_there(&private_path(root, id)).ok()??;
    serde_json::from_str(&text).ok()
}

/// Keeps the reason text read from the terminal screen with the prompt.
pub fn set_screen(root: &Path, id: i64, screen: &str) -> Res<()> {
    let Some(mut p) = read_private(root, id) else {
        return Ok(());
    };
    p.screen = Some(screen.to_string());
    write_private(root, &private_path(root, id), &serde_json::to_string(&p)?)
}

/// The deny reason (None when the user gave none).
pub fn read_reason(root: &Path, id: i64) -> Res<Option<String>> {
    read_if_there(&reason_path(root, id))
}

fn remove_if_there(path: &Path) -> Res<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        Ok(()) | Err(_) => Ok(()),
    }
}

/// Removes the private files of a prompt (its hook, after it gave the answer back; else [`clean`]).
pub fn remove_files(root: &Path, id: i64) -> Res<()> {
    for (of, path) in files(root)? {
        if of == id {
            remove_if_there(&path)?;
        }
    }
    Ok(())
}

/// The private files of the prompts, also the ones that were not written to the end ([`tmp_path`]).
fn files(root: &Path) -> Res<Vec<(i64, PathBuf)>> {
    let entries = match fs::read_dir(dir(root)) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out = Vec::new();
    for e in entries {
        let e = e?;
        let name = e.file_name();
        let id = name
            .to_str()
            .and_then(|n| match n.strip_suffix(".tmp") {
                Some(n) => n.rsplit_once('.').map(|(n, _)| n),
                None => Some(n),
            })
            .and_then(|n| {
                n.strip_suffix(".json")
                    .or_else(|| n.strip_suffix(".reason"))
            })
            .and_then(parse_id);
        out.extend(id.map(|id| (id, e.path())));
    }
    Ok(out)
}

/// The salt of the hashes, made once. It is written whole under another name and linked to its own, which fails when
/// another process was first, so everyone reads the same one.
fn salt(root: &Path) -> Res<String> {
    let path = dir(root).join(names::PERM_SALT_FILE);
    if let Some(s) = read_if_there(&path)? {
        return Ok(s);
    }
    let mut random = [0u8; 48];
    fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    let hex: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let (salt, name) = hex.split_at(64);
    let tmp = dir(root).join(format!("{}.{name}", names::PERM_SALT_FILE));
    write_file(root, &tmp, salt)?;
    let linked = fs::hard_link(&tmp, &path);
    remove_if_there(&tmp)?;
    match linked {
        Ok(()) => Ok(salt.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(fs::read_to_string(&path)?),
        Err(e) => Err(e.into()),
    }
}

// ---------------------------------------------------------------- reads

pub fn get(conn: &Connection, id: i64) -> Res<Option<Perm>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLS} FROM perms WHERE id=?1"),
            params![id],
            row,
        )
        .optional()?)
}

/// The rows whose hook may still be there: open, or answered and not taken by the hook. Oldest first.
pub fn unsettled(conn: &Connection) -> Res<Vec<Perm>> {
    let mut st = conn.prepare(&format!(
        "SELECT {COLS} FROM perms WHERE {UNSETTLED} ORDER BY id"
    ))?;
    let rows = st
        .query_map([], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Every row that appeared at or after `since`, newest first.
pub fn all(conn: &Connection, since: i64) -> Res<Vec<Perm>> {
    let mut st = conn.prepare(&format!(
        "SELECT {COLS} FROM perms WHERE at>=?1 ORDER BY id DESC"
    ))?;
    let rows = st
        .query_map(params![since], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// A tool call that ended, as the agent tells it.
#[derive(Debug, Clone, Copy)]
pub struct Ran<'a> {
    pub session_id: &'a str,
    pub agent_id: Option<&'a str>,
    pub tool: &'a str,
    pub input: &'a Value,
}

/// The prompt that a tool call that ended settles, among those of the same session, subagent, tool and input without
/// `ran_at`: the oldest one that no longer waits for an answer (answered, or closed for any reason), else the oldest open
/// one. The hook of a tool runs beside the agent and may come late, when the same call waits again: an open row that
/// stays too long is better than closing one that waits. So a denied row is not skipped either (the user may have said yes
/// in the terminal just as the deny went out). The input is hashed only when the session has a row without `ran_at`: this
/// runs after every tool call.
pub fn of_call(conn: &Connection, root: &Path, c: &Ran) -> Res<Option<Perm>> {
    const LEFT: &str = "session_id=?1 AND agent_id IS ?2 AND ran_at IS NULL";
    let any: bool = conn.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM perms WHERE {LEFT})"),
        params![c.session_id, c.agent_id],
        |r| r.get(0),
    )?;
    if !any {
        return Ok(None);
    }
    let hash = call_hash(&salt(root)?, c.tool, c.input);
    Ok(conn
        .query_row(
            &format!(
                "SELECT {COLS} FROM perms WHERE {LEFT} AND hash=?3 ORDER BY state=?4, id LIMIT 1"
            ),
            params![c.session_id, c.agent_id, hash, PermState::Open],
            row,
        )
        .optional()?)
}

/// The prompts of the main conversation of a session that are not settled: the ones that the end of its turn ends. The
/// prompt of a subagent ([`Perm::agent_id`]) may wait on after that.
pub fn of_turn(conn: &Connection, session_id: &str) -> Res<Vec<Perm>> {
    let mut rows = unsettled(conn)?;
    rows.retain(|p| p.session_id == session_id && p.agent_id.is_none());
    Ok(rows)
}

/// Whether the hook of the row still runs: a process with its pid that started when the hook did. Starts no process.
pub fn hook_alive(p: &Perm) -> bool {
    sys::proc_started(p.hook_pid) == Some(p.hook_started)
}

/// Whether the hook of the row ended before it settled the row, or the row closed for that. The user's no in the terminal
/// ends the hook too, so the prompt may be over.
fn hook_lost(p: &Perm) -> bool {
    match p.closed_why {
        Some(why) => matches!(why, ClosedWhy::HookGone | ClosedWhy::Undelivered),
        None => !p.settled() && !hook_alive(p),
    }
}

/// The oldest prompt that `of` picks and whose hook still waits for an answer or is about to give one.
pub fn live(conn: &Connection, of: impl Fn(&Perm) -> bool) -> Res<Option<Perm>> {
    Ok(unsettled(conn)?
        .into_iter()
        .find(|p| of(p) && hook_alive(p)))
}

/// The live prompt ([`live`]) of a terminal: its agent waits for an answer that the user can give on the screen.
pub fn live_in(conn: &Connection, term: &str) -> Res<Option<Perm>> {
    live(conn, |p| p.term == term)
}

/// The prompts of open jobs whose hook went before anybody told the banto, oldest first, while their agent runs. Another
/// command may have closed the row before ([`clean`], [`answer`]). Whether the terminal still waits is for hc to say; it
/// cannot for a subagent, so those are not here.
pub fn untold_lost(conn: &Connection) -> Res<Vec<Perm>> {
    let mut st = conn.prepare(&format!(
        "SELECT {COLS} FROM perms WHERE agent_id IS NULL AND told_at IS NULL
           AND (closed_why IN (?1, ?2) OR ({UNSETTLED})) ORDER BY id"
    ))?;
    let rows = st
        .query_map(params![ClosedWhy::HookGone, ClosedWhy::Undelivered], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for p in rows {
        if hook_lost(&p)
            && p.agent_pid.is_some_and(sys::pid_alive)
            && job_refusal(conn, &p.job)?.is_none()
        {
            out.push(p);
        }
    }
    Ok(out)
}

/// Why the job of a prompt takes no answer (held or done). None while it is open.
pub fn job_refusal(conn: &Connection, job: &str) -> Res<Option<Fail>> {
    Ok(match message::get_job(conn, job)? {
        Some(j) => message::require_open(&j).err(),
        None => Some(Fail::context(
            format!("job {job} is not in the ledger"),
            "nothing to do (the prompt cannot be answered)",
        )),
    })
}

/// Why a row that is not settled has nobody to answer any more. None while it waits. An answered row goes only when its
/// hook ended: a hook that runs still takes the answer.
pub fn stale(conn: &Connection, p: &Perm, now: i64) -> Res<Option<ClosedWhy>> {
    Ok(match p.state {
        PermState::Closed => None,
        PermState::Allowed | PermState::Denied => {
            (!hook_alive(p)).then_some(ClosedWhy::Undelivered)
        }
        PermState::Open if !hook_alive(p) => Some(ClosedWhy::HookGone),
        PermState::Open if job_refusal(conn, &p.job)?.is_some() => Some(ClosedWhy::JobEnded),
        PermState::Open if now >= p.expires_at => Some(ClosedWhy::Timeout),
        PermState::Open => None,
    })
}

/// The rows that wait for an answer now, oldest first; `only`: of this job.
pub fn waiting(conn: &Connection, only: Option<&str>, now: i64) -> Res<Vec<Perm>> {
    let mut out = Vec::new();
    for p in unsettled(conn)? {
        if p.state == PermState::Open
            && only.is_none_or(|j| p.job == j)
            && stale(conn, &p, now)?.is_none()
        {
            out.push(p);
        }
    }
    Ok(out)
}

/// Whether the whole tool input can be shown before it is allowed.
fn viewable(root: &Path, p: &Perm) -> bool {
    p.bytes <= VIEW_MAX && read_private(root, p.id).is_some()
}

/// `open_perms` of `status --json` ([`waiting`]).
pub fn open_json(conn: &Connection, root: &Path, only: Option<&str>, now: i64) -> Res<Value> {
    let items: Vec<Value> = waiting(conn, only, now)?
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "label": p.label(),
                "job": p.job,
                "role": p.role,
                "term": p.term,
                "tool": p.tool,
                "summary": p.summary,
                "hash": p.hash,
                "bytes": p.bytes,
                "viewable": viewable(root, p),
                "scopes": SCOPES,
                "at": p.at,
                "expires_at": p.expires_at,
                "deadline_at": p.deadline_at,
                "agent_id": p.agent_id,
            })
        })
        .collect();
    Ok(json!(items))
}

/// A row without private text (`perms[]` of `perm list --json`, `perm` of `perm answer --json`).
pub fn perm_json(p: &Perm) -> Value {
    json!({
        "id": p.id,
        "label": p.label(),
        "job": p.job,
        "role": p.role,
        "term": p.term,
        "tool": p.tool,
        "summary": p.summary,
        "hash": p.hash,
        "bytes": p.bytes,
        "state": p.state,
        "scope": p.scope,
        "at": p.at,
        "expires_at": p.expires_at,
        "deadline_at": p.deadline_at,
        "agent_id": p.agent_id,
        "answered_at": p.answered_at,
        "answered_from": p.answered_from,
        "delivered_at": p.delivered_at,
        "ran_at": p.ran_at,
        "closed_at": p.closed_at,
        "closed_why": p.closed_why,
        "told_at": p.told_at,
    })
}

/// `perm` of `show p<N> --json`: [`perm_json`], the folder, and while the row is open its private text (null after).
pub fn show_json(root: &Path, p: &Perm) -> Value {
    let text = (p.state == PermState::Open)
        .then(|| read_private(root, p.id))
        .flatten();
    let mut v = perm_json(p);
    v["cwd"] = json!(p.cwd);
    v["viewable"] = json!(p.bytes <= VIEW_MAX && text.is_some());
    v["input"] = json!(text.as_ref().map(|t| &t.input));
    v["description"] = json!(text.as_ref().and_then(Private::description));
    v["screen"] = json!(text.as_ref().and_then(|t| t.screen.as_deref()));
    v
}

// ---------------------------------------------------------------- writes (inside the caller's `BEGIN IMMEDIATE`)

/// The data of every event of a prompt. It holds no text that an agent or a person wrote.
fn event_data(p: &Perm) -> Value {
    json!({
        "id": p.id,
        "role": p.role,
        "tool": p.tool,
        "hash": p.hash,
        "decision": p.state.decision(),
        "scope": p.scope,
        "from": p.answered_from,
        "closed_why": p.closed_why,
    })
}

/// Writes the event of a change that was just made to row `id`.
fn event(conn: &Connection, id: i64, actor: &str, ev: &str) -> Res<()> {
    let p = get(conn, id)?.ok_or_else(|| no_perm(id))?;
    message::event(conn, Some(&p.job), actor, ev, &event_data(&p))?;
    Ok(())
}

/// A prompt that a hook is about to wait on.
#[derive(Debug, Clone, Copy)]
pub struct New<'a> {
    pub expires_at: i64,
    pub job: &'a str,
    pub role: &'a Role,
    pub term: &'a str,
    pub cwd: &'a str,
    pub session_id: &'a str,
    pub agent_id: Option<&'a str>,
    pub agent_pid: Option<u32>,
    /// The process that waits for the answer (the hook itself).
    pub hook_pid: u32,
    pub tool: &'a str,
    pub input: &'a Value,
}

/// none -> open: the row and its private file. Returns the ID.
pub fn open(conn: &Connection, root: &Path, n: &New, now: i64) -> Res<i64> {
    let hook_started = sys::proc_started(i64::from(n.hook_pid)).ok_or_else(|| {
        Fail::internal(format!(
            "cannot tell when the hook (pid {}) started",
            n.hook_pid
        ))
    })?;
    let salt = salt(root)?;
    conn.execute(
        "INSERT INTO perms(at, expires_at, job, role, term, cwd, session_id, agent_id, agent_pid, hook_pid, hook_started,
           tool, summary, hash, bytes, rule_key, state)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            now,
            n.expires_at,
            n.job,
            n.role.addr(),
            n.term,
            n.cwd,
            n.session_id,
            n.agent_id,
            n.agent_pid,
            n.hook_pid,
            hook_started,
            n.tool,
            summary(n.tool, n.input),
            call_hash(&salt, n.tool, n.input),
            crate::num::count_i64(n.input.to_string().len()),
            rule_key(&salt, n.tool, n.input, n.cwd),
            PermState::Open,
        ],
    )?;
    let id = conn.last_insert_rowid();
    let text = serde_json::to_string(&Private {
        input: n.input.clone(),
        screen: None,
    })?;
    write_private(root, &private_path(root, id), &text)?;
    event(conn, id, BIN, names::PERM_OPEN_EVENT)?;
    Ok(id)
}

/// What `bnt perm answer` asks for.
#[derive(Debug, Clone)]
pub struct Answer {
    pub id: i64,
    /// The hash of what the user saw.
    pub hash: String,
    pub decision: Decision,
    pub scope: Scope,
    pub from: Option<AnsweredFrom>,
    /// The deny reason, as the user wrote it.
    pub reason: Option<String>,
}

/// open -> allowed | denied. The rows that no longer wait are closed first ([`close_stale`]), so the state of the row
/// alone says whether it can be answered. A refusal is the inner error: the caller commits, and those closes stay.
/// `Ok(true)`: the row already has this answer (nothing written).
///
/// The deny reason is written before the commit, under the write lock: only the answer that wins writes it.
pub fn answer(conn: &Connection, root: &Path, a: &Answer, now: i64) -> Res<Result<bool, Fail>> {
    close_stale(conn, now)?;
    let Some(p) = get(conn, a.id)? else {
        return Ok(Err(no_perm(a.id)));
    };
    let label = p.label();
    if a.hash != p.hash {
        return Ok(Err(Fail::new(
            Code::Guard,
            format!("the hash is not the one of {label} (the answer is to something else)"),
            format!("read {label} again with {BIN} show {label} --json, then answer with its hash"),
        )
        .with_reason(Reason::PermHash)));
    }
    match p.state {
        PermState::Allowed | PermState::Denied => {
            if p.state == a.decision.state() && p.scope == Some(a.scope) {
                return Ok(Ok(true));
            }
            return Ok(Err(Fail::new(
                Code::Already,
                format!("{label} already has another answer ({})", p.state),
                "nothing to do (one answer only)",
            )
            .with_reason(Reason::Answered)));
        }
        PermState::Closed => {
            // the job itself says more than "closed", as long as it is held or done
            if p.closed_why == Some(ClosedWhy::JobEnded)
                && let Some(f) = job_refusal(conn, &p.job)?
            {
                return Ok(Err(f));
            }
            return Ok(Err(Fail::new(
                Code::Already,
                format!(
                    "{label} does not wait for an answer any more ({})",
                    p.closed_why.map_or("closed", ClosedWhy::as_str)
                ),
                "nothing to do (close the card)",
            )
            .with_reason(Reason::PermClosed)));
        }
        PermState::Open => {}
    }
    if !SCOPES.contains(&a.scope) {
        return Ok(Err(Fail::new(
            Code::Guard,
            format!("{label} cannot be answered with the scope {}", a.scope),
            format!("answer with --scope {}", Scope::Once),
        )
        .with_reason(Reason::PermScope)));
    }
    if a.decision == Decision::Allow && !viewable(root, &p) {
        return Ok(Err(Fail::new(
            Code::Unanswerable,
            format!("{label} cannot be allowed here: {BIN} cannot show the whole tool input"),
            "answer in the terminal, or deny it",
        )
        .with_reason(Reason::PermUnseen)));
    }
    // also without a reason: a file left by a write that did not commit is not this answer's
    match &a.reason {
        Some(r) => write_private(root, &reason_path(root, p.id), r)?,
        None => remove_if_there(&reason_path(root, p.id))?,
    }
    conn.execute(
        "UPDATE perms SET state=?2, scope=?3, answered_at=?4, answered_from=?5 WHERE id=?1",
        params![
            p.id,
            a.decision.state(),
            a.scope,
            now,
            a.from.as_ref().map(|f| f.0.as_str())
        ],
    )?;
    event(conn, p.id, &Role::Ui.addr(), names::PERM_ANSWER_EVENT)?;
    Ok(Ok(false))
}

/// allowed | denied -> delivered: the hook gave the answer to the agent. False when the row has no answer to deliver (not
/// answered, closed or delivered before).
pub fn mark_delivered(conn: &Connection, id: i64, now: i64) -> Res<bool> {
    let n = conn.execute(
        &format!(
            "UPDATE perms SET delivered_at=?2 WHERE id=?1 AND state IN (?3, ?4) AND {UNSETTLED}"
        ),
        params![id, now, PermState::Allowed, PermState::Denied],
    )?;
    if n == 0 {
        return Ok(false);
    }
    event(conn, id, BIN, names::PERM_DONE_EVENT)?;
    Ok(true)
}

/// The tool of the prompt ran. False when that was written before.
pub fn mark_ran(conn: &Connection, id: i64, now: i64) -> Res<bool> {
    let n = conn.execute(
        "UPDATE perms SET ran_at=?2 WHERE id=?1 AND ran_at IS NULL",
        params![id, now],
    )?;
    Ok(n > 0)
}

/// The banto is told of the prompt in the same write (src/permnotice.rs). None when it was told before, or when `why` does
/// not hold any more; else the row.
pub fn mark_told(conn: &Connection, id: i64, why: ToldWhy, now: i64) -> Res<Option<Perm>> {
    let Some(p) = get(conn, id)?.filter(|p| p.told_at.is_none() && why.holds(p)) else {
        return Ok(None);
    };
    conn.execute("UPDATE perms SET told_at=?2 WHERE id=?1", params![id, now])?;
    let mut data = event_data(&p);
    data["why"] = json!(why);
    message::event(conn, Some(&p.job), BIN, names::PERM_TELL_EVENT, &data)?;
    Ok(Some(p))
}

/// The notice of another prompt of the same terminal covers this one: it sends the user to that terminal. It is not told
/// again, and there is no `perm-tell` event, because no message is about it.
pub fn mark_covered(conn: &Connection, id: i64, now: i64) -> Res<()> {
    conn.execute(
        "UPDATE perms SET told_at=?2 WHERE id=?1 AND told_at IS NULL",
        params![id, now],
    )?;
    Ok(())
}

/// When the countdown read from the terminal screen ends (None: there is none, or it stopped).
pub fn set_deadline(conn: &Connection, id: i64, deadline_at: Option<i64>) -> Res<()> {
    conn.execute(
        "UPDATE perms SET deadline_at=?2 WHERE id=?1",
        params![id, deadline_at],
    )?;
    Ok(())
}

/// open | allowed | denied (not delivered) -> closed. False when the row is settled already. The private files stay
/// until [`clean`] or the hook removes them.
pub fn close(conn: &Connection, id: i64, why: ClosedWhy, now: i64) -> Res<bool> {
    let n = conn.execute(
        &format!(
            "UPDATE perms SET state=?2, closed_at=?3, closed_why=?4 WHERE id=?1 AND {UNSETTLED}"
        ),
        params![id, PermState::Closed, now, why],
    )?;
    if n == 0 {
        return Ok(false);
    }
    event(conn, id, BIN, names::PERM_CLOSE_EVENT)?;
    Ok(true)
}

/// The hook of the row stops waiting for `why`. An answer that came just before is not lost to it: when the hook goes on
/// running, the row stays and the hook takes the answer (false); when the hook or the agent ends, the row closes as
/// [`ClosedWhy::Undelivered`].
pub fn stop_waiting(conn: &Connection, id: i64, why: ClosedWhy, now: i64) -> Res<bool> {
    let why = match get(conn, id)?.map(|p| p.state) {
        Some(PermState::Open) => why,
        Some(PermState::Allowed | PermState::Denied)
            if matches!(why, ClosedWhy::HookGone | ClosedWhy::AgentGone) =>
        {
            ClosedWhy::Undelivered
        }
        Some(PermState::Allowed | PermState::Denied | PermState::Closed) | None => {
            return Ok(false);
        }
    };
    close(conn, id, why, now)
}

/// A tool call ended: its prompt ([`of_call`]) is marked as run, and closes when it was open (the user answered in the
/// terminal). The mark is on the closed row too, or it would take the end of the next prompt's tool. An answered row
/// counts also before `delivered_at` is written: the hook writes that after the agent got the answer, and a short tool may
/// end first.
pub fn tool_done(conn: &Connection, root: &Path, c: &Ran, now: i64) -> Res<()> {
    if let Some(p) = of_call(conn, root, c)? {
        if p.state == PermState::Open {
            close(conn, p.id, ClosedWhy::Terminal, now)?;
        }
        mark_ran(conn, p.id, now)?;
    }
    Ok(())
}

/// Closes every row that no longer waits ([`stale`]).
fn close_stale(conn: &Connection, now: i64) -> Res<()> {
    for p in unsettled(conn)? {
        if let Some(why) = stale(conn, &p, now)? {
            close(conn, p.id, why, now)?;
        }
    }
    Ok(())
}

/// The cleaner: closes the rows that no longer wait, then removes the private files of the rows that are missing, closed
/// or delivered. Nothing else in the folder is touched, and the files of a row whose hook still has to take the answer
/// stay. It writes nothing when there is no such row and no such file.
pub fn clean(l: &mut Ledger) -> Res<()> {
    let root = l.root.clone();
    // read before the lock: the row of a file being made now is there when the lock is ours
    let ids: BTreeSet<i64> = files(&root)?.into_iter().map(|(id, _)| id).collect();
    if ids.is_empty() && l.read(|tx| Ok(unsettled(tx)?.is_empty()))? {
        return Ok(());
    }
    l.write_quiet(|tx| {
        close_stale(tx, timefmt::now_ms())?;
        for id in ids {
            if get(tx, id)?.is_none_or(|p| p.settled()) {
                remove_files(&root, id)?;
            }
        }
        Ok(())
    })
}

/// [`clean`] after a command did its own work: a failure is only a warning (the next cleaner does it).
pub fn clean_or_warn(l: &mut Ledger) {
    if let Err(f) = clean(l) {
        eprintln!(
            "{BIN}: Warning: could not clean up the permission prompts: {}",
            f.msg
        );
    }
}

/// Waits up to `max` until the hook took the answer of the row (or the row closed), and returns the row. No transaction is
/// open between two reads.
pub fn wait_delivered(l: &mut Ledger, id: i64, max: Duration) -> Res<Perm> {
    let end = Instant::now() + max;
    loop {
        let p = l.read(|tx| get(tx, id))?.ok_or_else(|| no_perm(id))?;
        if p.settled() || Instant::now() >= end {
            return Ok(p);
        }
        std::thread::sleep(DELIVERED_STEP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_takes_only_a_plain_command_name() {
        let of = |c: &str| summary("Bash", &json!({"command": c}));
        for (command, want) in [
            ("GITHUB_TOKEN=ghp_xxx gh api x", "Bash: gh"),
            ("A=1 B='x y' C=\"z w\"v /usr/bin/gh api", "Bash: gh"),
            ("  ls", "Bash: ls"),
            ("~/bin/my_tool.sh -x", "Bash: my_tool.sh"),
            ("\"$(cat key)\" x", "Bash"),
            // the value does not end at the space, so the next word is still the value
            ("T=\"a $(echo secret)\" gh", "Bash"),
            ("T=$(cat secret) gh", "Bash"),
            ("KUBECONFIG=$HOME/.kube/c kubectl get pods", "Bash: kubectl"),
            ("A=\"${HOME}/x y\" B=${C} gh api", "Bash: gh"),
            ("T=\"a $B secret", "Bash"),
            ("T=${A:-a secret} gh", "Bash"),
            ("$HOME/bin/tool x", "Bash: tool"),
            ("${HOME}/bin/tool x", "Bash: tool"),
            ("$TOOL x", "Bash"),
            ("$HOME/$TOOL x", "Bash"),
            ("$(cat /my/secret) x", "Bash"),
            ("T='a secret", "Bash"),
            ("T=a\\ secret gh", "Bash"),
            // a path or a redirect is not a command name
            ("\"/My/secret\" x", "Bash"),
            ("/My\\ dir/secret", "Bash"),
            ("2>/tmp/secret ls", "Bash"),
            ("ls;secret", "Bash"),
            // the shell splits only at space, tab and newline
            ("TOKEN=abc\u{3000}secretpart gh api x", "Bash"),
            ("PASS=foo\u{a0}hunter2 gh", "Bash"),
            ("T=a\u{b}secret gh", "Bash"),
            ("/My\u{3000}dir/x y", "Bash"),
            ("A=1\tB=2\n/usr/bin/gh x", "Bash: gh"),
            // some of these are commands for the shell; in doubt the name is hidden
            ("T=a;secret x", "Bash"),
            ("T=a|secret x", "Bash"),
            ("T=a&secret x", "Bash"),
            ("T=(a secret) gh", "Bash"),
            ("T=$'a\\'b secret' gh", "Bash"),
            ("T+=a secret", "Bash"),
            ("# secret", "Bash"),
            ("A=1", "Bash"),
            ("", "Bash"),
            ("a123456789012345678901234567890123", "Bash"),
        ] {
            assert_eq!(of(command), want, "{command}");
        }
        let other = summary("WebFetch", &json!({"command": "gh"}));
        assert_eq!(other, "WebFetch");
        assert_eq!(summary("Bash", &json!({})), "Bash");
    }

    #[test]
    fn rule_key_is_the_same_command_only() {
        let key = |tool: &str, input: Value, cwd: &str| rule_key("salt", tool, &input, cwd);
        let base = key("Bash", json!({"command": "ls"}), "/w");
        let same =
            json!({"command": "ls", "description": "d", "timeout": 5, "run_in_background": false});
        assert_eq!(key("Bash", same, "/w"), base);
        for (input, cwd) in [
            (json!({"command": "ls "}), "/w"),
            (json!({"command": "ls"}), "/w2"),
            (json!({"command": "ls", "run_in_background": true}), "/w"),
            (
                json!({"command": "ls", "dangerouslyDisableSandbox": true}),
                "/w",
            ),
        ] {
            assert_ne!(key("Bash", input.clone(), cwd), base, "{input} {cwd}");
        }
        let write = |input: Value| key("Write", input, "/w");
        let a = write(json!({"file_path": "/a", "content": "x"}));
        assert_eq!(write(json!({"content": "x", "file_path": "/a"})), a);
        assert_ne!(write(json!({"file_path": "/a", "content": "y"})), a);
    }

    #[test]
    fn a_file_left_half_written_goes_with_its_prompt() {
        let tmp = crate::testdir::TestDir::new("perm-tmp");
        salt(&tmp).unwrap();
        let left = |id: i64| [private_path(&tmp, id), reason_path(&tmp, id)].map(|p| tmp_path(&p));
        for p in left(1).iter().chain(&left(2)) {
            write_file(&tmp, p, "{").unwrap();
        }
        let ids = || files(&tmp).unwrap().into_iter().map(|(id, _)| id);
        assert_eq!(ids().filter(|id| *id == 1).count(), 2);
        remove_files(&tmp, 1).unwrap();
        assert_eq!(ids().collect::<Vec<_>>(), [2, 2]);
        assert!(dir(&tmp).join(names::PERM_SALT_FILE).exists());
    }

    #[test]
    fn salt_made_at_the_same_time_is_one() {
        let tmp = crate::testdir::TestDir::new("perm-salt");
        write_private(&tmp, &dir(&tmp).join("other"), "").unwrap();
        let start = std::sync::Barrier::new(8);
        let got: BTreeSet<String> = std::thread::scope(|s| {
            let all: Vec<_> = (0..8)
                .map(|_| {
                    s.spawn(|| {
                        start.wait();
                        salt(&tmp).unwrap()
                    })
                })
                .collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got.first().map(String::len), Some(64));
        assert_eq!(salt(&tmp).unwrap(), *got.first().unwrap());
        // the folder has the salt and the file of this test
        assert_eq!(fs::read_dir(dir(&tmp)).unwrap().count(), 2);
    }

    #[test]
    fn answered_from_takes_only_its_words() {
        for ok in ["local", "tailnet", "tailnet:user@example.com"] {
            assert!(AnsweredFrom::parse(ok).is_some(), "{ok}");
        }
        let long = format!("tailnet:{}", "a".repeat(93));
        for bad in ["", "me", "local:x", "tailnet:", "tailnet:a b", &long] {
            assert!(AnsweredFrom::parse(bad).is_none(), "{bad}");
        }
    }
}
