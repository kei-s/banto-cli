//! The approval ledger. It keeps one events row for each button answer in the banto's session (the PostToolUse of
//! AskUserQuestion → `bnt hook ask-answer`) and for each thing the user says (UserPromptSubmit → `bnt hook user-prompt`).
//! Later, `post answer --approve` decides its approval route by matching these rows ([`since`], and
//! [`answered_asks`] for the ledger asks that the ui answered).
//!
//! - Nothing is written outside the banto's session ([`context::banto_session`])
//! - The answers are read from `tool_response.answers`, then `tool_input.answers`, then `toolUseResult.answers` of the
//!   same `tool_use_id` in the transcript (from the end, up to the limit of [`handoff::scan_tail`]). When none has
//!   them, nothing is written and it fails (the hook entry turns that into one incident line and exits 0)
//! - System notices that are not the user's words ([`is_system_notice`]) are not recorded, and [`since`] does not return
//!   them
//! - Nothing goes to stdout (the stdout of UserPromptSubmit enters the context)

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};

use crate::context;
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::handoff;
use crate::ledger::Ledger;
use crate::message;
use crate::names;

/// How long to wait for the ledger lock (do not keep the user's prompt waiting).
const BUSY_MS: u64 = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Clone)]
pub struct AskRecord {
    pub seq: i64,
    pub at: i64,
    pub tool_use_id: Option<String>,
    pub answers: Vec<Answer>,
}

#[derive(Debug, Clone)]
pub struct PromptRecord {
    pub seq: i64,
    pub at: i64,
    pub prompt: String,
}

#[derive(Debug, Clone, Default)]
pub struct Records {
    pub asks: Vec<AskRecord>,
    pub prompts: Vec<PromptRecord>,
}

/// The button answers and the user's words of session `sid` after `after_ms` (milliseconds), in seq order.
pub fn since(conn: &Connection, sid: &str, after_ms: i64) -> Res<Records> {
    let mut st = conn.prepare(
        "SELECT seq, at, ev, data FROM events WHERE ev IN (?1, ?2) AND at > ?3
           AND json_valid(data) AND json_extract(data, '$.session') = ?4 ORDER BY seq",
    )?;
    let rows = st
        .query_map(
            params![
                names::ASK_ANSWER_EVENT,
                names::USER_PROMPT_EVENT,
                after_ms,
                sid
            ],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Records::default();
    for (seq, at, ev, data) in rows {
        let Ok(d) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        if ev == names::ASK_ANSWER_EVENT {
            let answers = d
                .get("answers")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            Some(Answer {
                                question: x.get("question")?.as_str()?.to_string(),
                                answer: x.get("answer")?.as_str()?.to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            out.asks.push(AskRecord {
                seq,
                at,
                tool_use_id: d
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                answers,
            });
        } else if let Some(p) = d
            .get("prompt")
            .and_then(Value::as_str)
            .filter(|p| !is_system_notice(p))
        {
            out.prompts.push(PromptRecord {
                seq,
                at,
                prompt: p.to_string(),
            });
        }
    }
    Ok(out)
}

/// The ledger asks (table asks) of job `job` that the ui answered after `after_ms`, in the seq order of the answer
/// events. An ask with a `ref` other than `ref_id` is not returned. The session is not checked: the evidence is tied to
/// the banto role, not to a conversation. `seq` is the seq of the answer event ([`names::ASK_EVENT`] answer).
pub fn answered_asks(
    conn: &Connection,
    job: &str,
    ref_id: i64,
    after_ms: i64,
) -> Res<Vec<AskRecord>> {
    let mut st = conn.prepare(
        "SELECT e.seq, a.answered_at, a.answers FROM asks a JOIN events e
           ON e.ev = ?1 AND json_valid(e.data) AND json_extract(e.data, '$.op') = ?2
              AND json_extract(e.data, '$.ask') = a.id
         WHERE a.state = ?3 AND a.asker = ?4 AND a.answered_by = ?5 AND a.answered_at > ?6
           AND a.job = ?7 AND (a.ref IS NULL OR a.ref = ?8)
         ORDER BY e.seq",
    )?;
    let rows = st
        .query_map(
            params![
                names::ASK_EVENT,
                names::OP_ASK_ANSWER,
                crate::ask::AskState::Answered,
                crate::ask::ASKER,
                context::UI,
                after_ms,
                job,
                ref_id
            ],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .map(|(seq, at, ans)| AskRecord {
            seq,
            at,
            tool_use_id: None,
            answers: ans
                .and_then(|a| serde_json::from_str::<Vec<crate::ask::AnswerItem>>(&a).ok())
                .unwrap_or_default()
                .into_iter()
                .map(|x| Answer {
                    question: x.question,
                    answer: x.answer,
                })
                .collect(),
        })
        .collect())
}

/// Whether the prompt is a system notice that Claude Code inserts (Stop hook feedback, task notices, …): true when it
/// starts, after spaces, with one of [`crate::agent::system_notice_tags`]. The UserPromptSubmit input has no field for this,
/// so the text decides. A prompt that only mentions a tag word is false.
pub fn is_system_notice(prompt: &str) -> bool {
    let t = prompt.trim_start();
    crate::agent::system_notice_tags(crate::agent::RUNNING)
        .iter()
        .any(|tag| t.starts_with(tag))
}

fn str_of<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// The answer value as a string (a multiple choice that comes as an array is joined with commas, the same form as the
/// official tool_input answers).
fn answer_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => Some(
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        ),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

/// `answers` (question → chosen label) as a list of pairs. None when empty or of another shape.
fn pairs(v: Option<&Value>) -> Option<Vec<Answer>> {
    let m: &Map<String, Value> = v?.as_object()?;
    let out: Vec<Answer> = m
        .iter()
        .filter_map(|(q, a)| {
            Some(Answer {
                question: q.clone(),
                answer: answer_text(a)?,
            })
        })
        .collect();
    (!out.is_empty()).then_some(out)
}

/// `toolUseResult.answers` of the tool_result line of `tool_use_id` in the transcript (read from the end).
fn answers_in_transcript(path: &Path, id: &str) -> Option<Vec<Answer>> {
    let pat = id.as_bytes();
    handoff::scan_tail(path, |line| {
        if pat.is_empty() || !line.windows(pat.len()).any(|w| w == pat) {
            return None;
        }
        let v: Value = serde_json::from_slice(line).ok()?;
        let hit = v
            .get("message")?
            .get("content")?
            .as_array()?
            .iter()
            .any(|b| b.get("tool_use_id").and_then(Value::as_str) == Some(id));
        if !hit {
            return None;
        }
        pairs(v.get("toolUseResult")?.get("answers"))
    })
}

/// Reads the answers from the input in three steps.
pub fn answers_of(input: &Value) -> Option<Vec<Answer>> {
    pairs(input.get("tool_response").and_then(|r| r.get("answers")))
        .or_else(|| pairs(input.get("tool_input").and_then(|r| r.get("answers"))))
        .or_else(|| {
            let id = str_of(input, "tool_use_id")?;
            let path = str_of(input, "transcript_path")?;
            answers_in_transcript(Path::new(path), id)
        })
}

/// Opens the ledger and returns it when `sid` is the banto's session (None without a ledger or for another session).
fn banto_ledger(env: &Env, sid: &str) -> Res<Option<Ledger>> {
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(None);
    };
    l.conn
        .busy_timeout(Duration::from_millis(BUSY_MS))
        .map_err(Fail::from)?;
    let me = l.read(|tx| context::banto_session(tx))?;
    Ok((me.as_deref() == Some(sid)).then_some(l))
}

pub fn ask_answer(env: &Env, input: &Value) -> Res<()> {
    let Some(sid) = str_of(input, "session_id") else {
        return Ok(());
    };
    if input
        .get("tool_name")
        .and_then(Value::as_str)
        .is_some_and(|t| t != crate::agent::ask_tool(crate::agent::RUNNING))
    {
        return Ok(());
    }
    let Some(mut l) = banto_ledger(env, sid)? else {
        return Ok(());
    };
    let tool_use_id = str_of(input, "tool_use_id");
    let Some(answers) = answers_of(input) else {
        return Err(Fail::internal(format!(
            "no answer of {} in the input or the transcript (tool_use_id {}). Not recorded",
            crate::agent::ask_tool(crate::agent::RUNNING),
            tool_use_id.unwrap_or("none")
        )));
    };
    let answers: Vec<Value> = answers
        .iter()
        .map(|a| json!({"question": a.question, "answer": a.answer}))
        .collect();
    l.write_quiet(|tx| {
        message::event(
            tx,
            None,
            &format!("hook:{}", names::HOOK_ASK_ANSWER),
            names::ASK_ANSWER_EVENT,
            &json!({"session": sid, "tool_use_id": tool_use_id, "answers": answers}),
        )?;
        Ok(())
    })
}

pub fn user_prompt(env: &Env, input: &Value) -> Res<()> {
    let Some(sid) = str_of(input, "session_id") else {
        return Ok(());
    };
    let Some(prompt) = input.get("prompt").and_then(Value::as_str) else {
        return Ok(());
    };
    if is_system_notice(prompt) {
        return Ok(());
    }
    let Some(mut l) = banto_ledger(env, sid)? else {
        return Ok(());
    };
    l.write_quiet(|tx| {
        message::event(
            tx,
            None,
            &format!("hook:{}", names::HOOK_USER_PROMPT),
            names::USER_PROMPT_EVENT,
            &json!({"session": sid, "prompt": prompt}),
        )?;
        Ok(())
    })
}
