//! `bnt mcp check`: for an --mcp job, checks from the conversation log whether the MCP tools work in the lead's session.
//!
//! - It reads only the lines `attachment.type == "deferred_tools_delta"` of Claude Code's conversation log
//!   (`~/.claude/projects/<cwd with every character other than letters and digits turned into ->/<sessionId>.jsonl`).
//!   `Successfully connected` and `"hasTools":true` also show up on failed attempts, so they are not used
//! - The result is one line of events [`names::MCP_CHECK_EVENT`]. When a server does not work, it builds a fixed
//!   question to the banto (kind [`names::ROUTINE_MCP_LOAD`]). The answer 2 (falling back to the CLI is fine) is kept by
//!   [`note_answer`] in [`names::MCP_FALLBACK_EVENT`] inside `post answer`
//! - The gate ([`gate`]) is used by worker and reviewer to refuse, and by the guidance of `bnt next`. Nothing happens for
//!   jobs that are not --mcp

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::config::Config;
use crate::ctx::{Args, open_ctx};
use crate::deliver;
use crate::env::{Env, SESSION_ID_VAR};
use crate::error::{Code, Fail, Res};
use crate::ledger::Ledger;
use crate::message::{self, Posted};
use crate::names::{self, BIN};
use crate::records;
use crate::timefmt;

/// The interval of rereads while waiting (it rereads only when the log file's modification time changed).
const POLL: Duration = Duration::from_millis(500);
/// The limit of the reason line, in characters.
const REASON_CHARS: usize = 200;
/// The error texts in the MCP log that count as the reason.
const REASON_MARKS: &[&str] = &[
    "Failed to fetch tools",
    "Connection failed",
    "timed out",
    "timeout",
];

/// The state of one server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Ok,
    Failed(Option<String>),
    Pending,
}

/// The folder name Claude Code gives to the conversation log (characters other than letters and digits become `-`).
pub fn project_dir_name(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The server's name inside tool names (characters other than letters, digits, `_` and `-` become `_`; for example
/// `claude.ai Claude Docs` → `claude_ai_Claude_Docs`).
fn tool_key(server: &str) -> String {
    server
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The last state per server from the text of the conversation log (read in time order). None without any
/// `deferred_tools_delta` line.
pub fn judge(text: &str, required: &[String]) -> Option<BTreeMap<String, State>> {
    let mut st: BTreeMap<String, State> = BTreeMap::new();
    let mut seen = false;
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let a = &v["attachment"];
        if a["type"].as_str() != Some("deferred_tools_delta") {
            continue;
        }
        seen = true;
        let pending = strs(&a["pendingMcpServers"]);
        for s in &pending {
            st.insert(s.clone(), State::Pending);
        }
        for n in strs(&a["addedNames"]) {
            let Some(rest) = n.strip_prefix("mcp__") else {
                continue;
            };
            let known = st
                .keys()
                .chain(required.iter())
                .find(|k| rest.starts_with(&format!("{}__", tool_key(k))))
                .cloned();
            let name = known.unwrap_or_else(|| rest.split("__").next().unwrap_or(rest).to_string());
            if !pending.contains(&name) {
                st.insert(name, State::Ok);
            }
        }
        if let Some(f) = a["failedMcpServers"].as_array() {
            for x in f {
                if let Some(name) = x["name"].as_str() {
                    let c = x["errorCode"].as_str().map(str::to_string);
                    st.insert(name.to_string(), State::Failed(c));
                }
            }
        }
    }
    seen.then_some(st)
}

/// The states of the servers to check (only `required` when given; a server not in the log is waiting).
fn targets(st: &BTreeMap<String, State>, required: &[String]) -> BTreeMap<String, State> {
    if required.is_empty() {
        return st.clone();
    }
    required
        .iter()
        .map(|r| (r.clone(), st.get(r).cloned().unwrap_or(State::Pending)))
        .collect()
}

/// The candidate folders of the conversation log (cwd as it is, and with symlinks resolved).
fn transcript_dirs(root: &Path, cwd: &Path) -> Vec<PathBuf> {
    let mut v = vec![root.join(project_dir_name(cwd))];
    if let Ok(c) = cwd.canonicalize() {
        let d = root.join(project_dir_name(&c));
        if !v.contains(&d) {
            v.push(d);
        }
    }
    v
}

/// The conversation log file: the file of the sessionId when it is known, otherwise the newest jsonl modified after
/// `since` (when the lead started).
fn locate(root: &Path, cwd: &Path, sid: Option<&str>, since: i64) -> Option<PathBuf> {
    let dirs = transcript_dirs(root, cwd);
    if let Some(sid) = sid {
        return dirs
            .iter()
            .map(|d| d.join(format!("{sid}.jsonl")))
            .find(|p| p.is_file());
    }
    let mut best: Option<(i64, PathBuf)> = None;
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(m) = crate::sys::mtime_ms(&p) else {
                continue;
            };
            if m < since {
                continue;
            }
            if best.as_ref().is_none_or(|(b, _)| m > *b) {
                best = Some((m, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// The reason line from the MCP log why the session cannot use it (None when none).
fn log_reason(root: &Path, cwd: &Path, server: &str, sid: &str) -> Option<String> {
    let mut names = vec![server.to_string()];
    let dashed = project_dir_name(Path::new(server));
    if !names.contains(&dashed) {
        names.push(dashed);
    }
    for d in transcript_dirs(root, cwd) {
        for n in &names {
            let dir = d.join(format!("mcp-logs-{n}"));
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            files.sort();
            for f in files {
                let Ok(text) = std::fs::read_to_string(&f) else {
                    continue;
                };
                for line in text.lines() {
                    let Ok(v) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    if v["sessionId"].as_str() != Some(sid) {
                        continue;
                    }
                    let Some(e) = v["error"].as_str() else {
                        continue;
                    };
                    if REASON_MARKS.iter().any(|m| e.contains(m)) {
                        let one = e.split_whitespace().collect::<Vec<_>>().join(" ");
                        return Some(records::first_line(&one, REASON_CHARS));
                    }
                }
            }
        }
    }
    None
}

/// The sessionId of the lead's conversation and when it started (terms).
fn lead_session(conn: &Connection, job: &str) -> Res<(Option<String>, i64)> {
    let Some(term) = records::lead_term(conn, job)? else {
        return Ok((None, 0));
    };
    Ok(conn
        .query_row(
            "SELECT session_id, coalesce(status_at, 0) FROM terms WHERE name=?1",
            params![term],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or((None, 0)))
}

/// The state of the gate of an --mcp job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    /// a job that is not --mcp (nothing changes)
    Off,
    /// all of them work, or falling back to the CLI was allowed
    Pass,
    /// not checked yet (also a lead that was restarted)
    Unchecked,
    /// they do not work; waiting for the answer to the question
    Asked(i64),
    /// the answer 1 (fix it and restart the lead): waiting for the restart
    Fix(i64),
    /// the answer 3 (stop the job)
    Stop(i64),
    /// there is an answer, but its number cannot be read
    Unclear(i64),
    /// they do not work and there is no question
    Failed,
}

/// The number of the answer (`--choice 1=N`, else the number at the head of the body).
fn answer_pick(decisions: Option<&str>, body: &str) -> Option<u32> {
    if let Some(p) = decisions
        && let Ok(v) = serde_json::from_str::<Value>(p)
        && let Some(n) = v["choice"]["1"].as_u64()
    {
        return u32::try_from(n).ok();
    }
    let t = body.trim_start();
    let t = t.strip_prefix("1=").unwrap_or(t);
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// The last check (events seq and data).
fn last_check(conn: &Connection, job: &str) -> Res<Option<(i64, Value)>> {
    let row: Option<(i64, String)> = conn
        .query_row(
            "SELECT seq, data FROM events WHERE job=?1 AND ev=?2 ORDER BY seq DESC LIMIT 1",
            params![job, names::MCP_CHECK_EVENT],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.map(|(s, d)| (s, serde_json::from_str(&d).unwrap_or(Value::Null))))
}

/// The state of the job's gate (reads only).
pub fn gate(conn: &Connection, job: &str) -> Res<Gate> {
    if !records::mcp_allowed(conn, job)? {
        return Ok(Gate::Off);
    }
    let fallback: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev=?2)",
        params![job, names::MCP_FALLBACK_EVENT],
        |r| r.get(0),
    )?;
    if fallback {
        return Ok(Gate::Pass);
    }
    let Some((_, d)) = last_check(conn, job)? else {
        return Ok(Gate::Unchecked);
    };
    if d["ok"].as_bool() == Some(true) {
        return Ok(Gate::Pass);
    }
    let Some(q) = d["question"].as_i64() else {
        return Ok(Gate::Failed);
    };
    let ans: Option<(Option<String>, String)> = conn
        .query_row(
            "SELECT decisions, body FROM messages WHERE kind='answer' AND ref=?1 ORDER BY id LIMIT 1",
            params![q],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((pts, body)) = ans else {
        return Ok(Gate::Asked(q));
    };
    Ok(match answer_pick(pts.as_deref(), &body) {
        Some(1) => {
            // a restarted lead (another conversation) is checked again
            let (now, _) = lead_session(conn, job)?;
            if now.is_some() && now.as_deref() != d["session"].as_str() {
                Gate::Unchecked
            } else {
                Gate::Fix(q)
            }
        }
        Some(2) => Gate::Pass,
        Some(3) => Gate::Stop(q),
        _ => Gate::Unclear(q),
    })
}

/// The explanation of the gate's state and the fix (None when it passes).
pub fn gate_lines(g: &Gate, job: &str) -> Option<(String, String)> {
    let check = format!("{BIN} {} {}", names::MCP_CMD, names::MCP_CHECK_SUB);
    Some(match g {
        Gate::Off | Gate::Pass => return None,
        Gate::Unchecked => (
            "for this --mcp job, bnt has not yet checked whether the MCP tools work in the lead's session".into(),
            format!("run {check} (lead. If they are unavailable, bnt posts a question to the banto)"),
        ),
        Gate::Asked(q) => (
            format!("the MCP tools are unavailable. Waiting for the answer to question {q}"),
            "end the turn (you are woken when the banto's answer comes)".into(),
        ),
        Gate::Fix(q) => (
            format!("the answer to question {q} is \"fix it and relaunch the lead\""),
            format!(
                "end the turn (the banto fixes it and relaunches with {BIN} reopen {job}. The relaunched lead runs {check} again)"
            ),
        ),
        Gate::Stop(q) => (
            format!("the answer to question {q} is \"stop the job\""),
            format!("cat notice.md | {BIN} finish hold"),
        ),
        Gate::Unclear(q) => (
            format!("cannot read the option number in the answer to question {q}"),
            format!(
                "read the answer with {BIN} show {q} and have the banto answer again with {BIN} post answer --choice 1=N (ask in a new question)"
            ),
        ),
        Gate::Failed => (
            "the MCP tools are unavailable but there is no question".into(),
            format!("run {check} again"),
        ),
    })
}

/// The gate of worker and reviewer: for an --mcp job, refuses until all of them work or falling back to the CLI is
/// allowed.
pub fn require_pass(conn: &Connection, job: &str, cmd: &str) -> Res<()> {
    let g = gate(conn, job)?;
    let Some((why, fix)) = gate_lines(&g, job) else {
        return Ok(());
    };
    Err(Fail::new(
        Code::Guard,
        format!("{why} ({cmd} does not launch until the MCP check is done)"),
        fix,
    ))
}

/// Called inside `post answer`: when it answers the fixed MCP question with 2, keeps the mark that falling back to the CLI
/// is allowed.
pub fn note_answer(
    conn: &Connection,
    job: &str,
    actor: &str,
    orig: i64,
    answer: i64,
    choice: Option<&BTreeMap<u32, u32>>,
    body: &str,
) -> Res<()> {
    let kind = crate::message::routine_kind(conn, orig)?;
    if kind.as_deref() != Some(names::ROUTINE_MCP_LOAD) {
        return Ok(());
    }
    let pick = match choice.and_then(|c| c.get(&1)) {
        Some(k) => Some(*k),
        None => answer_pick(None, body),
    };
    if pick != Some(2) {
        return Ok(());
    }
    let check: Option<(i64, String)> = conn
        .query_row(
            "SELECT seq, data FROM events WHERE job=?1 AND ev=?2
               AND json_extract(data, '$.question')=?3 ORDER BY seq DESC LIMIT 1",
            params![job, names::MCP_CHECK_EVENT, orig],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (seq, servers) = match check {
        Some((s, d)) => {
            let v: Value = serde_json::from_str(&d).unwrap_or(Value::Null);
            let failed: Vec<String> = v["servers"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .filter(|(_, x)| x["state"].as_str() != Some("ok"))
                        .map(|(k, _)| k.clone())
                        .collect()
                })
                .unwrap_or_default();
            (Some(s), failed)
        }
        None => (None, Vec::new()),
    };
    message::event(
        conn,
        Some(job),
        actor,
        names::MCP_FALLBACK_EVENT,
        &json!({"message": orig, "answer": answer, "check": seq, "servers": servers}),
    )?;
    Ok(())
}

/// The result of one server.
struct Row {
    name: String,
    state: &'static str,
    code: Option<String>,
    reason: Option<String>,
}

impl Row {
    fn line(&self) -> String {
        let what = match self.state {
            "ok" => "available".to_string(),
            "timeout" => "unavailable (timed out; still loading)".to_string(),
            _ => format!(
                "unavailable ({})",
                self.code.as_deref().unwrap_or("no errorCode")
            ),
        };
        match &self.reason {
            Some(r) => format!("- {}: {what}. Reason: {r}", self.name),
            None => format!("- {}: {what}", self.name),
        }
    }
}

fn question_body(
    job: &str,
    whose: &str,
    rows: &[&Row],
    transcript: Option<&Path>,
    at: i64,
) -> String {
    let names_ = rows
        .iter()
        .map(|r| r.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let lines = if rows.is_empty() {
        "- conversation log not found (no server could be checked)".to_string()
    } else {
        rows.iter().map(|r| r.line()).collect::<Vec<_>>().join("\n")
    };
    let src = transcript
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "(not found)".into());
    let what = if names_.is_empty() {
        "MCP".to_string()
    } else {
        names_.clone()
    };
    format!(
        "In {whose} of --mcp job {job}, the MCP tools are unavailable ({BIN} {} {} checked at {}).\n\
         {lines}\n\
         Conversation log: {src}\n\
         \n\
         ## Decision 1: the MCP tools are unavailable ({what})\n\
         - Decide: what to do with the unavailable MCP in this job\n\
         - Options: 1. Fix it and relaunch the lead (for an expired auth, log in again or similar, close the lead's terminal, then {BIN} reopen {job}. The relaunched lead runs {BIN} {} {} again) / 2. Go on without MCP, falling back to a CLI or similar (the lead goes on and writes the fallback in an info) / 3. Stop the job (the lead runs {BIN} finish hold)\n\
         - Recommend: 1\n\
         - Why: the lead's current session does not reload the MCP tools. Fixing it and relaunching lets the job go on with MCP\n\
         - If not chosen: with 2 it falls back to a CLI or similar and goes on; with 3 it stops and is held\n\
         - Approval: none\n",
        names::MCP_CMD,
        names::MCP_CHECK_SUB,
        timefmt::local_minute(at),
        names::MCP_CMD,
        names::MCP_CHECK_SUB,
    )
}

/// The fixed MCP question of this job that has no answer.
fn open_question(conn: &Connection, job: &str) -> Res<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT m.id FROM messages m JOIN events e ON e.ev=?1
               AND json_extract(e.data, '$.message')=m.id AND json_extract(e.data, '$.kind')=?2
             WHERE m.job=?3 AND m.kind='question' AND m.done_at IS NULL AND m.superseded=0
               AND NOT EXISTS(SELECT 1 FROM messages a WHERE a.kind='answer' AND a.ref=m.id)
             ORDER BY m.id DESC LIMIT 1",
            params![names::ROUTINE_KIND_EVENT, names::ROUTINE_MCP_LOAD, job],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn cmd_mcp(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} {} {} (lead. For an --mcp job, checks from the conversation log whether the MCP tools work in the lead's session)",
        names::MCP_CMD,
        names::MCP_CHECK_SUB
    );
    match rest.split_first() {
        Some((s, more)) if s == names::MCP_CHECK_SUB => cmd_check(more, env, &usage),
        _ => Err(Fail::usage("one subcommand: check", usage)),
    }
}

fn cmd_check(rest: &[String], env: &Env, usage: &str) -> Res<()> {
    let a = Args::parse(rest, &[], &[], usage)?;
    if !a.pos.is_empty() {
        return Err(Fail::usage("takes no arguments", usage.to_string()));
    }
    let (mut l, ctx) = open_ctx(env)?;
    let what = format!("{BIN} {} {}", names::MCP_CMD, names::MCP_CHECK_SUB);
    ctx.require_role(&[crate::context::RoleKind::Lead], &what)?;
    let job = ctx.job_name()?.to_string();
    if !l.read(|tx| records::mcp_allowed(tx, &job))? {
        println!(
            "This job does not allow MCP (no start --mcp). Nothing to check (nothing written)"
        );
        println!("{}{BIN} next", names::NEXT_MARK);
        return Ok(());
    }
    let r = l.read(|tx| records::must_job_full(tx, &job))?;
    let cwd = r
        .repo
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::workers::job_dir(&l.root, &job));
    let (sid_t, since) = l.read(|tx| lead_session(tx, &job))?;
    let src = Source {
        cwd,
        sid: sid_t.or_else(|| env.get(SESSION_ID_VAR).map(str::to_string)),
        since: Some(since),
        actor: "lead",
        whose: "the lead's session",
    };
    let o = check(&mut l, env, &job, &src)?;
    if o.ok {
        println!("{}", o.summary());
        println!("{}{BIN} next", names::NEXT_MARK);
        return Ok(());
    }
    println!("{}", o.summary());
    for r in &o.rows {
        println!("{}", r.line());
    }
    if o.transcript.is_none() {
        println!("- conversation log not found ({})", o.projects.display());
    }
    println!(
        "{}end the turn ({BIN} worker and {BIN} reviewer refuse until the answer comes. When it comes, {BIN} next)",
        names::NEXT_MARK
    );
    Ok(())
}

/// The conversation to check (which conversation log to read).
pub struct Source {
    /// the cwd the conversation started in (it gives the log's folder name)
    pub cwd: PathBuf,
    pub sid: Option<String>,
    /// when the sid is unknown, the newest jsonl modified after this time (ms) is read. None reads nothing (no log is found)
    pub since: Option<i64>,
    pub actor: &'static str,
    /// "whose conversation" in the question text
    pub whose: &'static str,
}

/// The result of the check.
pub struct Outcome {
    pub ok: bool,
    pub question: Option<i64>,
    rows: Vec<Row>,
    transcript: Option<PathBuf>,
    projects: PathBuf,
}

impl Outcome {
    /// The one-line result.
    pub fn summary(&self) -> String {
        if self.ok {
            return format!(
                "MCP tools available: {}",
                if self.rows.is_empty() {
                    "nothing to check (no MCP server in the log)".to_string()
                } else {
                    self.rows
                        .iter()
                        .map(|r| r.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            );
        }
        format!(
            "MCP tools unavailable (posted question {} to the banto)",
            self.question.unwrap_or(0)
        )
    }
}

/// Checks: reads the conversation log and writes one mcp-check line in events; when they do not work, posts the fixed
/// question.
pub fn check(l: &mut Ledger, env: &Env, job: &str, src: &Source) -> Res<Outcome> {
    let cfg = Config::load(env);
    let required = cfg.mcp_required(env);
    let wait = Duration::from_secs(cfg.mcp_wait_s(env));
    let home = env.home()?;
    let projects = env
        .banto(names::CLAUDE_PROJECTS_DIR)
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(names::CLAUDE_PROJECTS_REL));
    let logs = env
        .banto(names::MCP_LOG_DIR)
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(names::MCP_LOG_REL));
    let cwd = &src.cwd;
    let sid = src.sid.clone();
    // waiting: reread only when the log file changed (otherwise wait a while and look only at the modification time)
    let deadline = Instant::now() + wait;
    let mut last_m: Option<(PathBuf, Option<SystemTime>)> = None;
    let mut found: Option<(PathBuf, Option<BTreeMap<String, State>>)> = None;
    loop {
        let at = match (sid.as_deref(), src.since) {
            (Some(_), _) => locate(&projects, cwd, sid.as_deref(), 0),
            (None, Some(since)) => locate(&projects, cwd, None, since),
            (None, None) => None,
        };
        if let Some(p) = at {
            let m = std::fs::metadata(&p).ok().and_then(|x| x.modified().ok());
            let changed = last_m.as_ref() != Some(&(p.clone(), m));
            if changed {
                last_m = Some((p.clone(), m));
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                found = Some((p, judge(&text, &required)));
            }
        }
        let done = match &found {
            Some((_, Some(st))) => !targets(st, &required)
                .values()
                .any(|s| *s == State::Pending),
            _ => false,
        };
        if done || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(POLL);
    }
    let transcript = found.as_ref().map(|(p, _)| p.clone());
    // the log's file name is the sessionId (when neither the ledger nor the environment knew it)
    let sid = sid.or_else(|| {
        transcript
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().to_string())
    });
    let st = found.and_then(|(_, s)| s);
    let mut rows: Vec<Row> = Vec::new();
    if let Some(st) = &st {
        for (name, s) in targets(st, &required) {
            let (state, code) = match s {
                State::Ok => ("ok", None),
                State::Failed(c) => ("failed", c),
                State::Pending => ("timeout", None),
            };
            let reason = match (state, sid.as_deref()) {
                ("ok", _) | (_, None) => None,
                (_, Some(sid)) => log_reason(&logs, cwd, &name, sid),
            };
            rows.push(Row {
                name,
                state,
                code,
                reason,
            });
        }
    } else if transcript.is_some() && required.is_empty() {
        // the log exists but has no MCP lines (nothing to check)
    } else {
        for name in &required {
            rows.push(Row {
                name: name.clone(),
                state: "timeout",
                code: None,
                reason: None,
            });
        }
    }
    let ok = transcript.is_some() && rows.iter().all(|r| r.state == "ok");
    let bad: Vec<&Row> = rows.iter().filter(|r| r.state != "ok").collect();
    let servers: serde_json::Map<String, Value> = rows
        .iter()
        .map(|r| {
            let mut v = json!({"state": r.state});
            if let Some(c) = &r.code {
                v["errorCode"] = json!(c);
            }
            if let Some(x) = &r.reason {
                v["reason"] = json!(x);
            }
            (r.name.clone(), v)
        })
        .collect();
    let at = timefmt::now_ms();
    let body = (!ok).then(|| question_body(job, src.whose, &bad, transcript.as_deref(), at));
    let (qid, new) = l.write(|tx| {
        let mut q = None;
        let mut new = false;
        if let Some(body) = &body {
            if let Some(id) = open_question(tx, job)? {
                q = Some(id);
            } else {
                let p =
                    message::post_as_lead(tx, job, crate::message::MessageKind::Question, body)?;
                if let Posted::New(id) = p.posted {
                    crate::message::mark_mcp_load(tx, job, id)?;
                    new = true;
                }
                q = Some(p.posted.id());
            }
        }
        message::event(
            tx,
            Some(job),
            src.actor,
            names::MCP_CHECK_EVENT,
            &json!({
                "ok": ok,
                "session": sid,
                "transcript": transcript.as_ref().map(|p| p.display().to_string()),
                "required": required,
                "servers": servers,
                "question": q,
            }),
        )?;
        Ok((q, new))
    })?;
    if let (Some(id), true) = (qid, new) {
        let _ = deliver::deliver_posted(l, env, id);
    }
    Ok(Outcome {
        ok,
        question: qid,
        rows,
        transcript,
        projects,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn judge_reads_failed_pending_and_added() {
        let text = [
            r#"{"attachment":{"type":"deferred_tools_delta","pendingMcpServers":["aws-mcp","claude.ai Claude Docs"],"failedMcpServers":[]}}"#,
            r#"{"attachment":{"type":"deferred_tools_delta","addedNames":["mcp__claude_ai_Claude_Docs__search"],"pendingMcpServers":["aws-mcp"]}}"#,
            r#"{"attachment":{"type":"deferred_tools_delta","pendingMcpServers":[],"failedMcpServers":[{"name":"aws-mcp","errorCode":"TOOLS_LIST_FAILED"}]}}"#,
        ]
        .join("\n");
        let st = judge(&text, &[]).unwrap();
        assert_eq!(
            st.get("aws-mcp"),
            Some(&State::Failed(Some("TOOLS_LIST_FAILED".into())))
        );
        assert_eq!(st.get("claude.ai Claude Docs"), Some(&State::Ok));
    }
}
