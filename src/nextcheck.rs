//! The next-steps check of the banto's Stop. When `[banto] next_steps_head` (or `BANTO_NEXT_STEPS_HEAD`) is set, the
//! Stop reads the list under that heading in the banto's last reply, and blocks once when an item names no live ledger
//! row, so that every promised step becomes a queue or backlog row that the existing wakes move.
//!
//! - It runs only for the banto's session, only with the key set, and not in a `stop_hook_active` continuation (at
//!   most one block per turn)
//! - The reply comes from [`crate::apprnotice::last_reply`]. The heading line is the last line whose text (without
//!   `#`, `*`, `_` and a trailing colon) contains the configured text; the items are the list lines after it (`- `,
//!   `* `, `1. `) and their indented continuations, up to the first other non-empty line
//! - An item is recorded when one of its words is `q<N>` of a queue item not started and not cancelled
//!   ([`queue::qref`]), `B<N>` of an open backlog item ([`backlog::bref`]), or the name of a job that is not done
//! - It fails open: no heading, no list, no reply or an unreadable ledger lets the Stop through

use std::time::Instant;

use rusqlite::Connection;
use serde_json::Value;

use crate::backlog;
use crate::config::Config;
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::handoff;
use crate::ledger::Ledger;
use crate::names;
use crate::queue;
use crate::records::{self, JobState};

/// An item longer than this is cut in the block reason (characters).
const ITEM_MAX_CHARS: usize = 80;

/// The heading or line text without markdown marks: `## Next steps:` and `**Next steps**` both give `Next steps`.
fn core(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || matches!(c, '#' | '*' | '_'))
        .trim_end_matches([':', '：'])
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '_'))
}

/// The text of a list line (`- `, `* ` or `<digits>. `) without its mark.
fn item_text(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if let Some(r) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
        return Some(r);
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0)
        .then(|| t[digits..].strip_prefix(". "))
        .flatten()
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// The items of the list under the last line that holds `head` (each item with its continuation lines, joined by a
/// space). Empty when there is no such line or no list right after it.
fn items(reply: &str, head: &str) -> Vec<String> {
    let want = core(head);
    let lines: Vec<&str> = reply.lines().collect();
    let Some(at) = lines.iter().rposition(|l| core(l).contains(want)) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    let mut base: Option<usize> = None;
    for line in &lines[at + 1..] {
        if line.trim().is_empty() {
            continue;
        }
        let ind = indent(line);
        match (item_text(line), base) {
            (Some(t), None) => {
                base = Some(ind);
                out.push(t.trim().to_string());
            }
            (Some(t), Some(b)) if ind <= b => out.push(t.trim().to_string()),
            (_, Some(b)) if ind > b => {
                if let Some(last) = out.last_mut() {
                    last.push(' ');
                    last.push_str(line.trim());
                }
            }
            _ => break,
        }
    }
    out
}

/// The words of an item that may name a row (ASCII letters, digits, `-` and `_`; anything else splits).
fn words(item: &str) -> impl Iterator<Item = &str> {
    item.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .filter(|w| !w.is_empty())
}

/// Whether `word` names a live ledger row: a queue item still to start, an open backlog item or a job not done.
fn live(conn: &Connection, word: &str) -> Res<bool> {
    if let Some(id) = queue::qref(word) {
        return Ok(
            queue::get(conn, id)?.is_some_and(|q| q.started.is_none() && q.cancelled.is_none())
        );
    }
    if let Some(id) = backlog::bref(word) {
        return Ok(backlog::get(conn, id)?.is_some_and(|b| b.is_open()));
    }
    Ok(records::get_job_full(conn, word)?.is_some_and(|j| j.state != JobState::Done))
}

fn recorded(conn: &Connection, item: &str) -> Res<bool> {
    for w in words(item) {
        if live(conn, w)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn cut(item: &str) -> String {
    match item.char_indices().nth(ITEM_MAX_CHARS) {
        Some((i, _)) => format!("{}…", &item[..i]),
        None => item.to_string(),
    }
}

/// The block reason: the count, one line per item, and the fix.
fn reason(missing: &[String]) -> String {
    let bnt = format!("~/{}", names::BIN_LINK_REL);
    let qp = names::QUEUE_AFTER_QID_PREFIX;
    let bp = names::BACKLOG_ID_PREFIX;
    let mut s = format!(
        "The reply lists {} next steps with no bnt ID ({qp}<N>, {bp}<N> or a job name):\n",
        missing.len()
    );
    for m in missing {
        s.push_str(&format!("- {}\n", cut(m)));
    }
    s.push_str(&format!(
        "Fix: record each step, then write its ID in the item (or remove the item). A clear step (no judgment, date or \
         user action): {bnt} queue add <start arguments> now (with --{after} <job>[,…] when it waits for jobs), then \
         write {qp}<N>. A step that needs judgment, a date or the user: {bnt} backlog add '<title>', then write {bp}<N>. \
         A step that a job's own notice moves: write the job name",
        after = names::QUEUE_AFTER_FLAG
    ));
    s
}

/// The next-steps check of the banto's Stop. Returns the reason when it blocks.
pub fn stop(env: &Env, input: &Value, deadline: Instant) -> Res<Option<String>> {
    let Some(head) = Config::load(env).next_steps_head(env) else {
        return Ok(None);
    };
    if input
        .get("stop_hook_active")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Ok(None);
    }
    let Some(sid) = input
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let Some(reply) = crate::apprnotice::last_reply(input) else {
        return Ok(None);
    };
    let list = items(&reply, &head);
    if list.is_empty() {
        return Ok(None);
    }
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(None);
    };
    l.space_guard = false;
    l.wait_until(deadline).map_err(Fail::from)?;
    let Ok(Some(missing)) = l.read(|tx| {
        if !handoff::is_banto_session(tx, sid)? {
            return Ok(None);
        }
        let mut missing = Vec::new();
        for it in list {
            if !recorded(tx, &it)? {
                missing.push(it);
            }
        }
        Ok(Some(missing))
    }) else {
        return Ok(None);
    };
    Ok((!missing.is_empty()).then(|| reason(&missing)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_follow_the_heading_in_any_form() {
        let reply = "Done.\n\n**Next steps:**\n- fill the PR numbers\n  after both jobs\n1. run the sweep\n\nUser: tap merge\n- not this";
        assert_eq!(
            items(reply, "## Next steps"),
            vec!["fill the PR numbers after both jobs", "run the sweep"]
        );
        assert_eq!(
            items("## Next steps\n\n* one\n### Other\n- two", "Next steps"),
            vec!["one"]
        );
        assert!(items("no heading here\n- one", "Next steps").is_empty());
    }
}
