//! Breaking the banto's context.
//!
//! - `bnt hook stop` (banto): measures the size of the context from the usage of the last assistant line of the
//!   transcript. Past the threshold (`[limits] banto_context_k`) and with no unanswered message to the banto, it blocks
//!   once in that conversation to make the banto write a handoff note; after that, once more each time the context grows
//!   by [`STEP_K`]. After the note, a terminal banto is told to suggest /clear (an SDK banto is replaced by the relaunch, so
//!   it does not block)
//! - `bnt banto handoff --file <path>` (banto only): checks the headings and the length of the note and puts it at
//!   `banto/handoff.md` under the state root (the previous note is kept as `handoff.prev.md`, and the mark
//!   `handoff.pending` is placed)
//! - `bnt hook session-start` (the banto waking up again, [`wake`]): with the mark and a source of clear or startup, it
//!   registers the same way as `bnt banto register`, removes the mark (kept when the registration is refused), and
//!   returns the note, `bnt status --brief` and the unread counts as additionalContext. For a terminal banto it also places the kick mark (meta
//!   [`names::BANTO_KICK_META`]), and the watcher wakes it once with exit 2. A /clear of the terminal banto without
//!   the mark gets the same only when messages are unread: their counts and the kick mark
//!
//! The mark per conversation is meta `banto_handoff:<session_id>` (JSON `{"next", "memo", "ctx_k"}`). Writing the mark of
//! a new conversation removes the marks of the others.

pub mod home;

use std::fs;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Instant;

use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::{Value, json};

use crate::config::Config;
use crate::context;
use crate::ctx::{Args, no_args, open_ctx};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::ledger::Ledger;
use crate::limits;
use crate::message;
use crate::names::{self, BIN};
use crate::sdk;
use crate::wake::{self, KickMemo};

/// The headings a handoff note needs (`#` lines, in any order), as (English, Japanese). Both are read; the guidance shows
/// the English ones.
pub const HEADINGS: &[(&str, &str)] = &[
    ("Where we left off", "話の続き"),
    ("On hold", "保留中"),
    ("User preferences", "ユーザーの好み"),
];
/// The size limit of a handoff note in bytes: the next conversation reads it first, so it stays within a few thousand
/// tokens.
pub const MEMO_MAX_BYTES: usize = 16 * 1024;
/// How much the context grows (thousand tokens) after one block before the next block.
pub const STEP_K: u64 = 100;
const TAIL_CHUNK: u64 = 256 * 1024;
/// How far back the transcript is read (no measurement without an assistant line in it), to keep within the 100 ms of
/// Stop.
const TAIL_MAX: u64 = 8 * 1024 * 1024;

pub const OP_PROMPT: &str = "prompt";
pub const OP_MEMO: &str = "memo";
pub const OP_RELAUNCH: &str = "relaunch";
pub const OP_WAKE: &str = "wake";

/// actor
const ACTOR: &str = "banto";

fn meta_key(sid: &str) -> String {
    format!("banto_handoff:{sid}")
}

#[derive(Debug, Clone, Default)]
struct Mark {
    /// the context size of the next block (tokens; None means the threshold)
    next: Option<u64>,
    /// a handoff note was placed in this conversation
    memo: bool,
    /// the last measured context (thousand tokens)
    ctx_k: Option<u64>,
}

fn read_mark(conn: &Connection, sid: &str) -> Res<Mark> {
    let v = crate::ledger::meta_get(conn, &meta_key(sid))?;
    let v: Value = v
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    Ok(Mark {
        next: v.get("next").and_then(Value::as_u64),
        memo: v.get("memo").and_then(Value::as_bool).unwrap_or(false),
        ctx_k: v.get("ctx_k").and_then(Value::as_u64),
    })
}

fn write_mark(conn: &Connection, sid: &str, m: &Mark) -> Res<()> {
    let key = meta_key(sid);
    conn.execute(
        "DELETE FROM meta WHERE key LIKE 'banto_handoff:%' AND key<>?1",
        params![key],
    )?;
    crate::ledger::meta_put(
        conn,
        &key,
        &json!({"next": m.next, "memo": m.memo, "ctx_k": m.ctx_k}).to_string(),
    )
}

/// Whether it is the banto's conversation (the same as the banto's session_id in the ledger).
pub fn is_banto_session(conn: &Connection, sid: &str) -> Res<bool> {
    context::is_banto(conn, Some(sid), None)
}

/// Whether it is an SDK banto's conversation (convs has an open row with surface=sdk).
fn is_sdk(conn: &Connection, sid: &str) -> Res<bool> {
    let n: i64 = conn.query_row(
        &format!(
            "SELECT count(*) FROM convs WHERE session_id=?1 AND role=?2 AND surface='{}' AND {}",
            limits::SURFACE_SDK,
            sdk::not_ended_sql()
        ),
        params![sid, context::Role::Banto.kind()],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

fn surface_name(sdk: bool) -> &'static str {
    if sdk {
        limits::SURFACE_SDK
    } else {
        limits::SURFACE_TERM
    }
}

/// input_tokens + cache_creation_input_tokens + cache_read_input_tokens of the usage of the last assistant line of the
/// transcript. None when it cannot be read or has no usage.
pub fn context_tokens(path: &Path) -> Option<u64> {
    scan_tail(path, assistant_usage)
}

/// Passes the transcript line by line from the end to `f` and returns the first Some (up to [`TAIL_MAX`]; None when it
/// cannot be read).
pub fn scan_tail<T>(path: &Path, mut f: impl FnMut(&[u8]) -> Option<T>) -> Option<T> {
    let mut file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut end = len;
    // the cut line at the start of the range read (joined with the previous chunk)
    let mut carry: Vec<u8> = Vec::new();
    while end > 0 && len - end < TAIL_MAX {
        let start = end.saturating_sub(TAIL_CHUNK);
        let mut buf = vec![0u8; usize::try_from(end - start).ok()?];
        file.seek(SeekFrom::Start(start)).ok()?;
        file.read_exact(&mut buf).ok()?;
        buf.extend_from_slice(&carry);
        // the first line may be cut (unless start is 0 it goes to the next chunk)
        let (head, body) = if start == 0 {
            (Vec::new(), &buf[..])
        } else {
            match buf.iter().position(|b| *b == b'\n') {
                Some(i) => (buf[..i].to_vec(), &buf[i + 1..]),
                None => (buf.clone(), &buf[buf.len()..]),
            }
        };
        for line in body.rsplit(|b| *b == b'\n') {
            if let Some(n) = f(line) {
                return Some(n);
            }
        }
        carry = head;
        end = start;
    }
    None
}

fn assistant_usage(line: &[u8]) -> Option<u64> {
    // for speed, only lines that hold both assistant and usage are read as JSON
    let has = |pat: &[u8]| line.windows(pat.len()).any(|w| w == pat);
    if !has(b"\"assistant\"") || !has(b"\"usage\"") {
        return None;
    }
    let v: Value = serde_json::from_slice(line).ok()?;
    if v.get("type").and_then(Value::as_str) != Some("assistant")
        || v.get("isSidechain").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let u = v.get("message")?.get("usage")?;
    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
    let total = n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
    // a line whose summed usage is 0 (an API failure and the like) is not used to measure
    (total > 0).then_some(total)
}

/// The size of the next block: the smallest threshold + a multiple of STEP that is larger than the current context.
fn next_after(ctx: u64, threshold: u64) -> u64 {
    let step = STEP_K * 1000;
    threshold + (ctx.saturating_sub(threshold) / step + 1) * step
}

/// The banto's Stop. Returns the reason when it blocks; None for another role or when the conditions do not hold (the
/// next Stop looks again).
pub fn stop(env: &Env, input: &Value, deadline: Instant) -> Res<Option<String>> {
    let Some(sid) = input
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(None);
    };
    l.wait_until(deadline).map_err(Fail::from)?;
    if !l.read(|tx| is_banto_session(tx, sid))? {
        return Ok(None);
    }
    let Some(ctx) = input
        .get("transcript_path")
        .and_then(Value::as_str)
        .and_then(|p| context_tokens(Path::new(p)))
    else {
        return Ok(None);
    };
    let k = Config::load(env).banto_context_k(env);
    let threshold = k * 1000;
    let ctx_k = ctx / 1000;
    // the decision and the mark are one write. When it cannot be written, do not block (blocking without the mark would
    // ask every time)
    let out = l.write_quiet(|tx| {
        let mut m = read_mark(tx, sid)?;
        if ctx <= m.next.unwrap_or(threshold) {
            return Ok(None);
        }
        let (n, _) = message::unanswered(tx, None)?;
        if n > 0 {
            return Ok(None);
        }
        let sdk = is_sdk(tx, sid)?;
        if sdk && m.memo {
            // the relaunch replaces it
            return Ok(None);
        }
        let ask = if m.memo { "clear" } else { OP_MEMO };
        m.next = Some(next_after(ctx, threshold));
        m.ctx_k = Some(ctx_k);
        write_mark(tx, sid, &m)?;
        message::event(
            tx,
            None,
            ACTOR,
            names::BANTO_HANDOFF_EVENT,
            &json!({"op": OP_PROMPT, "ctx_k": ctx_k, "surface": surface_name(sdk), "ask": ask}),
        )?;
        Ok(Some(if m.memo {
            clear_reason(ctx_k)
        } else {
            memo_reason(ctx_k, k, sdk)
        }))
    });
    Ok(out.ok().flatten())
}

fn handoff_cmd() -> String {
    format!(
        "~/{} banto {} --file <path>",
        names::BIN_LINK_REL,
        names::HANDOFF_CMD
    )
}

/// The block reason that asks for the handoff note.
pub fn memo_reason(ctx_k: u64, k: u64, sdk: bool) -> String {
    let after = if sdk {
        "When it passes, go on as you are (bnt does the handoff)"
    } else {
        "When it passes, suggest /clear to the user in one line, as the output says"
    };
    format!(
        "The context is about {ctx_k}k, over the threshold {k}k. Write a handoff memo (headings {}; up to {} bytes) to a file \
         and record it with {}. {after}",
        heading_list(),
        MEMO_MAX_BYTES,
        handoff_cmd()
    )
}

/// The text that makes a terminal banto suggest /clear (after the note).
pub fn clear_reason(ctx_k: u64) -> String {
    format!(
        "The context is about {ctx_k}k. The handoff memo is in place. Suggest /clear to the user in one line, \
         in the user language (for example: \"The context got large, so please run /clear. I will pick up from the handoff memo\")"
    )
}

fn heading_list() -> String {
    HEADINGS
        .iter()
        .map(|(h, _)| format!("`## {h}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Checks the note; a failure with the fix when it is wrong.
pub fn check_memo(text: &str) -> Res<()> {
    if text.len() > MEMO_MAX_BYTES {
        return Err(Fail::new(
            Code::TooLarge,
            format!(
                "the handoff memo is {} bytes, over the limit of {MEMO_MAX_BYTES} bytes",
                text.len()
            ),
            "cut it down to what was decided and the next step, then run it again (the history is in the ledger and ops.md)",
        ));
    }
    let heads: Vec<&str> = text
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix('#'))
        .map(|h| h.trim_start_matches('#').trim())
        .collect();
    let missing: Vec<&str> = HEADINGS
        .iter()
        .filter(|(en, ja)| !heads.contains(en) && !heads.contains(ja))
        .map(|(en, _)| *en)
        .collect();
    if !missing.is_empty() {
        return Err(Fail::new(
            Code::Guard,
            format!("the handoff memo lacks headings: {}", missing.join(", ")),
            format!(
                "add all the headings {} and run it again (write none under an empty one)",
                heading_list()
            ),
        ));
    }
    Ok(())
}

pub fn memo_dir(root: &Path) -> PathBuf {
    root.join(names::BANTO_DIR)
}

/// Writes and then renames, so that no half-written note is left.
fn write_atomic(path: &Path, body: &[u8]) -> Res<()> {
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&tmp, body)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Places the note (keeps only one previous note and places the wake mark).
fn place(root: &Path, text: &str, sid: Option<&str>) -> Res<PathBuf> {
    let dir = memo_dir(root);
    fs::create_dir_all(&dir)?;
    let cur = dir.join(names::HANDOFF_FILE);
    let tmp = dir.join(format!(
        "{}.tmp.{}",
        names::HANDOFF_FILE,
        std::process::id()
    ));
    fs::write(&tmp, text)?;
    if cur.exists() {
        fs::rename(&cur, dir.join(names::HANDOFF_PREV_FILE))?;
    }
    fs::rename(&tmp, &cur)?;
    let pending = json!({"at": crate::timefmt::now_ms(), "session_id": sid}).to_string();
    write_atomic(&dir.join(names::HANDOFF_PENDING_FILE), pending.as_bytes())?;
    Ok(cur)
}

/// For an SDK banto after the note: places the replace request (once the turn ends and it is idle,
/// [`sdk::after_idle`] replaces it) and holds the conversation's host (new input is refused until the start text of the
/// new conversation is passed).
pub fn after_memo_sdk(env: &Env, l: &mut Ledger, sid: Option<&str>) -> Res<()> {
    sdk::hold_for_handoff(l, env, sid)
}

/// `bnt banto handoff --file <path>`
pub fn cmd_handoff(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!("{BIN} banto {} --file <path>", names::HANDOFF_CMD);
    let a = Args::parse(rest, &["file"], &[], &usage)?;
    no_args(&a.pos, &usage)?;
    let file = a
        .val("file")
        .ok_or_else(|| Fail::usage("no --file", usage.clone()))?;
    let (mut l, ctx) = open_ctx(env)?;
    ctx.require_role(&[crate::context::RoleKind::Banto], &usage)?;
    let mut text = String::new();
    fs::File::open(file)
        .and_then(|f| f.take(MEMO_MAX_BYTES as u64 + 1).read_to_string(&mut text))
        .map_err(|e| {
            Fail::usage(
                format!("cannot read the handoff memo {file}: {e}"),
                "write it to a UTF-8 file and pass its path to --file",
            )
        })?;
    check_memo(&text)?;
    let sid = crate::agent::session_id(crate::agent::running(env), env);
    let root = env.state_root()?;
    let path = place(&root, &text, sid)?;
    let sdk = env.banto(names::SURFACE) == Some(limits::SURFACE_SDK)
        || match sid {
            Some(s) => l.read(|tx| is_sdk(tx, s))?,
            None => false,
        };
    l.write(|tx| {
        let ctx_k = match sid {
            Some(s) => {
                let mut m = read_mark(tx, s)?;
                m.memo = true;
                write_mark(tx, s, &m)?;
                m.ctx_k
            }
            None => None,
        };
        message::event(
            tx,
            None,
            ACTOR,
            names::BANTO_HANDOFF_EVENT,
            &json!({"op": OP_MEMO, "ctx_k": ctx_k, "surface": surface_name(sdk)}),
        )?;
        Ok(())
    })?;
    println!(
        "Placed the handoff memo: {} (the previous memo is {})",
        path.display(),
        names::HANDOFF_PREV_FILE
    );
    if sdk {
        after_memo_sdk(env, &mut l, sid)?;
        println!(
            "{}go on as you are ({BIN} switches the SDK banto)",
            names::NEXT_MARK
        );
    } else {
        println!(
            "{}suggest /clear to the user in one line (for example: \"The context got large, please run /clear. I will continue from the handoff memo\")",
            names::NEXT_MARK
        );
    }
    Ok(())
}

/// The banto waking up again (`bnt hook session-start`; an agent without BANTO_ROLE). With the wake mark
/// ([`names::HANDOFF_PENDING_FILE`]), a source of clear or startup, and an agent that is the banto's, it registers
/// the same way as `bnt banto register`, then removes the mark in the same write transaction (once only; a refused
/// registration keeps the mark for the next wake), and returns the text for additionalContext. Without
/// the mark, a /clear of the terminal banto gets only the unread counts ([`clear_without_note`]). None otherwise or
/// when it is not the banto.
///
/// How the banto is told apart:
/// - SDK (`BANTO_SURFACE=sdk`): convs has an open banto row with the same session_id (the terminal is that row's term)
/// - terminal: `HC_TERMINAL_ID` is the registered terminal; for clear the agent pid is the registered pid, for startup the
///   agent of the registered pid has ended (a child agent in the same terminal is refused, since the registered agent
///   is still alive)
pub fn wake(env: &Env, input: &Value) -> Res<Option<String>> {
    let str_of = |k: &str| {
        input
            .get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let Some(sid) = str_of("session_id") else {
        return Ok(None);
    };
    let source = str_of("source").unwrap_or("startup");
    if !matches!(source, "clear" | "startup") {
        return Ok(None);
    }
    // the agent calls it even when it has nothing to do with bnt, so be quiet when the root is not decided
    let Ok(root) = env.state_root() else {
        return Ok(None);
    };
    let dir = memo_dir(&root);
    let pending = dir.join(names::HANDOFF_PENDING_FILE);
    let sdk = env.banto(names::SURFACE) == Some(limits::SURFACE_SDK);
    if !pending.exists() {
        // without a note only a /clear of the terminal banto is told something (of the unread messages). Every claude
        // with the plugin runs this hook: one that is not in a terminal is left before the ledger is opened, and a
        // failure here is not the note's, so it gives nothing (the caller's fallback tells to register and read a note)
        let me = env.get(crate::env::HC_TERMINAL_VAR);
        return Ok(match me {
            Some(me) if source == "clear" && !sdk => {
                clear_without_note(&root, env, me, sid).unwrap_or(None)
            }
            _ => None,
        });
    }
    let Some(mut l) = Ledger::open_existing(&root)? else {
        return Ok(None);
    };
    l.space_guard = false;
    let pid = crate::agent::caller_pid(crate::agent::running(env), env);
    let term = l.read(|tx| banto_term_for(tx, env, sid, source, pid, sdk))?;
    let Some(term) = term else {
        return Ok(None);
    };
    let memo_path = dir.join(names::HANDOFF_FILE);
    // the mark is removed inside the write lock and only after the registration passed: a refusal keeps it for the next
    // wake, and of two SessionStarts at once only the one that removed it reads the note (the other finds no mark)
    let woke = l.write(|tx| {
        if !pending.exists() {
            return Ok(None);
        }
        // do not overwrite another banto that registered between the read and the write
        context::refuse_live_other_banto(tx, pid, Some(sid))?;
        context::register_banto(tx, &term, Some(sid), pid, false)?;
        if !sdk {
            // a terminal banto gets no turn here; the watcher of the same SessionStart sees the mark and wakes it once (an SDK host
            // runs its own turns, so no mark for it)
            wake::put_kick(tx, sid, KickMemo::Carried)?;
        }
        message::event(
            tx,
            None,
            ACTOR,
            names::BANTO_HANDOFF_EVENT,
            &json!({"op": OP_WAKE, "source": source, "surface": surface_name(sdk)}),
        )?;
        let s = crate::report::summary_scoped(tx, None, 0, None)?;
        let unread = unread_counts(tx)?;
        let memo = fs::read_to_string(&memo_path).unwrap_or_default();
        // an error here rolls the registration back and keeps nothing half done
        fs::remove_file(&pending)?;
        Ok(Some((s, unread, memo)))
    })?;
    let Some((s, (unread, asks), memo)) = woke else {
        return Ok(None);
    };
    let mut out = format!(
        "{BIN} wake: read the handoff memo of the previous conversation ({}) and go on from where it left off. \
         {BIN} has done the banto registration (the same as {BIN} banto register; terminal {term}).\n\n{}\n",
        memo_path.display(),
        memo.trim_end()
    );
    out.push_str(&format!("\n{BIN} status --brief:\n"));
    out.push_str(&crate::report::render_status(&s, true));
    out.push_str(&unread_text(unread, asks));
    // the terminal banto's agent is started by the user
    if !sdk && let Some(w) = str_of("cwd").and_then(|c| home::cwd_warning(&root, Path::new(c))) {
        out.push_str(&format!("\n{w}"));
    }
    Ok(Some(out))
}

/// A /clear of the terminal banto with no handoff note ([`wake`]): when the banto has unread messages, the new
/// conversation is told how many and the kick mark is placed (the messages delivered to the old conversation wake
/// nobody again). None when nothing is unread or the agent is not the registered banto's. The watcher of the same
/// SessionStart moves the registration to the new session.
fn clear_without_note(root: &Path, env: &Env, me: &str, sid: &str) -> Res<Option<String>> {
    let Some(mut l) = Ledger::open_existing(root)? else {
        return Ok(None);
    };
    l.space_guard = false;
    let pid = crate::agent::caller_pid(crate::agent::running(env), env);
    let text = l.read(|tx| {
        if pid.is_none()
            || context::banto_term(tx)?.as_deref() != Some(me)
            || context::banto_pid(tx)? != pid
        {
            return Ok(None);
        }
        unread_notice(tx)
    })?;
    let Some(text) = text else {
        return Ok(None);
    };
    l.write_quiet(|tx| wake::put_kick(tx, sid, KickMemo::Missing))?;
    Ok(Some(format!(
        "{BIN} wake: this conversation started after /clear with no handoff memo. {text}"
    )))
}

/// The unread messages to the banto, and the answered ledger asks among the unread (the answers are in the ledger; a
/// note need not copy them).
fn unread_counts(conn: &Connection) -> Res<(i64, usize)> {
    Ok((
        message::unread_count(conn, ACTOR, None)?,
        crate::ask::answered_open(conn, false)?.len(),
    ))
}

fn unread_text(unread: i64, asks: usize) -> String {
    format!(
        "Unread for the banto: {unread}; answered asks not yet seen: {asks} (read them with {BIN} inbox)"
    )
}

/// What a new banto conversation that gets no handoff note is told of the messages it has not read (a /clear without
/// a note, a take-over). None when nothing is unread.
pub fn unread_notice(conn: &Connection) -> Res<Option<String>> {
    let (unread, asks) = unread_counts(conn)?;
    Ok((unread > 0).then(|| unread_text(unread, asks)))
}

/// The terminal of the agent that woke up again, when it is the banto ([`wake`] tells it apart).
fn banto_term_for(
    conn: &Connection,
    env: &Env,
    sid: &str,
    source: &str,
    pid: Option<u32>,
    sdk: bool,
) -> Res<Option<String>> {
    if sdk {
        return Ok(conn
            .query_row(
                &format!(
                    "SELECT term FROM convs WHERE session_id=?1 AND role=?2 AND surface='{}' AND {}",
                    limits::SURFACE_SDK,
                    sdk::not_ended_sql()
                ),
                params![sid, context::Role::Banto.kind()],
                |r| r.get(0),
            )
            .optional()?);
    }
    let Some(me) = env.get(crate::env::HC_TERMINAL_VAR) else {
        return Ok(None);
    };
    if context::banto_term(conn)?.as_deref() != Some(me) || pid.is_none() {
        return Ok(None);
    }
    // do not overwrite another banto that is alive (the hook returns a failure note and the mark stays)
    context::refuse_live_other_banto(conn, pid, Some(sid))?;
    let fpid = context::banto_pid(conn)?;
    let ok = match source {
        "clear" => fpid == pid,
        _ => fpid.is_none_or(|f| f != pid.unwrap_or(0) && !crate::sys::pid_alive(i64::from(f))),
    };
    Ok(ok.then(|| me.to_string()))
}
