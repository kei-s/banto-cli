//! The way for the banto to put its questions in the ledger (table asks).
//!
//! - `bnt ask --ref <message ID>`, `bnt ask --job <job> --question … --option …` (the banto only, and only for an SDK
//!   banto with `[ask] channel = ledger`; otherwise exit 5): puts one ask
//! - `bnt ask answer a<N> --choice 1=2|<stdin>` (ui only): writes the answer once
//! - `bnt ask withdraw a<N>` (banto), `bnt ask list`, `bnt show a<N>`
//! - When the ref message closes (answered, withdrawn, done), its open asks are withdrawn in the same transaction as
//!   that write ([`withdraw_closed_refs`], called by `Ledger::write_quiet` before the commit). When the banto registers
//!   a terminal that is not SDK, its open asks are withdrawn ([`withdraw_if_not_sdk`], called by
//!   `context::register_banto`)
//! - Every write puts one line in events (ev=[`names::ASK_EVENT`])
//! - Every write of an asks row is one of the functions of [`transition`] (open, answer, withdraw, see, woke); whether
//!   an answered ask was relayed is [`Relayed`], read again each time
//!
//! The JSON for the UI (open_asks and open_messages[].ask of `status --json`, asks of `show <job> --json`) comes from
//! jsonout through [`ask_json`]. The `--approve` match reads them in `message::decide_via` through
//! `apprledger::answered_asks`. `deliver::wake_ask` wakes the banto after an answer (only an SDK banto; when it cannot
//! be passed, while working and so on, `sdk::after_idle` picks it up).

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::Config;
use crate::context::{self, Ctx, RoleKind};
use crate::ctx::{Args, no_args, open_ctx, read_body_opt};
use crate::decisions;
use crate::env::Env;
use crate::error::{Code, Fail, Reason, Res};
use crate::message;
use crate::names::{self, BIN};
use crate::records::first_line;
use crate::sdk;
use crate::timefmt;

crate::word::word_enum! {
    /// `asks.state` (the words of the CHECK of the asks table).
    pub enum AskState {
        Open => "open",
        Answered => "answered",
        Withdrawn => "withdrawn",
    }
}

/// Why an ask that is not open refuses the transitions `answer` and `withdraw` ([`AskState::open`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotOpen {
    Answered,
    Withdrawn,
}

impl AskState {
    /// The guard of the transitions `answer` (open -> answered) and `withdraw` (open -> withdrawn): only an open ask
    /// moves, and the others say which end they reached.
    pub const fn open(self) -> Result<(), NotOpen> {
        match self {
            AskState::Open => Ok(()),
            AskState::Answered => Err(NotOpen::Answered),
            AskState::Withdrawn => Err(NotOpen::Withdrawn),
        }
    }
}

/// The role that puts asks (only the banto for now).
pub(crate) const ASKER: RoleKind = RoleKind::Banto;
/// The events actor when bnt itself withdraws an ask.
const ACTOR_BANTO: &str = "bnt";
/// The length limit of a heading (the header of AskUserQuestion).
const HEADER_MAX: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opt {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

/// One question (in the shape of AskUserQuestion's input; `recommend_index` starts at 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub question: String,
    #[serde(default)]
    pub header: String,
    pub options: Vec<Opt>,
    #[serde(default)]
    pub recommend_index: Option<u32>,
    #[serde(default)]
    pub multi_select: bool,
    /// The parts of the decision the question was built from (empty for a declaration question and a free question), so
    /// a UI can show them apart from the joined `question`.
    #[serde(default, flatten)]
    pub fields: DecisionFields,
}

/// The parts of a decision ([`decisions::Decision`]) that a question built from it carries; each key is left out when empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionFields {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub decide: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub recommend: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub if_not: String,
    /// the approval kinds the answer needs (the decision's `approve`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approve: Vec<String>,
    /// how the choice can be undone (the decision's optional `undo`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<String>,
    /// what was not checked for the decision (its optional `unverified`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unverified: Option<String>,
}

/// An optional decision part, trimmed; None when not written or empty (so the key is left out of the JSON).
fn written(v: Option<&str>) -> Option<String> {
    v.map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

/// One answer (the same shape as `answers` of the ask-answer of `apprledger`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerItem {
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Clone)]
pub struct Ask {
    pub id: i64,
    pub at: i64,
    pub job: Option<String>,
    pub ref_: Option<i64>,
    pub asker: String,
    pub questions: Vec<Question>,
    pub state: AskState,
    pub answers: Option<Vec<AnswerItem>>,
    pub answered_at: Option<i64>,
    pub answered_by: Option<String>,
    pub withdrawn_why: Option<String>,
    /// The conversation last woken for it before it was seen (`woke_session`; [`to_wake`] reads it)
    pub woke_session: Option<String>,
    /// How many conversations it woke before it was seen (`wakes`; [`to_wake`] stops at [`crate::limits::ASK_WAKES_MAX`])
    pub wakes: i64,
    pub seen_at: Option<i64>,
    /// The conversation bubble it came from (`bnt ask --conv`; column `conv`)
    pub conv: Option<ConvMark>,
}

/// The uuid of a conversation bubble (`--conv <uuid>`, or `turn.text_uuid` of the host's `GET /state`): the
/// 8-4-4-4-12 hex form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BubbleUuid(String);

impl BubbleUuid {
    pub fn parse(s: &str) -> Option<BubbleUuid> {
        let parts: Vec<&str> = s.split('-').collect();
        let ok = parts.len() == 5
            && parts
                .iter()
                .zip([8, 4, 4, 4, 12])
                .all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()));
        ok.then(|| BubbleUuid(s.to_string()))
    }
}

/// The conversation bubble an ask came from (`asks.conv`, `conv` of [`ask_json`]): the banto's SDK conversation (its
/// terminal, session and generation, the generation a number like `convs.epoch`) and the bubble's uuid in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvMark {
    pub term: String,
    pub session_id: String,
    #[serde(deserialize_with = "epoch_of_row")]
    pub epoch: i64,
    pub uuid: BubbleUuid,
}

/// Reads the generation of an `asks.conv` row: a number, or the string that rows written before JSON 4 hold ("3").
fn epoch_of_row<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Epoch {
        Number(i64),
        Text(String),
    }
    match Epoch::deserialize(d)? {
        Epoch::Number(n) => Ok(n),
        Epoch::Text(t) => t.parse().map_err(serde::de::Error::custom),
    }
}

/// `--conv` as given: bare (the uuid of the host's current turn) or with a uuid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvArg {
    Turn,
    Given(BubbleUuid),
}

/// The columns [`row`] reads (`session` and `woke_at` are written for the record but no judgment reads them).
const COLS: &str = "id, at, job, ref, asker, questions, state, answers, answered_at, answered_by, withdrawn_why, woke_session, seen_at, wakes, conv";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Ask> {
    let qs: String = r.get(5)?;
    let ans: Option<String> = r.get(7)?;
    Ok(Ask {
        id: r.get(0)?,
        at: r.get(1)?,
        job: r.get(2)?,
        ref_: r.get(3)?,
        asker: r.get(4)?,
        // an unreadable row counts as empty, so that a row broken by hand does not stop the whole list
        questions: serde_json::from_str(&qs).unwrap_or_default(),
        state: r.get(6)?,
        answers: ans.and_then(|a| serde_json::from_str(&a).ok()),
        answered_at: r.get(8)?,
        answered_by: r.get(9)?,
        withdrawn_why: r.get(10)?,
        woke_session: r.get(11)?,
        seen_at: r.get(12)?,
        wakes: r.get(13)?,
        // like questions, an unreadable mark counts as none
        conv: r
            .get::<_, Option<String>>(14)?
            .and_then(|c| serde_json::from_str(&c).ok()),
    })
}

pub fn fmt_id(id: i64) -> String {
    format!("{}{id}", names::ASK_ID_PREFIX)
}

/// Takes `a12` and `12`.
pub fn parse_id(s: &str) -> Res<i64> {
    let p = names::ASK_ID_PREFIX;
    let d = s.strip_prefix(p).unwrap_or(s);
    d.parse::<i64>().ok().filter(|n| *n > 0).ok_or_else(|| {
        Fail::usage(
            format!("cannot read the ask ID: {s}"),
            format!("give it as {p}<number> (e.g. {p}3. See {BIN} ask list)"),
        )
    })
}

/// Whether it has the form `a12` (to tell `show a<N>` apart).
pub fn looks_like_id(s: &str) -> bool {
    s.strip_prefix(names::ASK_ID_PREFIX)
        .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
}

pub fn get(conn: &Connection, id: i64) -> Res<Option<Ask>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLS} FROM asks WHERE id=?1"),
            params![id],
            row,
        )
        .optional()?)
}

/// Which asks `ask list` gives.
#[derive(Debug, Clone, Copy)]
pub enum Which {
    /// The open asks (the default).
    Open,
    /// All asks (`--all`), narrowed by `--since` and `--limit`.
    All(Window),
}

/// `--since <ms>` and `--limit N` of `ask list --all`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Window {
    /// Only asks answered at or after this time (answered_at, epoch ms).
    pub since: Option<i64>,
    /// Only the N newest: by answered_at with `since`, by id without it.
    pub limit: Option<std::num::NonZeroU32>,
}

/// By default the open asks (oldest first); `all` gives all of them.
pub fn list(conn: &Connection, all: bool) -> Res<Vec<Ask>> {
    list_which(
        conn,
        if all {
            Which::All(Window::default())
        } else {
            Which::Open
        },
    )
}

/// The asks of `which`, oldest first by id. The window is applied in SQL.
pub fn list_which(conn: &Connection, which: Which) -> Res<Vec<Ask>> {
    let (filter, newest, since, limit) = match which {
        Which::Open => (format!("state='{}'", AskState::Open), "id", None, None),
        Which::All(Window { since, limit }) => (
            "(?1 IS NULL OR answered_at >= ?1)".to_string(),
            if since.is_some() { "answered_at" } else { "id" },
            since,
            limit,
        ),
    };
    // LIMIT -1 is no limit in SQLite
    let limit = limit.map_or(-1, |n| i64::from(n.get()));
    let mut st = conn.prepare(&format!(
        "SELECT {COLS} FROM (SELECT * FROM asks WHERE {filter} ORDER BY {newest} DESC, id DESC LIMIT ?2) ORDER BY id"
    ))?;
    let rows = st
        .query_map(params![since, limit], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// All asks of the job (any state, oldest first; asks of `show <job> --json`).
pub fn of_job(conn: &Connection, job: &str) -> Res<Vec<Ask>> {
    let mut st = conn.prepare(&format!("SELECT {COLS} FROM asks WHERE job=?1 ORDER BY id"))?;
    let rows = st
        .query_map(params![job], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The IDs of the open asks that have a message as ref (message ID → ask ID; open_messages[].ask of `status --json`).
pub fn open_by_ref(conn: &Connection) -> Res<std::collections::HashMap<i64, i64>> {
    let mut st = conn.prepare(&format!(
        "SELECT ref, min(id) FROM asks WHERE state='{open}' AND ref IS NOT NULL GROUP BY ref",
        open = AskState::Open
    ))?;
    let rows = st
        .query_map([], |x| Ok((x.get(0)?, x.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// (id, state, answered_at) of the last ask of a ref ([`last_by_ref`]).
pub type LastAsk = (i64, AskState, Option<i64>);

/// (id, state, answered_at) of the last ask (largest id, any state) per ref: `last_ask`, `ask_state` and
/// `ask_answered_at` of open_messages[] in `status --json`.
pub fn last_by_ref(conn: &Connection) -> Res<std::collections::HashMap<i64, LastAsk>> {
    let mut st = conn.prepare(
        "SELECT a.ref, a.id, a.state, a.answered_at FROM asks a
           JOIN (SELECT ref, max(id) AS id FROM asks WHERE ref IS NOT NULL GROUP BY ref) l
             ON a.id = l.id",
    )?;
    let rows = st
        .query_map([], |x| Ok((x.get(0)?, (x.get(1)?, x.get(2)?, x.get(3)?))))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn no_ask(id: i64) -> Fail {
    Fail::new(
        Code::Unanswerable,
        format!("no ask {}", fmt_id(id)),
        format!("see the IDs with {BIN} ask list --all"),
    )
    .with_reason(Reason::NoAsk)
}

/// The SDK conversation of the registered banto (role banto, surface sdk, not lost or closed). Found whether the
/// registered terminal name is the conversation's terminal name or the hc address remembered for the conversation
/// ([`context::term_addr`]; ledgers where register stored the address).
pub fn banto_sdk_conv(conn: &Connection) -> Res<Option<sdk::Conv>> {
    let Some(term) = context::banto_term(conn)? else {
        return Ok(None);
    };
    sdk::banto_conv_for(conn, None, Some(&term), false)
}

/// Whether the banto is an SDK conversation ([`banto_sdk_conv`] exists). `BANTO_SURFACE` in env is not read: the ledger
/// is the source.
pub fn banto_is_sdk(conn: &Connection) -> Res<bool> {
    Ok(banto_sdk_conv(conn)?.is_some())
}

/// Withdraws the open asks whose ref message closed (answered, withdrawn, done; `withdrawn_why` is ref-closed). Every
/// write goes through this before its commit (`Ledger::write_quiet`), so each way of closing a message need not call it.
pub fn withdraw_closed_refs(conn: &Connection) -> Res<Vec<i64>> {
    let mut st = conn.prepare(&format!(
        "SELECT {} FROM asks a JOIN messages m ON m.id = a.ref
         WHERE a.state='{open}' AND (m.done_at IS NOT NULL OR m.superseded=1) ORDER BY a.id",
        COLS.split(", ")
            .map(|c| format!("a.{c}"))
            .collect::<Vec<_>>()
            .join(", "),
        open = AskState::Open
    ))?;
    let hits = st
        .query_map([], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for a in hits {
        transition::withdraw(conn, &a, ACTOR_BANTO, names::ASK_WHY_REF_CLOSED)?;
        out.push(a.id);
    }
    Ok(out)
}

/// After the banto registers (same transaction): when the banto is not SDK, withdraws the open asks (surface-changed).
/// Answered asks stay: the user answered them, and a change of banto does not change that evidence.
pub fn withdraw_if_not_sdk(conn: &Connection) -> Res<Vec<i64>> {
    if banto_is_sdk(conn)? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for a in list(conn, false)?
        .into_iter()
        .filter(|a| a.asker == ASKER.as_str())
    {
        transition::withdraw(conn, &a, ACTOR_BANTO, names::ASK_WHY_SURFACE_CHANGED)?;
        out.push(a.id);
    }
    Ok(out)
}

/// The naming of the job at the head of the question text (the job name, and `#n` when there is a PR).
fn naming(conn: &Connection, job: &str) -> Res<String> {
    let pr = crate::records::get_job_full(conn, job)?
        .and_then(|r| r.pr_url)
        .as_deref()
        .and_then(|u| u.rsplit_once("/pull/"))
        .and_then(|(_, n)| n.trim_end_matches('/').parse::<u64>().ok());
    Ok(match pr {
        Some(n) => format!("{job} (#{n})"),
        None => job.to_string(),
    })
}

/// Builds the questions from the message's decisions (one question per decision; the options are the decision's options,
/// the recommendation is recommend_index; with `later`, a "later" option at the end).
pub fn questions_from_decisions(
    name: &str,
    pts: &[decisions::Decision],
    later: bool,
) -> Vec<Question> {
    pts.iter()
        .map(|p| {
            let mut q = format!("{name}: {}", p.title.trim());
            if !p.decide.trim().is_empty() {
                q.push_str(&format!(". {}", p.decide.trim()));
            }
            let mut options: Vec<Opt> = p
                .options
                .iter()
                .map(|o| Opt {
                    label: o.clone(),
                    description: String::new(),
                })
                .collect();
            if later {
                options.push(Opt {
                    label: names::ASK_LATER_LABEL.into(),
                    description: String::new(),
                });
            }
            Question {
                question: q,
                header: p.title.trim().chars().take(HEADER_MAX).collect(),
                options,
                recommend_index: p.recommend_index,
                multi_select: false,
                fields: DecisionFields {
                    title: p.title.trim().to_string(),
                    decide: p.decide.trim().to_string(),
                    recommend: p.recommend.trim().to_string(),
                    reason: p.reason.trim().to_string(),
                    if_not: p.if_not.trim().to_string(),
                    approve: p.approvals().to_vec(),
                    undo: written(p.undo.as_deref()),
                    unverified: written(p.unverified.as_deref()),
                },
            }
        })
        .collect()
}

/// The one question of an ask on a declaration info ([`message::is_declare`]): its first line after the naming, the
/// options [`names::DECLARE_ANSWERS`] (and "later" with `later`), no recommendation (the banto judges by its guide).
fn declare_questions(name: &str, body: &str, later: bool) -> Vec<Question> {
    let mut options: Vec<Opt> = names::DECLARE_ANSWERS
        .iter()
        .map(|w| Opt {
            label: (*w).into(),
            description: String::new(),
        })
        .collect();
    if later {
        options.push(Opt {
            label: names::ASK_LATER_LABEL.into(),
            description: String::new(),
        });
    }
    vec![Question {
        question: format!("{name}: {}", first_line(body, 200)),
        header: names::DECLARE_INFO_MARK
            .trim_end_matches(':')
            .chars()
            .take(HEADER_MAX)
            .collect(),
        options,
        recommend_index: None,
        multi_select: false,
        fields: DecisionFields::default(),
    }]
}

/// The `post answer` line that relays the answer `word` (one of [`names::DECLARE_ANSWERS`]) to the declaration info
/// `id`: the word is the body (an info has no decisions, so `--choice` does not apply). Used by `show --answer-line` and
/// by the line of an answered ask in inbox ([`inbox_lines`]).
pub(crate) fn declare_answer_line(id: i64, word: &str) -> String {
    format!(
        "printf '%s' '{word}' | ~/{} post answer {id}",
        names::BIN_LINK_REL
    )
}

fn message_decisions(m: &message::MessageRow) -> Vec<decisions::Decision> {
    m.decisions
        .as_deref()
        .and_then(|p| serde_json::from_str(p).ok())
        .unwrap_or_default()
}

/// What the ask is built from.
pub enum Spec {
    /// from the decisions of the ref message (a declaration info: from [`names::DECLARE_ANSWERS`])
    Ref { message: i64, later: bool },
    /// a question without decisions (job is None when it is not tied to a job)
    Free {
        job: Option<String>,
        question: String,
        options: Vec<Opt>,
        recommend: Option<u32>,
    },
}

/// The write of `bnt ask` (inside the caller's `BEGIN IMMEDIATE`; the caller checks who may ask). Returns the ask and
/// whether it reran an earlier ask. A rerun keeps the first ask's `conv`.
pub fn put(
    conn: &Connection,
    session: Option<&str>,
    spec: &Spec,
    conv: Option<&ConvMark>,
) -> Res<(Ask, bool)> {
    let (job, ref_, questions) = match spec {
        Spec::Ref { message: id, later } => {
            let m = message::get_message(conn, *id)?.ok_or_else(|| {
                Fail::new(
                    Code::Unanswerable,
                    format!("no message {id}"),
                    format!("{BIN} ask --ref <message-id> (the id at the left of {BIN} inbox)"),
                )
                .with_reason(Reason::NoMessage)
            })?;
            let declare = message::is_declare(conn, m.id, m.kind, &m.body)?;
            if m.recipient != "banto" || !(m.kind.needs_answer() || declare) {
                return Err(Fail::new(
                    Code::Unanswerable,
                    format!(
                        "message {id} is not a question, final or declaration info to the banto ({})",
                        m.kind
                    ),
                    "asks can be put only on a question or final to the banto, or a declaration info (post info --declare)",
                )
                .with_reason(Reason::NotAnswerable));
            }
            if m.state == message::MessageState::Withdrawn {
                return Err(Fail::new(
                    Code::Already,
                    format!("message {id} is withdrawn"),
                    "nothing to do (no ask is put)",
                )
                .with_reason(Reason::Superseded));
            }
            let answered: Option<i64> = conn
                .query_row(
                    "SELECT id FROM messages WHERE kind='answer' AND ref=?1 ORDER BY id LIMIT 1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(a) = answered {
                return Err(Fail::new(
                    Code::Already,
                    format!("message {id} already has answer {a}"),
                    "nothing to do (no ask is put)",
                )
                .with_reason(Reason::Answered));
            }
            if m.state == message::MessageState::Done {
                return Err(Fail::new(
                    Code::Already,
                    format!("message {id} is already done (no answer)"),
                    "nothing to do (no ask is put)",
                )
                .with_reason(Reason::MessageDone));
            }
            let r = message::get_job(conn, &m.job)?.ok_or_else(|| {
                Fail::context(
                    format!("no job {} in the ledger", m.job),
                    "check the job name",
                )
            })?;
            message::require_open(&r)?;
            let name = naming(conn, &r.name)?;
            let questions = if declare {
                declare_questions(&name, &m.body, *later)
            } else {
                questions_from_decisions(&name, &message_decisions(&m), *later)
            };
            if questions.is_empty() {
                return Err(Fail::usage(
                    format!("message {id} has no decisions (--ref cannot build the ask)"),
                    format!(
                        "build it with {BIN} ask --job {} --question '<question>' --option '<label>' --option '<label>'",
                        r.name
                    ),
                ));
            }
            (Some(r.name), Some(*id), questions)
        }
        Spec::Free {
            job,
            question,
            options,
            recommend,
        } => {
            let (job, text) = match job {
                Some(arg) => {
                    let r = message::resolve_job(conn, arg)?;
                    message::require_open(&r)?;
                    let name = naming(conn, &r.name)?;
                    (Some(r.name), format!("{name}: {}", question.trim()))
                }
                None => (None, question.trim().to_string()),
            };
            (
                job,
                None,
                vec![Question {
                    question: text,
                    header: String::new(),
                    options: options.clone(),
                    recommend_index: *recommend,
                    multi_select: false,
                    fields: DecisionFields::default(),
                }],
            )
        }
    };
    let qjson = serde_json::to_string(&questions)?;
    // when the same message (--ref), or the same job with the same content (no ref), has an open ask: the same content is a
    // rerun, other content exit 7
    let same: Vec<Ask> = list(conn, false)?
        .into_iter()
        .filter(|a| match ref_ {
            Some(r) => a.ref_ == Some(r),
            None => a.ref_.is_none() && a.job == job && a.questions == questions,
        })
        .collect();
    if let Some(prev) = same.into_iter().next() {
        if prev.questions == questions {
            return Ok((prev, true));
        }
        return Err(Fail::new(
            Code::Already,
            format!(
                "message {} already has open ask {} (with different content)",
                ref_.unwrap_or_default(),
                fmt_id(prev.id)
            ),
            format!(
                "to put it again, run {BIN} ask withdraw {} first",
                fmt_id(prev.id)
            ),
        )
        .with_reason(Reason::AskOpen));
    }
    let conv = conv.map(serde_json::to_string).transpose()?;
    let id = transition::open(
        conn,
        job.as_deref(),
        ref_,
        session,
        &qjson,
        conv.as_deref(),
        timefmt::now_ms(),
    )?;
    let a = get(conn, id)?.ok_or_else(|| no_ask(id))?;
    Ok((a, false))
}

fn mismatch(msg: String, id: i64) -> Fail {
    Fail::new(
        Code::Guard,
        msg,
        format!(
            "check the number of questions and options with {BIN} show {} and fix --choice",
            fmt_id(id)
        ),
    )
    .with_reason(Reason::ChoiceMismatch)
}

/// Builds the answers from the chosen numbers (question → option, from 1) and the text. Questions without a choice get
/// the text. Numbers that do not fit, or a question left without an answer, are exit 5.
fn build_answers(
    a: &Ask,
    choice: Option<&BTreeMap<u32, u32>>,
    text: Option<&str>,
) -> Res<Vec<AnswerItem>> {
    if let Some(c) = choice
        && let Some((n, _)) = c.iter().find(|(n, _)| **n as usize > a.questions.len())
    {
        return Err(mismatch(
            format!(
                "--choice {n}=… does not match the number of questions of ask {} ({})",
                fmt_id(a.id),
                a.questions.len()
            ),
            a.id,
        ));
    }
    let mut out = Vec::new();
    for (i, q) in a.questions.iter().enumerate() {
        let n = crate::num::count_u32(i) + 1;
        let answer = match choice.and_then(|c| c.get(&n)) {
            Some(k) => q
                .options
                .get((*k as usize).wrapping_sub(1))
                .map(|o| o.label.clone())
                .ok_or_else(|| {
                    mismatch(
                        format!(
                            "--choice {n}={k} does not match the number of options of question {n} of ask {} ({})",
                            fmt_id(a.id),
                            q.options.len()
                        ),
                        a.id,
                    )
                })?,
            None => match text {
                Some(t) => t.to_string(),
                None => {
                    return Err(mismatch(
                        format!("no answer to question {n} of ask {}", fmt_id(a.id)),
                        a.id,
                    ));
                }
            },
        };
        out.push(AnswerItem {
            question: q.question.clone(),
            answer,
        });
    }
    Ok(out)
}

/// The write of `bnt ask answer` (ui only; inside the caller's `BEGIN IMMEDIATE`). Returns the ask and whether it was a
/// rerun.
pub fn answer(
    conn: &Connection,
    ctx: &Ctx,
    id: i64,
    choice: Option<&BTreeMap<u32, u32>>,
    text: Option<&str>,
) -> Res<(Ask, bool)> {
    let role = ctx.require_role(&[RoleKind::Ui], &format!("{BIN} {} answer", names::ASK_CMD))?;
    let a = get(conn, id)?.ok_or_else(|| no_ask(id))?;
    match a.state.open() {
        Err(NotOpen::Withdrawn) => {
            return Err(Fail::new(
                Code::Already,
                format!(
                    "ask {} is withdrawn ({})",
                    fmt_id(id),
                    a.withdrawn_why.as_deref().unwrap_or("no reason")
                ),
                "nothing to do (close the card)",
            )
            .with_reason(Reason::Superseded));
        }
        Err(NotOpen::Answered) => {
            let again = build_answers(&a, choice, text).ok();
            if again.is_some() && again == a.answers {
                return Ok((a, true));
            }
            return Err(Fail::new(
                Code::Already,
                format!("ask {} is already answered", fmt_id(id)),
                "nothing to do (one answer only. To add more, tell the banto)",
            )
            .with_reason(Reason::Answered));
        }
        Ok(()) => {}
    }
    if let Some(r) = a.job.as_deref()
        && let Some(r) = message::get_job(conn, r)?
    {
        message::require_open(&r)?;
    }
    let answers = build_answers(&a, choice, text)?;
    transition::answer(conn, &a, &answers, &role.addr(), timefmt::now_ms())?;
    let a = get(conn, id)?.ok_or_else(|| no_ask(id))?;
    Ok((a, false))
}

/// `bnt ask withdraw` (banto). True when withdrawn, false when it already was. An answered ask is exit 7.
pub fn withdraw(conn: &Connection, ctx: &Ctx, id: i64, reason: Option<&str>) -> Res<bool> {
    ctx.require_role(&[ASKER], &format!("{BIN} {} withdraw", names::ASK_CMD))?;
    let a = get(conn, id)?.ok_or_else(|| no_ask(id))?;
    match a.state.open() {
        Err(NotOpen::Withdrawn) => Ok(false),
        Err(NotOpen::Answered) => Err(Fail::new(
            Code::Already,
            format!("ask {} has an answer (not withdrawn)", fmt_id(id)),
            format!("read the answer with {BIN} inbox"),
        )
        .with_reason(Reason::Answered)),
        Ok(()) => {
            transition::withdraw(
                conn,
                &a,
                ASKER.as_str(),
                reason.unwrap_or(names::ASK_WHY_WITHDRAW),
            )?;
            Ok(true)
        }
    }
}

/// Why an answered ask counts as relayed: the one rule of `bnt inbox` and the handoff ([`answered_open`]), the wake
/// notice ([`to_wake`]) and the Stop check and the rewake (`askrelay::unrelayed`), so they all agree. It is not stored in
/// the ledger: [`answered`] reads it again each time. Only an ask with a ref can be relayed (no answer message can be
/// matched to an ask without one; it is shown until `seen_at`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relayed {
    /// A message of kind answer refers to the ref message (`bnt post answer <ref>`)
    Answered,
    /// The ref message is done or withdrawn
    RefClosed,
    /// The ref message's job is done
    JobDone,
    /// A newer ask is on the same ref (the banto read the answer and asked again)
    AskedAgain,
}

impl Relayed {
    /// The rule: each condition with its SQL on the asks row `a`, in the order it is tried (the first that holds is
    /// the reason). All are false for an ask without a ref.
    const RULE: [(Relayed, &str); 4] = [
        (
            Relayed::Answered,
            "EXISTS (SELECT 1 FROM messages rx WHERE rx.kind='answer' AND rx.ref=a.ref)",
        ),
        (
            Relayed::RefClosed,
            "EXISTS (SELECT 1 FROM messages rm WHERE rm.id=a.ref AND (rm.done_at IS NOT NULL OR rm.superseded<>0))",
        ),
        (
            Relayed::JobDone,
            "EXISTS (SELECT 1 FROM messages rm JOIN jobs rr ON rr.name=rm.job WHERE rm.id=a.ref AND rr.state='done')",
        ),
        (
            Relayed::AskedAgain,
            "EXISTS (SELECT 1 FROM asks rn WHERE rn.ref=a.ref AND rn.id>a.id)",
        ),
    ];
}

/// The banto's answered asks, oldest first, each with why it counts as relayed ([`Relayed::RULE`]; None: not relayed
/// yet).
pub(crate) fn answered(conn: &Connection) -> Res<Vec<(Ask, Option<Relayed>)>> {
    let n = COLS.split(", ").count();
    let rule: Vec<&str> = Relayed::RULE.iter().map(|(_, sql)| *sql).collect();
    let mut st = conn.prepare(&format!(
        "SELECT {COLS}, {} FROM asks a WHERE state='{answered}' AND asker=?1 ORDER BY id",
        rule.join(", "),
        answered = AskState::Answered
    ))?;
    let rows = st
        .query_map(params![ASKER], |r| {
            let mut why = None;
            for (i, (reason, _)) in Relayed::RULE.iter().enumerate() {
                if r.get::<_, bool>(n + i)? {
                    why = Some(*reason);
                    break;
                }
            }
            Ok((row(r)?, why))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Of [`answered`], the ones the banto has not handled yet: not relayed, and either not read yet (`seen_at` NULL) or
/// on a ref message. An ask with a ref stays until it is relayed, even after an inbox printed it (the Stop check waits
/// for the same); a refless ask has nothing to relay, so it stays only until read.
fn unhandled(all: Vec<(Ask, Option<Relayed>)>) -> Vec<Ask> {
    all.into_iter()
        .filter(|(a, r)| r.is_none() && (a.seen_at.is_none() || a.ref_.is_some()))
        .map(|(a, _)| a)
        .collect()
}

/// The answered asks the banto has not handled yet ([`unhandled`]), oldest first. `bnt inbox` lists these at its head
/// and the wake notice ([`to_wake`]) names all of them. With `mark`, the ones not read yet are seen
/// ([`transition::see`]; the same write as the read mark of inbox).
pub fn answered_open(conn: &Connection, mark: bool) -> Res<Vec<Ask>> {
    let rows = unhandled(answered(conn)?);
    if mark {
        let now = timefmt::now_ms();
        for a in rows.iter().filter(|a| a.seen_at.is_none()) {
            transition::see(conn, a, now)?;
        }
    }
    Ok(rows)
}

/// The oldest answered ask on message `ref_id` that the banto has not read (`seen_at`) or relayed ([`Relayed`]). The
/// banto's `post answer <ref_id>` is refused while there is one, so that it reads the user's answer first
/// (`message::post_answer`; spec/Wake.qnt BantoAnswer).
pub fn unread_answer_on(conn: &Connection, ref_id: i64) -> Res<Option<Ask>> {
    Ok(answered(conn)?
        .into_iter()
        .find(|(a, r)| r.is_none() && a.seen_at.is_none() && a.ref_ == Some(ref_id))
        .map(|(a, _)| a))
}

/// The asks of the wake notice. Whether to wake is decided by an ask that is answered, not yet read or relayed by the
/// banto ([`Relayed`]) and not yet woken in conversation `sid` (with `only`, just that ask); when there is one, the
/// notice names all of [`answered_open`] (also the ones woken or read before but not relayed: `only` narrows the
/// trigger, not the list). Until it is read (`seen_at`), an ask wakes once per conversation and at most
/// [`crate::limits::ASK_WAKES_MAX`] times over all conversations ([`crate::deliver::wake_ask`], `sdk::after_idle`;
/// [`transition::woke`]).
pub fn to_wake(conn: &Connection, sid: &str, only: Option<i64>) -> Res<Vec<Ask>> {
    let all = answered(conn)?;
    let due = all.iter().any(|(a, r)| {
        r.is_none()
            && a.seen_at.is_none()
            && a.woke_session.as_deref() != Some(sid)
            && a.wakes < crate::limits::ASK_WAKES_MAX
            && only.is_none_or(|o| a.id == o)
    });
    if !due {
        return Ok(Vec::new());
    }
    Ok(unhandled(all))
}

/// The wake text for the banto (`bnt: the user answered ask a12 (message 34). Read it with bnt inbox [bnt:wake N]`;
/// marked by [`crate::deliver::marked`]).
pub fn wake_text(asks: &[Ask]) -> String {
    let ids: Vec<String> = asks.iter().map(|a| fmt_id(a.id)).collect();
    let refs: Vec<String> = asks
        .iter()
        .filter_map(|a| a.ref_)
        .map(|r| r.to_string())
        .collect();
    let whence = if refs.is_empty() {
        String::new()
    } else {
        format!(" (message {})", refs.join(", "))
    };
    crate::deliver::marked(&format!(
        "{BIN}: the user answered ask {}{whence}. Read it with {BIN} inbox",
        ids.join(", ")
    ))
}

// ---------------------------------------------------------------- transitions of an ask
/// Each function is one transition of an ask and the only place that writes it, with its events row (none for the marks
/// `see` and `woke`). The commands check the state first ([`AskState::open`]). The rewake count of an answered ask is
/// meta, not the asks row (`askrelay::mark_rewoken`).
pub(crate) mod transition {
    use rusqlite::{Connection, params};
    use serde_json::json;

    use super::{ASKER, AnswerItem, Ask, AskState};
    use crate::error::Res;
    use crate::message;
    use crate::names;

    /// none -> open (`bnt ask`). Returns the new ask's ID.
    pub fn open(
        conn: &Connection,
        job: Option<&str>,
        ref_: Option<i64>,
        session: Option<&str>,
        questions: &str,
        conv: Option<&str>,
        now: i64,
    ) -> Res<i64> {
        conn.execute(
            "INSERT INTO asks(at, job, ref, asker, session, questions, state, conv) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![now, job, ref_, ASKER, session, questions, AskState::Open, conv],
        )?;
        let id = conn.last_insert_rowid();
        message::event(
            conn,
            job,
            ASKER.as_str(),
            names::ASK_EVENT,
            &json!({"op": names::OP_ASK_ASK, "ask": id, "ref": ref_, "job": job}),
        )?;
        Ok(id)
    }

    /// open -> answered (`bnt ask answer`, the ui).
    pub fn answer(
        conn: &Connection,
        a: &Ask,
        answers: &[AnswerItem],
        actor: &str,
        now: i64,
    ) -> Res<()> {
        conn.execute(
            "UPDATE asks SET state=?2, answers=?3, answered_at=?4, answered_by=?5 WHERE id=?1",
            params![
                a.id,
                AskState::Answered,
                serde_json::to_string(answers)?,
                now,
                actor
            ],
        )?;
        message::event(
            conn,
            a.job.as_deref(),
            actor,
            names::ASK_EVENT,
            &json!({"op": names::OP_ASK_ANSWER, "ask": a.id, "ref": a.ref_, "job": a.job, "answers": answers}),
        )?;
        Ok(())
    }

    /// open -> withdrawn, from three entries: `bnt ask withdraw` (the banto), the ref message closed (every write,
    /// [`super::withdraw_closed_refs`]) and a banto registered on a terminal that is not SDK
    /// ([`super::withdraw_if_not_sdk`]).
    pub fn withdraw(conn: &Connection, a: &Ask, actor: &str, why: &str) -> Res<()> {
        conn.execute(
            "UPDATE asks SET state=?2, withdrawn_why=?3 WHERE id=?1",
            params![a.id, AskState::Withdrawn, why],
        )?;
        message::event(
            conn,
            a.job.as_deref(),
            actor,
            names::ASK_EVENT,
            &json!({"op": names::OP_ASK_WITHDRAW, "ask": a.id, "ref": a.ref_, "job": a.job, "why": why}),
        )?;
        Ok(())
    }

    /// answered, not seen -> seen (`seen_at`): the banto's inbox printed it.
    pub fn see(conn: &Connection, a: &Ask, now: i64) -> Res<()> {
        conn.execute(
            "UPDATE asks SET seen_at=?2 WHERE id=?1 AND seen_at IS NULL",
            params![a.id, now],
        )?;
        Ok(())
    }

    /// answered, not seen -> woken in conversation `sid` (`woke_at`, `woke_session`): the SDK banto took the wake
    /// notice (Posted). Not for asks already seen. `wakes` counts the asks the notice woke for: not woken in `sid` yet
    /// and under [`crate::limits::ASK_WAKES_MAX`] (the ones [`super::to_wake`] takes as a trigger), not the others it
    /// names.
    pub fn woke(conn: &Connection, ids: &[i64], sid: &str, now: i64) -> Res<()> {
        for id in ids {
            conn.execute(
                "UPDATE asks SET woke_at=?2, woke_session=?3,
                   wakes = wakes + (woke_session IS NOT ?3 AND wakes < ?4)
                 WHERE id=?1 AND seen_at IS NULL",
                params![id, now, sid, crate::limits::ASK_WAKES_MAX],
            )?;
        }
        Ok(())
    }
}

/// Builds `--choice` when the answers can be tied to the decisions of the ref message (questions in the order of the
/// decisions; an answer that equals an option's text).
fn choice_of(a: &Ask, pts: &[decisions::Decision]) -> BTreeMap<u32, u32> {
    let mut out = BTreeMap::new();
    if pts.len() != a.questions.len() {
        return out;
    }
    for (p, ans) in pts.iter().zip(a.answers.iter().flatten()) {
        if let Some(k) = p.options.iter().position(|o| *o == ans.answer) {
            out.insert(p.n, crate::num::count_u32(k) + 1);
        }
    }
    out
}

/// The lines at the head of the banto's inbox (one per question, and a `post answer` line when the answers can be
/// tied).
pub fn inbox_lines(conn: &Connection, asks: &[Ask]) -> Res<Vec<String>> {
    let mut out = Vec::new();
    if asks.is_empty() {
        return Ok(out);
    }
    out.push(format!(
        "Answered asks: {} (the user answered on the UI. The banto gives approvals with {BIN} post answer):",
        asks.len()
    ));
    for a in asks {
        let mut whence = Vec::new();
        if let Some(r) = a.ref_ {
            whence.push(format!("message {r}"));
        }
        if let Some(r) = &a.job {
            whence.push(format!("job {r}"));
        }
        let head = if whence.is_empty() {
            fmt_id(a.id)
        } else {
            format!("{} ({})", fmt_id(a.id), whence.join(", "))
        };
        for ans in a.answers.iter().flatten() {
            out.push(format!(
                "{head}: {} → {}",
                first_line(&ans.question, 200),
                first_line(&ans.answer, 200)
            ));
        }
        let Some(id) = a.ref_ else { continue };
        let Some(m) = message::get_message(conn, id)? else {
            continue;
        };
        if message::is_declare(conn, m.id, m.kind, &m.body)? {
            let word = a
                .answers
                .iter()
                .flatten()
                .find_map(|x| message::DeclareAnswer::parse(&x.answer));
            if let Some(w) = word {
                out.push(format!(
                    "  {}{}",
                    names::NEXT_MARK,
                    declare_answer_line(id, w.word())
                ));
            }
            continue;
        }
        let pts = message_decisions(&m);
        let choice = choice_of(a, &pts);
        if choice.is_empty() {
            continue;
        }
        if let Ok(line) = answer_line(id, m.kind, &pts, &choice) {
            out.push(format!(
                "  {}printf '%s' '<answer text>' | {line}",
                names::NEXT_MARK
            ));
        }
    }
    Ok(out)
}

/// Whether a decision of the ref message has an approval ("- Approval:").
fn needs_approval(m: Option<&message::MessageRow>) -> bool {
    m.is_some_and(|m| {
        message_decisions(m)
            .iter()
            .any(|p| !p.approvals().is_empty())
    })
}

/// The shape of an ask (the same in `open_asks[]`, `asks[]`, `ask` of `show a<N> --json` and `ask` of
/// `ask answer --json`).
pub fn ask_json(conn: &Connection, a: &Ask) -> Res<Value> {
    let m = match a.ref_ {
        Some(r) => message::get_message(conn, r)?,
        None => None,
    };
    Ok(json!({
        "id": a.id,
        "label": fmt_id(a.id),
        "at": a.at,
        "job": a.job,
        "ref": a.ref_,
        "ref_kind": m.as_ref().map(|m| m.kind),
        "state": a.state,
        "questions": a.questions,
        "needs_approval": needs_approval(m.as_ref()),
        "answers": a.answers,
        "answered_at": a.answered_at,
        "answered_by": a.answered_by,
        "withdrawn_why": a.withdrawn_why,
        "seen_at": a.seen_at,
        "conv": a.conv,
    }))
}

fn row_line(a: &Ask) -> String {
    let mut s = format!("{} {}", fmt_id(a.id), a.state);
    if let Some(r) = &a.job {
        s.push_str(&format!(" job={r}"));
    }
    if let Some(r) = a.ref_ {
        s.push_str(&format!(" message={r}"));
    }
    if let Some(q) = a.questions.first() {
        s.push_str(&format!(" {}", first_line(&q.question, 60)));
    }
    if a.questions.len() > 1 {
        s.push_str(&format!(" (+{} more)", a.questions.len() - 1));
    }
    if let Some(w) = &a.withdrawn_why {
        s.push_str(&format!(" reason={w}"));
    }
    s
}

fn render(a: &Ask) -> String {
    let mut s = row_line(a);
    s.push('\n');
    for (i, q) in a.questions.iter().enumerate() {
        s.push_str(&format!("{}. {}\n", i + 1, q.question));
        for (k, o) in q.options.iter().enumerate() {
            let rec = if q.recommend_index == Some(crate::num::count_u32(k) + 1) {
                " (recommended)"
            } else {
                ""
            };
            s.push_str(&format!("   {}) {}{rec}", k + 1, o.label));
            if !o.description.is_empty() {
                s.push_str(&format!(" ({})", o.description));
            }
            s.push('\n');
        }
    }
    for ans in a.answers.iter().flatten() {
        s.push_str(&format!(
            "Answer: {} → {}\n",
            first_line(&ans.question, 80),
            ans.answer
        ));
    }
    s
}

/// `bnt show a<N> [--json]` (reads only; does not set seen_at).
pub fn show(env: &Env, id: i64, as_json: bool) -> Res<()> {
    let (mut l, _ctx) = open_ctx(env)?;
    if as_json {
        let v = l.read(|tx| {
            let a = get(tx, id)?.ok_or_else(|| no_ask(id))?;
            let mut v = crate::jsonout::head(tx)?;
            v.insert("ask".into(), ask_json(tx, &a)?);
            Ok(Value::Object(v))
        })?;
        println!("{}", serde_json::to_string(&v)?);
        return Ok(());
    }
    let a = l.read(|tx| get(tx, id))?.ok_or_else(|| no_ask(id))?;
    print!("{}", render(&a));
    println!("{}nothing to do", names::NEXT_MARK);
    Ok(())
}

fn usage() -> String {
    let c = names::ASK_CMD;
    let conv = names::ASK_CONV_FLAG;
    format!(
        "{BIN} {c} --ref <message-id> [--{conv} [<uuid>]] [--json] | {BIN} {c} [--job <job>] --question '<question>' --option '<label>[=<description>]' … [--recommend N] [--{conv} [<uuid>]] [--json] | {BIN} {c} withdraw a<N> [--reason R] | {BIN} {c} answer a<N> [--choice 1=2,…] [--json] (text on stdin) | {BIN} {c} list [--all [--since <ms>] [--limit N]] [--json]"
    )
}

/// `--option '<label>[=<description>]'`
fn parse_option(s: &str) -> Res<Opt> {
    let (label, desc) = match s.split_once('=') {
        Some((l, d)) => (l.trim(), d.trim()),
        None => (s.trim(), ""),
    };
    if label.is_empty() {
        return Err(Fail::usage(
            format!("--option has an empty label: {s}"),
            "give it as --option '<label>[=<description>]'",
        ));
    }
    Ok(Opt {
        label: label.into(),
        description: desc.into(),
    })
}

/// Whether asks may go in the ledger (an SDK banto with `[ask] channel = ledger`); exit 5 otherwise.
fn require_ledger_channel(l: &mut crate::ledger::Ledger, env: &Env) -> Res<()> {
    if !l.read(|tx| banto_is_sdk(tx))? {
        return Err(Fail::new(
            Code::Guard,
            "the banto is not an Agent SDK conversation (a terminal banto has no cards, so no ask is put in the ledger)",
            format!(
                "the terminal banto asks with {} (put the job name or #PR in the question)",
                crate::agent::profile(crate::agent::BANTO).ask_tool
            ),
        ));
    }
    let ch = Config::load(env).ask_channel(env);
    if ch != names::ASK_CHANNEL_LEDGER {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "[ask] {} in the config is {ch} (asks go in the ledger only when it is {})",
                names::ASK_KEY_CHANNEL,
                names::ASK_CHANNEL_LEDGER
            ),
            format!(
                "ask with {} (put the job name or #PR in the question)",
                crate::agent::profile(crate::agent::BANTO).ask_tool
            ),
        ));
    }
    Ok(())
}

/// Who puts the ask: the banto with `bnt ask`, or a test with the hidden `bnt dev seed-ask`.
#[derive(Clone, Copy)]
enum Door {
    Banto,
    /// Skips the caller and channel checks; needs `--job`; no `--ref`.
    Dev,
}

/// `bnt dev seed-ask` (only with `BANTO_DEV=1`): the free-form `bnt ask` with `--job`, written by the same `put`, without the
/// checks of who asks and of the channel.
pub fn cmd_dev_seed(rest: &[String], env: &Env, usage: &str) -> Res<()> {
    cmd_put(rest, env, usage, Door::Dev)
}

pub fn cmd_ask(rest: &[String], env: &Env) -> Res<()> {
    let usage = usage();
    match rest.first().map(String::as_str) {
        Some("answer") => cmd_answer(&rest[1..], env, &usage),
        Some("withdraw") => {
            let a = Args::parse(&rest[1..], &["reason"], &[], &usage)?;
            let [id] = a.pos.as_slice() else {
                return Err(Fail::usage("pass one ask ID", usage));
            };
            let id = parse_id(id)?;
            let reason = a.val("reason").map(str::trim).filter(|r| !r.is_empty());
            let (mut l, ctx) = open_ctx(env)?;
            if l.write(|tx| withdraw(tx, &ctx, id, reason))? {
                println!("{}: withdrawn", fmt_id(id));
            } else {
                println!("{}: already withdrawn (nothing done)", fmt_id(id));
            }
            println!("{}nothing to do", names::NEXT_MARK);
            Ok(())
        }
        Some("list") => {
            let a = Args::parse(&rest[1..], &["since", "limit"], &["all", "json"], &usage)?;
            no_args(&a.pos, &usage)?;
            let all = a.has("all");
            let which = list_which_of(&a, &usage)?;
            let (mut l, _ctx) = open_ctx(env)?;
            if a.has("json") {
                let v = l.read(|tx| {
                    let mut v = crate::jsonout::head(tx)?;
                    v.insert("all".into(), json!(all));
                    let asks = list_which(tx, which)?
                        .iter()
                        .map(|a| ask_json(tx, a))
                        .collect::<Res<Vec<_>>>()?;
                    v.insert("asks".into(), json!(asks));
                    Ok(Value::Object(v))
                })?;
                println!("{}", serde_json::to_string(&v)?);
                return Ok(());
            }
            let asks = l.read(|tx| list_which(tx, which))?;
            if asks.is_empty() {
                println!("No asks");
            }
            for a in &asks {
                println!("{}", row_line(a));
            }
            println!("{}nothing to do", names::NEXT_MARK);
            Ok(())
        }
        _ => cmd_put(rest, env, &usage, Door::Banto),
    }
}

/// `--all`, `--since <ms>` (a non-negative integer) and `--limit N` (N >= 1) of `ask list`; `--since` and `--limit`
/// need `--all` (exit 2 otherwise).
fn list_which_of(a: &Args, usage: &str) -> Res<Which> {
    let num = |name: &str| -> Res<Option<&str>> {
        match a.val(name) {
            Some(v) if !a.has("all") => Err(Fail::usage(
                format!("--{name} {v} needs --all"),
                usage.to_string(),
            )),
            v => Ok(v),
        }
    };
    let bad = |name: &str, v: &str, what: &str| {
        Fail::usage(format!("--{name} takes {what}: {v}"), usage.to_string())
    };
    let since = num("since")?
        .map(|v| {
            v.parse::<u64>()
                .ok()
                .and_then(|n| i64::try_from(n).ok())
                .ok_or_else(|| bad("since", v, "a time in epoch ms (a non-negative integer)"))
        })
        .transpose()?;
    let limit = num("limit")?
        .map(|v| v.parse().map_err(|_| bad("limit", v, "a positive integer")))
        .transpose()?;
    Ok(if a.has("all") {
        Which::All(Window { since, limit })
    } else {
        Which::Open
    })
}

/// Takes `--conv [<uuid>]` out of the arguments (an option whose value may be left out, which [`Args`] does not read):
/// `--conv=<uuid>`, `--conv <uuid>` (the next word, when it does not start with `--`) or a bare `--conv`. A uuid not in
/// the 8-4-4-4-12 hex form is exit 2.
fn take_conv(rest: &[String], usage: &str) -> Res<(Vec<String>, Option<ConvArg>)> {
    let flag = format!("--{}", names::ASK_CONV_FLAG);
    let given = |v: &str| {
        BubbleUuid::parse(v.trim())
            .map(ConvArg::Given)
            .ok_or_else(|| {
                Fail::usage(
                    format!("{flag} takes a uuid in the 8-4-4-4-12 hex form: {v}"),
                    usage.to_string(),
                )
            })
    };
    let mut out = Vec::new();
    let mut conv = None;
    let mut it = rest.iter().peekable();
    while let Some(a) = it.next() {
        if *a == flag {
            conv = Some(match it.next_if(|n| !n.starts_with("--")) {
                Some(v) => given(v)?,
                None => ConvArg::Turn,
            });
        } else if let Some(v) = a.strip_prefix(&format!("{flag}=")) {
            conv = Some(given(v)?);
        } else {
            out.push(a.clone());
        }
    }
    Ok((out, conv))
}

/// The mark of `--conv` (before the write; it may ask the host). The banto's SDK conversation gives the terminal, session
/// and generation; it must be the caller's session, and when its host answers `GET /state`, the host's session too. A
/// bare `--conv` takes only `turn.text_uuid` of the host (the last text of the turn); with no text yet it is exit 5, so
/// the mark never lands on the tool call. Anything else is exit 5 too: the mark is never dropped.
fn conv_mark(
    l: &mut crate::ledger::Ledger,
    env: &Env,
    session: Option<&str>,
    arg: &ConvArg,
) -> Res<ConvMark> {
    let flag = format!("--{}", names::ASK_CONV_FLAG);
    let c = l.read(|tx| banto_sdk_conv(tx))?.ok_or_else(|| {
        Fail::new(
            Code::Guard,
            format!("{flag}: the banto has no Agent SDK conversation to mark"),
            format!("leave out {flag}"),
        )
    })?;
    if session != Some(c.session_id.as_str()) {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "{flag}: this session ({}) is not the banto's SDK conversation ({})",
                session.unwrap_or("none"),
                c.session_id
            ),
            format!(
                "run {BIN} {} {flag} from the banto's SDK conversation, or leave out {flag}",
                names::ASK_CMD
            ),
        ));
    }
    let wait = match arg {
        ConvArg::Turn => sdk::pass_timeout(env),
        ConvArg::Given(_) => sdk::CONNECT_TIMEOUT,
    };
    let host = sdk::host_turn(&l.root, &c, wait);
    if let Some(sid) = host.as_ref().and_then(|h| h.session_id.as_deref())
        && sid != c.session_id
    {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "{flag}: the host of {} runs session {sid}, not the banto's conversation {}",
                c.term, c.session_id
            ),
            format!("check the banto's conversation with {BIN} status, or leave out {flag}"),
        ));
    }
    let uuid = match arg {
        ConvArg::Given(u) => u.clone(),
        ConvArg::Turn => host
            .as_ref()
            .and_then(|h| h.text_uuid.as_deref().and_then(BubbleUuid::parse))
            .ok_or_else(|| {
                Fail::new(
                    Code::Guard,
                    format!(
                        "{flag}: the host of {} gives no text of the current turn",
                        c.term
                    ),
                    format!(
                        "write the question text in the reply first, then run the same {BIN} {} … {flag} again",
                        names::ASK_CMD
                    ),
                )
            })?,
    };
    Ok(ConvMark {
        term: c.term,
        session_id: c.session_id,
        epoch: c.epoch,
        uuid,
    })
}

fn cmd_put(rest: &[String], env: &Env, usage: &str, door: Door) -> Res<()> {
    let opts: &[&str] = match door {
        Door::Banto => &["ref", "job", "question", "option", "recommend"],
        Door::Dev => &["job", "question", "option", "recommend"],
    };
    // --conv is only for the banto's door; a bad uuid with --json prints the failure JSON too (as a failure of
    // Args::parse does)
    let (rest, conv) = match door {
        Door::Banto => {
            if rest.iter().any(|a| a == "--json") {
                crate::jsonout::mark_asked();
            }
            take_conv(rest, usage)?
        }
        Door::Dev => (rest.to_vec(), None),
    };
    let a = Args::parse(&rest, opts, &["json"], usage)?;
    no_args(&a.pos, usage)?;
    let as_json = a.has("json");
    let mut led: Option<crate::ledger::Ledger> = None;
    let res = put_do(&a, conv.as_ref(), env, usage, door, &mut led);
    match res {
        Ok((ask, rerun, n_decisions)) => {
            if as_json {
                let v = led
                    .as_mut()
                    .map(|l| l.read(|tx| ask_json(tx, &ask)))
                    .transpose()?;
                crate::jsonout::print_with_head(
                    led.as_mut(),
                    [
                        ("posted", json!(true)),
                        ("rerun", json!(rerun)),
                        ("ask", json!(v)),
                    ],
                );
            } else {
                let what = match (ask.ref_, n_decisions) {
                    (Some(r), n) => format!(" ({n} decisions of message {r})"),
                    (None, _) => String::new(),
                };
                if rerun {
                    println!("Ask {} is already put{what} (nothing done)", fmt_id(ask.id));
                } else {
                    println!("Put ask {}{what}", fmt_id(ask.id));
                }
                match door {
                    Door::Banto => println!(
                        "{}end the turn ({BIN} wakes you when the answer comes. Read it with {BIN} inbox)",
                        names::NEXT_MARK
                    ),
                    Door::Dev => println!("{}nothing to do", names::NEXT_MARK),
                }
            }
            Ok(())
        }
        Err(f) => {
            if as_json {
                crate::jsonout::print_with_head(
                    led.as_mut(),
                    [
                        ("posted", json!(false)),
                        ("reason", json!(f.reason().as_str())),
                        ("ask", Value::Null),
                    ],
                );
            }
            Err(f)
        }
    }
}

fn put_do(
    a: &Args,
    conv: Option<&ConvArg>,
    env: &Env,
    usage: &str,
    door: Door,
    led: &mut Option<crate::ledger::Ledger>,
) -> Res<(Ask, bool, usize)> {
    let free = a.has("question") || !a.vals("option").is_empty() || a.has("recommend");
    let spec = match (a.val("ref"), free) {
        (Some(_), true) => {
            return Err(Fail::usage(
                "do not use --ref with --question, --option or --recommend (--ref builds from the decisions of the message)",
                usage.to_string(),
            ));
        }
        (Some(r), false) => {
            if a.has("job") {
                return Err(Fail::usage(
                    "do not use --ref with --job (--ref takes the job of the message)",
                    usage.to_string(),
                ));
            }
            let message = r
                .trim()
                .parse::<i64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| {
                    Fail::usage(
                        format!("cannot read the message ID of --ref: {r}"),
                        usage.to_string(),
                    )
                })?;
            Spec::Ref {
                message,
                later: Config::load(env).ask_later_option(env),
            }
        }
        (None, _) => {
            let question = a
                .val("question")
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .ok_or_else(|| Fail::usage("--ref or --question is needed", usage.to_string()))?
                .to_string();
            let options = a
                .vals("option")
                .iter()
                .map(|o| parse_option(o))
                .collect::<Res<Vec<_>>>()?;
            if !(names::ASK_OPTIONS_MIN..=names::ASK_OPTIONS_MAX).contains(&options.len()) {
                return Err(Fail::usage(
                    format!(
                        "--option takes {}-{} (got {})",
                        names::ASK_OPTIONS_MIN,
                        names::ASK_OPTIONS_MAX,
                        options.len()
                    ),
                    usage.to_string(),
                ));
            }
            let recommend = match a.val("recommend") {
                Some(v) => Some(
                    v.trim()
                        .parse::<u32>()
                        .ok()
                        .filter(|n| *n >= 1 && (*n as usize) <= options.len())
                        .ok_or_else(|| {
                            Fail::usage(
                                format!("--recommend is a number from 1 to {}: {v}", options.len()),
                                usage.to_string(),
                            )
                        })?,
                ),
                None => None,
            };
            let job = match (door, a.val("job")) {
                (Door::Dev, None) => {
                    return Err(Fail::usage("--job is required", usage.to_string()));
                }
                (Door::Banto | Door::Dev, j) => j.map(str::to_string),
            };
            Spec::Free {
                job,
                question,
                options,
                recommend,
            }
        }
    };
    let (l, ctx) = open_ctx(env)?;
    let l = led.insert(l);
    let session = match door {
        Door::Banto => {
            ctx.require_role(&[ASKER], &format!("{BIN} {}", names::ASK_CMD))?;
            require_ledger_channel(l, env)?;
            crate::agent::session_id(crate::agent::running(env), env)
        }
        Door::Dev => None,
    };
    let mark = conv.map(|c| conv_mark(l, env, session, c)).transpose()?;
    let (ask, rerun) = l.write(|tx| put(tx, session, &spec, mark.as_ref()))?;
    let n = ask.questions.len();
    Ok((ask, rerun, n))
}

fn cmd_answer(rest: &[String], env: &Env, usage: &str) -> Res<()> {
    let a = Args::parse(rest, &["choice"], &["json"], usage)?;
    let as_json = a.has("json");
    let mut led: Option<crate::ledger::Ledger> = None;
    match answer_do(&a, env, usage, &mut led) {
        Ok((ask, rerun)) => {
            // wake the banto after the commit. A failure keeps the answer's record and returns it as deferred (the same as
            // `post answer`)
            let d = match led.as_mut() {
                Some(l) => match crate::deliver::wake_ask(l, env, ask.id) {
                    Ok(d) => d,
                    Err(f) => {
                        eprintln!("{BIN}: Warning: could not wake the banto: {}", f.msg);
                        crate::deliver::Delivery::Deferred(f.msg)
                    }
                },
                None => crate::deliver::Delivery::Deferred("ledger not open".into()),
            };
            let (notified, reason) = d.notified_reason();
            if as_json {
                let v = led
                    .as_mut()
                    .map(|l| l.read(|tx| ask_json(tx, &ask)))
                    .transpose()?;
                crate::jsonout::print_with_head(
                    led.as_mut(),
                    [
                        ("posted", json!(true)),
                        ("notified", json!(notified)),
                        ("reason", json!(reason)),
                        ("rerun", json!(rerun)),
                        ("ask", json!(v)),
                    ],
                );
            } else {
                if rerun {
                    println!(
                        "ask {} is already answered with the same answer (nothing done)",
                        fmt_id(ask.id)
                    );
                } else {
                    println!("Answered ask {}", fmt_id(ask.id));
                }
                println!("{}", d.line());
                println!(
                    "{}nothing to do (it shows in the banto's {BIN} inbox)",
                    names::NEXT_MARK
                );
            }
            Ok(())
        }
        Err(f) => {
            if as_json {
                let id = a.pos.first().and_then(|s| parse_id(s).ok());
                let v = match (led.as_mut(), id) {
                    (Some(l), Some(id)) => l
                        .read(|tx| get(tx, id)?.map(|x| ask_json(tx, &x)).transpose())
                        .ok()
                        .flatten(),
                    _ => None,
                };
                crate::jsonout::print_with_head(
                    led.as_mut(),
                    [
                        ("posted", json!(false)),
                        ("notified", json!(false)),
                        ("reason", json!(f.reason().as_str())),
                        ("ask", json!(v)),
                    ],
                );
            }
            Err(f)
        }
    }
}

fn answer_do(
    a: &Args,
    env: &Env,
    usage: &str,
    led: &mut Option<crate::ledger::Ledger>,
) -> Res<(Ask, bool)> {
    let [id] = a.pos.as_slice() else {
        return Err(Fail::usage("answer takes one ask ID", usage.to_string()));
    };
    let id = parse_id(id)?;
    let choice = a.val("choice").map(message::parse_choice).transpose()?;
    let (l, ctx) = open_ctx(env)?;
    let l = led.insert(l);
    ctx.require_role(&[RoleKind::Ui], &format!("{BIN} {} answer", names::ASK_CMD))?;
    let text = read_body_opt()?;
    let text = text.as_deref().map(str::trim);
    if choice.is_none() && text.is_none() {
        return Err(Fail::usage(
            "no answer (neither --choice nor text on stdin)",
            format!(
                "{BIN} {} answer {} --choice 1=2, or echo '<text>' | {BIN} {} answer {}",
                names::ASK_CMD,
                fmt_id(id),
                names::ASK_CMD,
                fmt_id(id)
            ),
        ));
    }
    l.write(|tx| answer(tx, &ctx, id, choice.as_ref(), text))
}

/// Builds the banto's `post answer` line from the options `choice` chosen in the decisions `pts` of message `id`
/// (without `--via`; no body; a final ends with ` <--wait-ok|--no-wait>`). The approval comes from [`crate::decisions::answer_approvals`]. A choice out of range, or
/// discard chosen together with another, is exit 2. Used by `show --answer-line` and by the line of an answered ask in
/// inbox ([`crate::ask::inbox_lines`]).
pub(crate) fn answer_line(
    id: i64,
    kind: message::MessageKind,
    pts: &[crate::decisions::Decision],
    choice: &std::collections::BTreeMap<u32, u32>,
) -> Res<String> {
    let approve = crate::decisions::answer_approvals(pts, choice).map_err(|e| {
        Fail::usage(
            format!("message {id}: {e}"),
            format!("check the decisions and options with {BIN} show {id} and fix the numbers"),
        )
    })?;
    if approve.len() > 1 && approve.iter().any(|a| a == "discard") {
        return Err(Fail::usage(
            format!(
                "the chosen options need discard and other approvals ({}) at once, which is not allowed",
                approve.join(",")
            ),
            format!("check the options with {BIN} show {id} and choose again for --answer-line"),
        ));
    }
    let picks: Vec<String> = choice.iter().map(|(n, k)| format!("{n}={k}")).collect();
    let mut line = format!(
        "~/{} post answer {id} --choice {}",
        names::BIN_LINK_REL,
        picks.join(",")
    );
    if !approve.is_empty() {
        line.push_str(&format!(" --approve {}", approve.join(",")));
    }
    // a final needs a typed wait choice; the banto keeps one of the two
    line.push_str(&message::wait_choice_hint(kind));
    Ok(line)
}
