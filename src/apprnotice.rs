//! The approval notice. When `bnt post answer --approve` records an approval it prints one fixed line
//! ([`approve_notice_line`]) on stdout, and the banto's Stop ([`stop`]) makes the banto write that line in its last reply.
//!
//! - [`approve_notice_line`] is the only function that builds the line (post answer and Stop both use it)
//! - Stop looks at the events `approve` ([`names::APPROVE_EVENT`]) within [`APPROVE_NOTICE_WINDOW_MS`] that have no
//!   `approve-notified` ([`names::APPROVE_NOTIFIED_EVENT`]) yet. If the last reply holds the line, it writes
//!   `approve-notified` (delivered:true). If not, it blocks once (in a `stop_hook_active` continuation it does not block;
//!   it writes delivered:false and lets the Stop through). When the ledger cannot be read, opened or locked, it lets it
//!   through
//! - It keeps the sha256 of each `[[delegate]]` element under the state root ([`names::DELEGATE_SHA_FILE`]); when they
//!   differ from last time, the same Stop block says once "the delegation config changed: <element names…>"

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::env::Env;
use crate::error::{Fail, Res};
use crate::handoff;
use crate::ledger::Ledger;
use crate::message;
use crate::names;
use crate::timefmt;

/// Stop does not notify approvals older than this, so that a fresh install does not ask about old approvals all at once.
pub const APPROVE_NOTICE_WINDOW_MS: i64 = 60 * 60 * 1000;

const DELEGATE_HEAD: &str = "The delegation config ([[delegate]]) changed since last time.";

const HEAD: &str = "Recorded as approval:";

/// The route name (`via=` of the line). A delegated approval shows the element name as `delegated:<name>` (the `by` of
/// the approve event).
pub fn via_label(via: &str, by: Option<&str>) -> String {
    match by.map(str::trim).filter(|b| !b.is_empty()) {
        Some(b) => format!("{via}:{b}"),
        None => via.to_string(),
    }
}

/// The fixed approval line: `Recorded as approval: <job> <kind,…> via=<route> "<said>"`. Without a said (or an empty
/// one) the quotes are left out. Newlines in said become spaces, so it stays one line.
pub fn approve_notice_line(job: &str, kinds: &[&str], via: &str, said: Option<&str>) -> String {
    let mut s = format!("{HEAD} {job} {} via={via}", kinds.join(","));
    if let Some(w) = said
        .map(|w| w.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|w| !w.is_empty())
    {
        s.push_str(&format!(" \"{w}\""));
    }
    s
}

#[derive(Debug, Clone)]
struct Pending {
    message: i64,
    line: String,
}

fn line_of(data: &Value) -> Option<String> {
    let job = data.get("job")?.as_str()?;
    let kinds: Vec<&str> = data
        .get("kinds")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let via = data.get("via").and_then(Value::as_str).unwrap_or("?");
    let by = data.get("by").and_then(Value::as_str);
    let said = data.get("said").and_then(Value::as_str);
    Some(approve_notice_line(job, &kinds, &via_label(via, by), said))
}

fn pending(conn: &Connection, since: i64) -> Res<Vec<Pending>> {
    let mut st = conn.prepare(
        "SELECT e.data FROM events e WHERE e.ev=?1 AND e.at>=?2
           AND NOT EXISTS (SELECT 1 FROM events n WHERE n.ev=?3
             AND json_extract(n.data, '$.message')=json_extract(e.data, '$.message'))
         ORDER BY e.seq",
    )?;
    let rows = st
        .query_map(
            params![names::APPROVE_EVENT, since, names::APPROVE_NOTIFIED_EVENT],
            |r| r.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .iter()
        .filter_map(|d| serde_json::from_str::<Value>(d).ok())
        .filter_map(|v| {
            Some(Pending {
                message: v.get("message")?.as_i64()?,
                line: line_of(&v)?,
            })
        })
        .collect())
}

/// The text without spaces, so that differences in newlines or spacing do not miss a match.
fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The text of the last assistant line of the transcript (not sidechain), its text parts joined.
fn last_text_in(path: &Path) -> Option<String> {
    handoff::scan_tail(path, |line| {
        let has = |pat: &[u8]| line.windows(pat.len()).any(|w| w == pat);
        if !has(b"\"assistant\"") {
            return None;
        }
        let v: Value = serde_json::from_slice(line).ok()?;
        if v.get("type").and_then(Value::as_str) != Some("assistant")
            || v.get("isSidechain").and_then(Value::as_bool) == Some(true)
        {
            return None;
        }
        let c = v.get("message")?.get("content")?;
        let text = match c {
            Value::String(s) => s.clone(),
            Value::Array(a) => a
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => return None,
        };
        (!text.trim().is_empty()).then_some(text)
    })
}

/// The last reply: `last_assistant_message` of the Stop input first, else the transcript.
fn last_reply(input: &Value) -> Option<String> {
    if let Some(s) = input
        .get("last_assistant_message")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return Some(s.to_string());
    }
    input
        .get("transcript_path")
        .and_then(Value::as_str)
        .and_then(|p| last_text_in(Path::new(p)))
}

pub fn reason(lines: &[String]) -> String {
    format!(
        "An approval was recorded, but the reply lacks the fixed line. Write these lines to the user as they are:\n{}",
        lines.join("\n")
    )
}

/// The approval notice of the banto's Stop. Returns the reason when it blocks.
pub fn stop(env: &Env, input: &Value, busy_ms: u64) -> Res<Option<String>> {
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
    l.space_guard = false;
    l.conn
        .busy_timeout(Duration::from_millis(busy_ms))
        .map_err(Fail::from)?;
    let since = timefmt::now_ms() - APPROVE_NOTICE_WINDOW_MS;
    let Ok(Some(todo)) = l.read(|tx| {
        if !handoff::is_banto_session(tx, sid)? {
            return Ok(None);
        }
        Ok(Some(pending(tx, since)?))
    }) else {
        return Ok(None);
    };
    let active = input
        .get("stop_hook_active")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let changed = if active {
        None
    } else {
        delegate_change(env, &l.root)
    };
    let approvals = approval_reason(&mut l, input, todo, active);
    let parts: Vec<String> = changed.into_iter().chain(approvals).collect();
    Ok((!parts.is_empty()).then(|| parts.join("\n\n")))
}

/// When the sha256 of a `[[delegate]]` element differs from the record, rewrites the record and returns the notice (so
/// it is said once). When the record cannot be read or written, says nothing, so that it does not block every time.
fn delegate_change(env: &Env, root: &Path) -> Option<String> {
    let now = crate::delegate::element_shas(&crate::config::Config::load(env));
    let prev = crate::delegate::read_shas(root).ok()?;
    let names = crate::delegate::changed_elements(&prev, &now);
    crate::delegate::write_shas(root, &now).ok()?;
    if names.is_empty() {
        return None;
    }
    Some(format!(
        "{}\nDelegation changed: {}\n(write the \"Delegation changed:\" line to the user as it is. Delegation passes only the decisions that show a delegation line in the inbox)",
        DELEGATE_HEAD,
        names.join(", ")
    ))
}

/// The block reason for approvals whose fixed line is not in the reply.
fn approval_reason(
    l: &mut Ledger,
    input: &Value,
    todo: Vec<Pending>,
    active: bool,
) -> Option<String> {
    if todo.is_empty() {
        return None;
    }
    let reply = last_reply(input)?;
    let reply = squash(&reply);
    let (done, rest): (Vec<Pending>, Vec<Pending>) = todo
        .into_iter()
        .partition(|p| reply.contains(&squash(&p.line)));
    let mut marks: Vec<(i64, bool)> = done.iter().map(|p| (p.message, true)).collect();
    if active {
        marks.extend(rest.iter().map(|p| (p.message, false)));
    }
    if !marks.is_empty() {
        // let it through even when this cannot be written (the next Stop looks again)
        let _ = l.write_quiet(|tx| {
            for (m, delivered) in &marks {
                message::event(
                    tx,
                    None,
                    "banto",
                    names::APPROVE_NOTIFIED_EVENT,
                    &json!({"message": m, "delivered": delivered}),
                )?;
            }
            Ok(())
        });
    }
    if active || rest.is_empty() {
        return None;
    }
    Some(reason(
        &rest.into_iter().map(|p| p.line).collect::<Vec<_>>(),
    ))
}
