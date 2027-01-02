//! Messages, and the transitions that reading messages causes. The other transitions of a job's life are in
//! `src/lifecycle.rs`.
//!
//! Every function runs inside the `BEGIN IMMEDIATE` transaction the caller opened (the guard check and the post are not
//! separated).

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::json;

use crate::context::{Ctx, Role};
use crate::decisions;
use crate::error::{Code, Fail, Reason, Res};
use crate::jobstate::{self, Columns, JobEvent, Read, Refusal, Rule, Transition};
use crate::names::{
    self, BIN, DECIDED_INFO_EVENT, DECLARE_INFO_EVENT, DECLARE_INFO_MARK, WAKE_INFO_EVENT,
};
use crate::records::{JobKind, JobState};
use crate::timefmt;

/// The size limit of a body in bytes.
pub const BODY_MAX: usize = 65536;
/// The size at which inbox cuts one message, in bytes.
pub const INBOX_ONE_MAX: usize = 16 * 1024;
/// The limit of one inbox output, in bytes.
pub const INBOX_TOTAL_MAX: usize = 20 * 1024;
/// One page of show, in bytes.
pub const SHOW_PAGE: usize = 16 * 1024;
/// The dedup window (ms).
pub const DEDUP_MS: i64 = 60_000;

/// The mark `Decided (later):` at the start of the first line of a body (an info that may be read later). Only
/// [`strip_decided_body_mark`] reads it.
pub const DEFER_MARK: &str = "Decided (later):";

/// Whether the message wakes the banto: anything but info (question, ask-delete included, and final), a declaration info
/// ([`is_declare`]), and an info the sender posted with `--wake` ([`Mark::Wake`]). Other info (ordinary ones, decided
/// info ([`has_decided_mark`])) never wakes it, whatever the job's state, and is bundled one line each into the banto's
/// inbox the next time it wakes ([`is_bundled_info`]).
pub fn wakes_banto(conn: &Connection, id: i64, kind: MessageKind, body: &str) -> Res<bool> {
    if kind != crate::message::MessageKind::Info || is_declare(conn, id, kind, body)? {
        return Ok(true);
    }
    has_mark(conn, id, MarkKind::Wake)
}

/// "Unread for the receiver" as SQL (`m` is the alias of messages): no `read_at` and not withdrawn (superseded), the
/// [`MessageState::Unread`] of a row. The one fragment every query of unread messages uses (inbox, wait, the unread
/// counts, the lead/worker Stop, the SDK idle delivery, the terminal watcher, status, next, the dedup of posts and
/// [`crate::deliver::UNDELIVERED_WHERE`]).
macro_rules! unread_sql {
    () => {
        "m.read_at IS NULL AND m.superseded=0"
    };
}
pub(crate) use unread_sql;

/// "Delivered" as SQL (`m` is the alias of messages): a `sent` attempt in deliveries with no `returned` row after it (the
/// recipient ended its turn past the Stop block with the message unread, [`crate::deliver::hand_back`]). For messages
/// to the banto this is also the wake dedupe: a Posted SDK input and the terminal watcher's exit 2 both write a `sent`
/// row ([`mark_banto_woken`]), so one message wakes the banto once, whatever its kind (nothing writes `returned` for
/// the banto).
macro_rules! delivered_sql {
    () => {
        // 'sent' and 'returned' are `deliver::Attempt::Sent` and `Attempt::Returned`
        "EXISTS (SELECT 1 FROM deliveries d WHERE d.message=m.id AND d.result='sent'
           AND NOT EXISTS (SELECT 1 FROM deliveries b WHERE b.message=m.id AND b.result='returned' AND b.rowid > d.rowid))"
    };
}
pub(crate) use delivered_sql;

/// "Not delivered yet" as SQL: not [`delivered_sql`].
macro_rules! not_sent_sql {
    () => {
        concat!("NOT ", crate::message::delivered_sql!())
    };
}
pub(crate) use not_sent_sql;

/// [`unread_sql`] as a value
pub const UNREAD_WHERE: &str = unread_sql!();

/// Message to the banto that is unread, and which of it wakes the banto now
#[derive(Debug, Clone, Default)]
pub struct BantoWake {
    /// All unread messages to the banto (ID, kind), oldest first. The wake text counts these (bundled infos ride along)
    pub unread: Vec<(i64, MessageKind)>,
    /// The message that wakes the banto: [`wakes_banto`] and not delivered yet
    pub wakers: Vec<i64>,
}

/// The one judgment of "banto-addressed unread messages that wake the banto" for the SDK idle delivery
/// (`sdk::after_idle`), the SDK tick and the terminal watcher.
pub fn banto_wakers(conn: &Connection) -> Res<BantoWake> {
    let mut st = conn.prepare(&format!(
        "SELECT m.id, m.kind, m.body, {} FROM messages m
         WHERE m.recipient='banto' AND {} ORDER BY m.id",
        not_sent_sql!(),
        UNREAD_WHERE
    ))?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, MessageKind>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, bool>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = BantoWake::default();
    for (id, kind, body, not_sent) in rows {
        if not_sent && wakes_banto(conn, id, kind, &body)? {
            out.wakers.push(id);
        }
        out.unread.push((id, kind));
    }
    Ok(out)
}

/// The terminal watcher's mark for the wakers it woke the banto for with exit 2: a `sent` delivery, the same mark a
/// Posted SDK input leaves (so a change of the banto's kind does not wake again for the same message)
pub fn mark_banto_woken(conn: &Connection, ids: &[i64]) -> Res<()> {
    for id in ids {
        record_delivery(conn, *id, None, crate::deliver::Attempt::Sent)?;
    }
    Ok(())
}

/// Whether the info is bundled into one line in the banto's inbox instead of shown whole (an info that is not
/// [`wakes_banto`]).
pub fn is_bundled_info(conn: &Connection, m: &MessageRow) -> Res<bool> {
    Ok(m.kind == crate::message::MessageKind::Info
        && m.recipient == "banto"
        && !wakes_banto(conn, m.id, m.kind, &m.body)?)
}

/// Why a question reaches the banto though no approval that is needed is asked for (`bnt post question --why <word>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionWhy {
    /// work that only the user can do
    Hand,
    /// the request can be read in more than one way (before the first worker, once per job)
    Start,
    /// the banto settles it without the user
    Banto,
}

impl QuestionWhy {
    pub const ALL: [QuestionWhy; 3] = [QuestionWhy::Hand, QuestionWhy::Start, QuestionWhy::Banto];

    pub const fn as_str(self) -> &'static str {
        match self {
            QuestionWhy::Hand => "hand",
            QuestionWhy::Start => "start",
            QuestionWhy::Banto => "banto",
        }
    }

    /// What it is for (the usage line and the refusals).
    pub const fn what(self) -> &'static str {
        match self {
            QuestionWhy::Hand => "work only the user can do, such as signing in or issuing a token",
            QuestionWhy::Start => {
                "the request can be read in two or more ways and the visible result differs; before the first worker, once per job"
            }
            QuestionWhy::Banto => {
                "the banto settles it: the order with other jobs, a job in another repository, a shared thing, the rework limit, a state bnt cannot get out of"
            }
        }
    }

    pub fn parse(word: &str) -> Option<QuestionWhy> {
        QuestionWhy::ALL.into_iter().find(|w| w.as_str() == word)
    }

    /// The reason kept with message `id`.
    pub fn of(conn: &Connection, id: i64) -> Res<Option<QuestionWhy>> {
        let word: Option<String> = conn
            .query_row(
                "SELECT json_extract(data, '$.why') FROM events WHERE ev=?1 AND json_extract(data, '$.message')=?2",
                params![names::QUESTION_WHY_EVENT, id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(word.as_deref().and_then(QuestionWhy::parse))
    }

    /// Whether a question of the job had this reason, except message `but` (a withdrawn question counts).
    pub fn used(self, conn: &Connection, job: &str, but: i64) -> Res<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev=?2 AND json_extract(data, '$.why')=?3
               AND json_extract(data, '$.message')<>?4)",
            params![job, names::QUESTION_WHY_EVENT, self.as_str(), but],
            |r| r.get(0),
        )?)
    }
}

/// The command by which a lead asks the banto to settle something. The reason passes whatever the config asks about.
pub fn ask_banto() -> String {
    format!("{BIN} post question --why {}", QuestionWhy::Banto.as_str())
}

/// Whether the banto answered a final of the job (an answer that is not withdrawn).
pub fn final_answered(conn: &Connection, job: &str) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM messages a JOIN messages f ON f.id=a.ref
           WHERE a.job=?1 AND a.kind='answer' AND a.superseded=0 AND f.kind='final')",
        params![job],
        |r| r.get(0),
    )?)
}

/// The oldest question of the job that waits for its answer (not answered, not withdrawn).
pub fn open_question(conn: &Connection, job: &str) -> Res<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM messages WHERE job=?1 AND kind='question' AND recipient='banto' AND done_at IS NULL
               AND superseded=0 ORDER BY id LIMIT 1",
            params![job],
            |r| r.get(0),
        )
        .optional()?)
}

/// A mark on a message: one events row (data `{"message": <id>, …}`), written in the same transaction as the post and at
/// most once per message ([`put_mark`]; not again when dedup returned to the same message).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// an urgent info that wakes the banto: `bnt post info --wake` and the info of finish
    Wake,
    /// a declaration info: `bnt post info --declare` and the info of a widening declare
    Declare,
    /// a decided info (`bnt post info --decided`); `defer` for one that may be read later (`--defer`)
    Decided { defer: bool },
    /// the reason of a question (`bnt post question --why`)
    Why(QuestionWhy),
}

/// The kind of a mark, without its data: what a reader asks for ([`has_mark`]). Each kind is one events `ev`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkKind {
    /// [`Mark::Wake`] ([`WAKE_INFO_EVENT`])
    Wake,
    /// [`Mark::Declare`] ([`DECLARE_INFO_EVENT`])
    Declare,
    /// [`Mark::Decided`] ([`DECIDED_INFO_EVENT`])
    Decided,
    /// [`Mark::Why`] ([`names::QUESTION_WHY_EVENT`])
    Why,
    /// the question of `bnt ask-delete` ([`names::ASK_DELETE_EVENT`]; written with its paths by `askdel`)
    AskDelete,
}

impl MarkKind {
    /// The events `ev` of the mark.
    pub const fn ev(self) -> &'static str {
        match self {
            MarkKind::Wake => WAKE_INFO_EVENT,
            MarkKind::Declare => DECLARE_INFO_EVENT,
            MarkKind::Decided => DECIDED_INFO_EVENT,
            MarkKind::Why => names::QUESTION_WHY_EVENT,
            MarkKind::AskDelete => names::ASK_DELETE_EVENT,
        }
    }

    /// The kind of an events `ev` (None for any other ev).
    fn of_ev(ev: &str) -> Option<Self> {
        [
            MarkKind::Wake,
            MarkKind::Declare,
            MarkKind::Decided,
            MarkKind::Why,
            MarkKind::AskDelete,
        ]
        .into_iter()
        .find(|k| k.ev() == ev)
    }
}

impl Mark {
    pub fn kind(self) -> MarkKind {
        match self {
            Mark::Wake => MarkKind::Wake,
            Mark::Declare => MarkKind::Declare,
            Mark::Decided { .. } => MarkKind::Decided,
            Mark::Why(_) => MarkKind::Why,
        }
    }

    fn data(self, id: i64) -> serde_json::Value {
        match self {
            Mark::Wake | Mark::Declare => json!({"message": id}),
            Mark::Decided { defer } => json!({"message": id, "defer": defer}),
            Mark::Why(why) => json!({"message": id, "why": why.as_str()}),
        }
    }
}

/// Whether message `id` has a mark of `kind` (an events row of its ev that points to the message).
pub fn has_mark(conn: &Connection, id: i64, kind: MarkKind) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE ev=?1 AND json_extract(data, '$.message')=?2)",
        params![kind.ev(), id],
        |r| r.get(0),
    )?)
}

/// Puts `mark` on message `id` (the one writer of [`Mark`]; nothing when the message already has a mark of that kind).
pub fn put_mark(conn: &Connection, job: &str, actor: &str, id: i64, mark: Mark) -> Res<()> {
    if !has_mark(conn, id, mark.kind())? {
        event(conn, Some(job), actor, mark.kind().ev(), &mark.data(id))?;
    }
    Ok(())
}

/// Whether it is a decided info (decided here only): kind info and the decided mark in events ([`Mark::Decided`]), or a
/// first line with the decided body mark ([`is_decided_info`]).
pub fn has_decided_mark(conn: &Connection, id: i64, kind: MessageKind, body: &str) -> Res<bool> {
    Ok(kind == crate::message::MessageKind::Info
        && (is_decided_info(kind, body) || has_mark(conn, id, MarkKind::Decided)?))
}

/// Whether it is a decided info by its body mark: kind info, and the first line (the first non-empty line, spaces around
/// it ignored) starts with [`names::DECIDED_MARK`] or [`DEFER_MARK`]. Where the ledger can be read, use
/// [`has_decided_mark`].
pub fn is_decided_info(kind: MessageKind, body: &str) -> bool {
    kind == crate::message::MessageKind::Info
        && body
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .is_some_and(|l| strip_decided_body_mark(l).is_some())
}

/// The rest of the first line after the decided mark ([`names::DECIDED_MARK`] or [`DEFER_MARK`]); None without the mark.
/// Only this knows the decided body marks ([`has_decided_mark`] decides, `hint::decided_title` picks the title).
pub fn strip_decided_body_mark(first: &str) -> Option<&str> {
    [DEFER_MARK, names::DECIDED_MARK]
        .iter()
        .find_map(|m| first.strip_prefix(m))
}

/// Whether it is a declaration info (decided here only): kind info, and the declaration mark in events
/// ([`Mark::Declare`]) or a first line with the declaration mark ([`is_declare_info`]). The banto answers it with post
/// answer (go on, or hold and finish) before closing, and done refuses it before the answer.
pub fn is_declare(conn: &Connection, id: i64, kind: MessageKind, body: &str) -> Res<bool> {
    Ok(kind == crate::message::MessageKind::Info
        && (is_declare_info(kind, body) || has_mark(conn, id, MarkKind::Declare)?))
}

/// The banto's answer to a declaration info ([`names::DECLARE_ANSWERS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclareAnswer {
    /// go on with the widened scope
    Continue,
    /// stop the work and `finish hold`
    HoldAndEnd,
}

impl DeclareAnswer {
    /// Reads an answer body (decided here only): the first non-empty line, spaces around it ignored, equals one of
    /// [`names::DECLARE_ANSWERS`] (ASCII case ignored). None for any other text.
    pub fn parse(body: &str) -> Option<DeclareAnswer> {
        let first = body.lines().map(str::trim).find(|l| !l.is_empty())?;
        [DeclareAnswer::Continue, DeclareAnswer::HoldAndEnd]
            .into_iter()
            .find(|a| a.word().eq_ignore_ascii_case(first))
    }

    /// The word of the answer.
    pub fn word(self) -> &'static str {
        match self {
            DeclareAnswer::Continue => names::DECLARE_ANSWERS[0],
            DeclareAnswer::HoldAndEnd => names::DECLARE_ANSWERS[1],
        }
    }
}

/// The banto's last answer to a declaration info of the job's lead since the job was last held: the declaration info's
/// ID and the answer read by [`DeclareAnswer::parse`] (None when no declaration info was answered since, or the last
/// answer is not one of the words). A hold acts on the answers before it, so a reopened job starts clean.
pub fn last_declare_answer(conn: &Connection, job: &str) -> Res<Option<(i64, DeclareAnswer)>> {
    let mut st = conn.prepare(
        "SELECT d.id, d.kind, d.body, a.body FROM messages a JOIN messages d ON d.id = a.ref
         WHERE a.job=?1 AND a.kind='answer' AND a.recipient='lead' AND d.kind='info' AND d.sender='lead'
           AND a.created_at > COALESCE((SELECT max(at) FROM events WHERE job=?1 AND ev='transition'
             AND json_extract(data, '$.to')='held'), -1)
         ORDER BY a.id DESC",
    )?;
    let rows = st
        .query_map(params![job], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, MessageKind>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, kind, body, answer) in rows {
        if is_declare(conn, id, kind, &body)? {
            return Ok(DeclareAnswer::parse(&answer).map(|a| (id, a)));
        }
    }
    Ok(None)
}

/// The events marks of one message (one entry of [`MessageMarks`]). code is the machine code: the `code` of a
/// [`names::MESSAGE_CODE_EVENT`] or the `kind` of a [`names::ROUTINE_KIND_EVENT`], from the row with the smallest seq
/// (its type is checked when it is read).
#[derive(Default)]
struct Marks {
    wake: bool,
    declare: bool,
    decided: bool,
    code: Option<rusqlite::types::Value>,
}

/// The events marks of the messages of some jobs (wake, declare, decided, code), read with one query per job. Reading
/// all events once per message with `json_extract(data, '$.message')=?` grows with the number of messages, so this
/// reads `job=? AND ev IN (…)` (the index events_job_ev) and splits the rows by message id (a mark is written with the
/// job of its message). The per-message functions stay for the writers.
#[derive(Default)]
pub struct MessageMarks(std::collections::HashMap<i64, Marks>);

impl MessageMarks {
    /// Reads the marks of the messages of the jobs `jobs` (one query per job).
    pub fn of_jobs<'a>(conn: &Connection, jobs: impl IntoIterator<Item = &'a str>) -> Res<Self> {
        let mut st = conn.prepare(
            "SELECT ev, json_extract(data, '$.message'),
                    CASE WHEN ev=?2 THEN json_extract(data, '$.code')
                         WHEN ev=?3 THEN json_extract(data, '$.kind') END
               FROM events WHERE job=?1 AND ev IN (?2, ?3, ?4, ?5, ?6) ORDER BY seq",
        )?;
        let mut out = MessageMarks::default();
        let mut seen = std::collections::HashSet::new();
        for job in jobs {
            if !seen.insert(job) {
                continue;
            }
            let rows = st.query_map(
                params![
                    job,
                    names::MESSAGE_CODE_EVENT,
                    names::ROUTINE_KIND_EVENT,
                    WAKE_INFO_EVENT,
                    DECLARE_INFO_EVENT,
                    DECIDED_INFO_EVENT
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, rusqlite::types::Value>(1)?,
                        r.get::<_, rusqlite::types::Value>(2)?,
                    ))
                },
            )?;
            for row in rows {
                let (ev, message, code) = row?;
                // as with `json_extract(data, '$.message')=id`, only a number names a message
                let id = match message {
                    rusqlite::types::Value::Integer(i) => i,
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "a whole number, checked by fract"
                    )]
                    rusqlite::types::Value::Real(f) if f.fract() == 0.0 => f as i64,
                    _ => continue,
                };
                let m = out.0.entry(id).or_default();
                match MarkKind::of_ev(&ev) {
                    Some(MarkKind::Wake) => m.wake = true,
                    Some(MarkKind::Declare) => m.declare = true,
                    Some(MarkKind::Decided) => m.decided = true,
                    // not read by this query (they are not in its ev list)
                    Some(MarkKind::Why | MarkKind::AskDelete) => {}
                    None => {
                        if m.code.is_none() {
                            m.code = Some(code);
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    fn get(&self, id: i64) -> Option<&Marks> {
        self.0.get(&id)
    }

    /// The same as [`has_mark`] with [`MarkKind::Wake`].
    pub fn wake(&self, id: i64) -> bool {
        self.get(id).is_some_and(|m| m.wake)
    }

    /// The same as [`is_declare`].
    pub fn declare(&self, id: i64, kind: MessageKind, body: &str) -> bool {
        kind == MessageKind::Info
            && (is_declare_info(kind, body) || self.get(id).is_some_and(|m| m.declare))
    }

    /// The same as [`has_decided_mark`].
    pub fn decided(&self, id: i64, kind: MessageKind, body: &str) -> bool {
        kind == MessageKind::Info
            && (is_decided_info(kind, body) || self.get(id).is_some_and(|m| m.decided))
    }

    /// The machine code of message `id` (None without one; a value that is not text fails).
    pub fn code(&self, id: i64) -> Res<Option<String>> {
        use rusqlite::types::{FromSql as _, ValueRef};
        match self.get(id).and_then(|m| m.code.as_ref()) {
            None => Ok(None),
            Some(v) => Ok(Some(String::column_result(ValueRef::from(v)).map_err(
                |e| rusqlite::Error::FromSqlConversionFailure(0, v.data_type(), Box::new(e)),
            )?)),
        }
    }
}

/// Puts the routine kind code on the question of an --mcp job whose MCP tools do not work (the message `bnt mcp check`
/// built; in the transaction that built it; never twice).
pub fn mark_mcp_load(conn: &Connection, job: &str, id: i64) -> Res<()> {
    if routine_kind(conn, id)?.is_none() {
        event(
            conn,
            Some(job),
            "lead",
            names::ROUTINE_KIND_EVENT,
            &json!({"message": id, "kind": names::ROUTINE_MCP_LOAD}),
        )?;
    }
    Ok(())
}

/// The routine kind code of a message (None without the mark).
pub fn routine_kind(conn: &Connection, id: i64) -> Res<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT json_extract(data, '$.kind') FROM events WHERE ev=?1
               AND json_extract(data, '$.message')=?2 ORDER BY seq LIMIT 1",
            params![names::ROUTINE_KIND_EVENT, id],
            |r| r.get(0),
        )
        .optional()?)
}

/// Whether it is a declaration info by its body mark: kind info, and the first line (the first non-empty line, spaces
/// around it ignored) starts with [`DECLARE_INFO_MARK`] (a declaration that wrote the mark in its body). Where the ledger
/// can be read, use [`is_declare`], which also looks at the events mark.
pub fn is_declare_info(kind: MessageKind, body: &str) -> bool {
    kind == crate::message::MessageKind::Info
        && body
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .is_some_and(|l| l.starts_with(DECLARE_INFO_MARK))
}

/// Whether the job is held (a declaration info of a held job may be done without an answer).
pub fn job_held(conn: &Connection, job: &str) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE name=?1 AND state=?2)",
        params![job, JobState::Held],
        |r| r.get(0),
    )?)
}

crate::word::word_enum! {
    /// `messages.kind` (the words of the CHECK of the messages table).
    pub enum MessageKind {
        Question => "question",
        Info => "info",
        Final => "final",
        Answer => "answer",
        Request => "request",
        Stop => "stop",
        Report => "report",
        Rework => "rework",
    }
}

impl MessageKind {
    /// question and final: the lead waits for the banto's answer.
    pub fn needs_answer(self) -> bool {
        matches!(self, MessageKind::Question | MessageKind::Final)
    }

    /// The kinds that become done when read.
    pub fn done_on_read(self) -> bool {
        match self {
            MessageKind::Request
            | MessageKind::Answer
            | MessageKind::Report
            | MessageKind::Rework
            | MessageKind::Stop => true,
            MessageKind::Question | MessageKind::Info | MessageKind::Final => false,
        }
    }
}

/// The state of a message, read once from the columns `read_at`, `done_at` and `superseded` ([`message_from_row`]).
/// Only the transition functions write those columns: [`mark_read`], [`mark_answered`], [`mark_done`],
/// [`withdraw_row`] and [`supersede_final`] (and [`insert_message`], which makes an unread row).
///
/// | state | read_at | done_at | superseded |
/// |---|---|---|---|
/// | Unread | NULL | NULL | 0 |
/// | Read (question, info and final only; other kinds become done when read) | set | NULL | 0 |
/// | Done | set | set | 0 |
/// | Withdrawn (`bnt withdraw`, cleanup, a final replaced by a request) | set | set | 1 |
///
/// No writer makes the other combinations. A row with one of them (written by hand) reads the way the SQL fragment
/// [`UNREAD_WHERE`] reads it: superseded=1 is Withdrawn, then no read_at is Unread, then no done_at is Read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageState {
    Unread,
    Read,
    Done,
    Withdrawn,
}

impl MessageState {
    fn of_columns(read_at: Option<i64>, done_at: Option<i64>, superseded: bool) -> Self {
        match (superseded, read_at, done_at) {
            (true, _, _) => MessageState::Withdrawn,
            (false, None, _) => MessageState::Unread,
            (false, Some(_), None) => MessageState::Read,
            (false, Some(_), Some(_)) => MessageState::Done,
        }
    }

    /// Done or withdrawn: nothing is left to do with it (no answer, no done).
    pub fn closed(self) -> bool {
        match self {
            MessageState::Done | MessageState::Withdrawn => true,
            MessageState::Unread | MessageState::Read => false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MessageRow {
    pub id: i64,
    pub job: String,
    pub kind: MessageKind,
    pub sender: String,
    pub recipient: String,
    pub ref_: Option<i64>,
    pub body: String,
    pub decisions: Option<String>,
    pub approve: Option<String>,
    pub wait_ok: bool,
    pub created_at: i64,
    /// The stored time it was read, for display (`--json`); decide with [`MessageRow::state`]
    pub read_at: Option<i64>,
    /// The stored time it was done, for display (`--json`); decide with [`MessageRow::state`]
    pub done_at: Option<i64>,
    pub state: MessageState,
}

pub const MESSAGE_COLS: &str = "id, job, kind, sender, recipient, ref, body, decisions, approve, wait_ok, created_at, read_at, done_at, superseded";

pub fn message_from_row(r: &Row) -> rusqlite::Result<MessageRow> {
    let read_at = r.get(11)?;
    let done_at = r.get(12)?;
    Ok(MessageRow {
        id: r.get(0)?,
        job: r.get(1)?,
        kind: r.get(2)?,
        sender: r.get(3)?,
        recipient: r.get(4)?,
        ref_: r.get(5)?,
        body: r.get(6)?,
        decisions: r.get(7)?,
        approve: r.get(8)?,
        wait_ok: r.get::<_, i64>(9)? != 0,
        created_at: r.get(10)?,
        read_at,
        done_at,
        state: MessageState::of_columns(read_at, done_at, r.get::<_, i64>(13)? != 0),
    })
}

pub fn get_message(conn: &Connection, id: i64) -> Res<Option<MessageRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {MESSAGE_COLS} FROM messages WHERE id=?1"),
            params![id],
            message_from_row,
        )
        .optional()?)
}

#[derive(Debug, Clone)]
pub struct JobRow {
    pub name: String,
    pub short: String,
    pub kind: JobKind,
    pub state: JobState,
    pub note: String,
    pub epoch: i64,
    pub wait_ok: bool,
}

pub const JOB_COLS: &str = "name, short, kind, state, note, epoch, wait_ok";

pub fn job_from_row(r: &Row) -> rusqlite::Result<JobRow> {
    Ok(JobRow {
        name: r.get(0)?,
        short: r.get(1)?,
        kind: r.get(2)?,
        state: r.get(3)?,
        note: r.get(4)?,
        epoch: r.get(5)?,
        wait_ok: r.get::<_, i64>(6)? != 0,
    })
}

pub fn get_job(conn: &Connection, name: &str) -> Res<Option<JobRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {JOB_COLS} FROM jobs WHERE name=?1"),
            params![name],
            job_from_row,
        )
        .optional()?)
}

fn must_job(conn: &Connection, name: &str) -> Res<JobRow> {
    get_job(conn, name)?.ok_or_else(|| {
        Fail::context(
            format!("job {name} is not in the ledger"),
            "check the job name",
        )
    })
}

/// Finds the job by its name or the lead's name (short; only when unique among jobs that have not ended).
pub fn resolve_job(conn: &Connection, arg: &str) -> Res<JobRow> {
    if arg.contains('/') || arg.contains('.') || arg.is_empty() {
        return Err(Fail::usage(
            format!("a job cannot be given as a path or with \".\": {arg}"),
            "use the job name (YYYYmmdd-<theme>) or the short name",
        ));
    }
    if let Some(r) = get_job(conn, arg)? {
        return Ok(r);
    }
    let mut stmt = conn.prepare(&format!(
        "SELECT {JOB_COLS} FROM jobs WHERE short=?1 AND state<>'done'"
    ))?;
    let found: Vec<JobRow> = stmt
        .query_map(params![arg], job_from_row)?
        .collect::<rusqlite::Result<_>>()?;
    match found.len() {
        1 => Ok(found.into_iter().next().unwrap_or_else(|| unreachable!())),
        _ => {
            let mut stmt = conn
                .prepare("SELECT name, short FROM jobs WHERE state<>'done' ORDER BY created_at")?;
            let cands: Vec<String> = stmt
                .query_map([], |r| {
                    Ok(format!(
                        "{} ({})",
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let f = Fail::usage(
                if found.is_empty() {
                    format!("no job {arg}")
                } else {
                    format!("job {arg} is not unique")
                },
                if cands.is_empty() {
                    format!("no running job (check with {BIN} status)")
                } else {
                    format!("candidates: {}", cands.join(", "))
                },
            );
            // no job at all has that name (more than one open job with that short name is a plain usage error)
            Err(if found.is_empty() {
                f.with_reason(crate::error::Reason::NoJob)
            } else {
                f
            })
        }
    }
}

/// The events ev when a message is posted (data `message` holds the message ID).
pub const POST_EVENT: &str = "post";

pub fn event(
    conn: &Connection,
    job: Option<&str>,
    actor: &str,
    ev: &str,
    data: &serde_json::Value,
) -> Res<i64> {
    conn.execute(
        "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![timefmt::now_ms(), job, actor, ev, data.to_string()],
    )?;
    Ok(conn.last_insert_rowid())
}

/// The length of a note in characters (cut at 30).
pub const NOTE_CHARS: usize = 30;

/// Writes a transition that [`jobstate::next`] allowed, with the note (None leaves the note as it is). The only writer
/// of `jobs.state`, `epoch`, `result` and `closed_at`, and of `wait_ok=0`.
pub fn transition_note(
    conn: &Connection,
    job: &str,
    actor: &str,
    t: &Transition,
    note: Option<&str>,
) -> Res<()> {
    transition_with(conn, job, actor, t, note, serde_json::Map::new())
}

/// [`transition_note`] with more fields in the transition event (T1 adds the `gate` line). A transition without `from`
/// (T1) writes only the event: `bnt start` inserted the row in that state.
pub fn transition_with(
    conn: &Connection,
    job: &str,
    actor: &str,
    t: &Transition,
    note: Option<&str>,
    extra: serde_json::Map<String, serde_json::Value>,
) -> Res<()> {
    if t.from.is_some() {
        conn.execute(
            "UPDATE jobs SET state=?1, epoch=epoch+?2, note=coalesce(?3, note) WHERE name=?4",
            params![t.to, i64::from(t.rule.moves_epoch()), note, job],
        )?;
    }
    match t.columns {
        Columns::Keep => {}
        Columns::UseUpWaitOk => {
            conn.execute("UPDATE jobs SET wait_ok=0 WHERE name=?1", params![job])?;
        }
        Columns::Close(result) => {
            conn.execute(
                "UPDATE jobs SET result=?1, closed_at=?2 WHERE name=?3",
                params![result.word(), timefmt::now_ms(), job],
            )?;
        }
        Columns::Reopen => {
            conn.execute("UPDATE jobs SET closed_at=NULL WHERE name=?1", params![job])?;
        }
    }
    let mut data = serde_json::Map::new();
    data.insert("from".into(), json!(t.from));
    data.insert("to".into(), json!(t.to));
    data.insert("rule".into(), json!(t.rule));
    data.extend(extra);
    event(
        conn,
        Some(job),
        actor,
        names::EV_TRANSITION,
        &serde_json::Value::Object(data),
    )?;
    Ok(())
}

/// The delivery record.
pub fn record_delivery(
    conn: &Connection,
    message: i64,
    peer_status: Option<&str>,
    result: crate::deliver::Attempt,
) -> Res<()> {
    conn.execute(
        "INSERT INTO deliveries(message, at, peer_status, result) VALUES (?1, ?2, ?3, ?4)",
        params![message, timefmt::now_ms(), peer_status, result],
    )?;
    event(
        conn,
        None,
        BIN,
        "deliver",
        &json!({"message": message, "peer_status": peer_status, "result": result}),
    )?;
    Ok(())
}

/// The number of unread instructions to `addr` (`worker:<task>`, `reviewer:<task>`) within the job (withdrawn ones left
/// out). Used by the gate of bnt report (unread ones refuse the report) and by the gates of the lead's next and merge (the
/// worker has not read an instruction sent after its report).
pub fn unread_instructions(conn: &Connection, job: &str, addr: &str) -> Res<i64> {
    Ok(conn.query_row(
        &format!(
            "SELECT count(*) FROM messages m WHERE m.job=?1 AND m.recipient=?2 AND {UNREAD_WHERE}"
        ),
        params![job, addr],
        |x| x.get(0),
    )?)
}

pub fn unread_count(conn: &Connection, recipient: &str, job: Option<&str>) -> Res<i64> {
    Ok(match job {
        Some(r) => conn.query_row(
            &format!("SELECT count(*) FROM messages m WHERE m.recipient=?1 AND m.job=?2 AND {UNREAD_WHERE}"),
            params![recipient, r],
            |x| x.get(0),
        )?,
        None => conn.query_row(
            &format!("SELECT count(*) FROM messages m WHERE m.recipient=?1 AND {UNREAD_WHERE}"),
            params![recipient],
            |x| x.get(0),
        )?,
    })
}

/// The oldest unanswered message (when it was posted, and its ID).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Oldest {
    /// when it was posted (created_at, ms)
    pub at: i64,
    pub id: i64,
}

impl Oldest {
    /// "X min = <ID>, posted MM-DD HH:MM" (counted from the post, so the time before it was read counts too).
    pub fn label(&self, now: i64) -> String {
        format!(
            "{} min = {}, posted {}",
            timefmt::minutes_since(self.at, now),
            self.id,
            timefmt::local_minute(self.at)
        )
    }
}

/// The count of unanswered messages (question and final without done) and the oldest one (smallest created_at; on a tie,
/// the smaller ID).
pub fn unanswered(conn: &Connection, job: Option<&str>) -> Res<(i64, Option<Oldest>)> {
    // two texts depending on job: `?1 IS NULL OR job=?1` cannot use the index messages_job_kind
    let base =
        "kind IN ('question','final') AND recipient='banto' AND done_at IS NULL AND superseded=0";
    let filter = match job {
        Some(_) => format!("{base} AND job=?1"),
        None => base.to_string(),
    };
    let args: Vec<&dyn rusqlite::ToSql> = match &job {
        Some(r) => vec![r],
        None => vec![],
    };
    let n: i64 = conn.query_row(
        &format!("SELECT count(*) FROM messages WHERE {filter}"),
        args.as_slice(),
        |r| r.get(0),
    )?;
    let oldest = conn
        .query_row(
            &format!(
                "SELECT created_at, id FROM messages WHERE {filter} ORDER BY created_at, id LIMIT 1"
            ),
            args.as_slice(),
            |r| {
                Ok(Oldest {
                    at: r.get(0)?,
                    id: r.get(1)?,
                })
            },
        )
        .optional()?;
    Ok((n, oldest))
}

pub struct NewMessage<'a> {
    pub job: &'a str,
    pub kind: MessageKind,
    pub sender: &'a str,
    pub recipient: &'a str,
    pub ref_: Option<i64>,
    pub body: &'a str,
    pub decisions: Option<String>,
    pub approve: Option<&'a str>,
    pub wait_ok: bool,
    /// whether body dedup applies (answer is made idempotent by the `answer:<original ID>` match instead)
    pub dedup: bool,
    /// the integration head that a question or final is about (its post event keeps it; a merge approval is bound to it)
    pub head: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Posted {
    New(i64),
    /// a rerun (same sender, recipient, kind and body, the earlier message still unread, within 60 seconds)
    Rerun(i64),
}

impl Posted {
    pub fn id(self) -> i64 {
        match self {
            Posted::New(i) | Posted::Rerun(i) => i,
        }
    }
}

/// Posts. With `dedup`, deduplicates: same sender, recipient, kind, body and typed columns ref, decisions, approve and
/// wait_ok, the earlier message still unread, within 60 seconds, is a rerun.
pub fn insert_message(conn: &Connection, m: &NewMessage, now: i64) -> Res<Posted> {
    let dup: Option<i64> = if m.dedup {
        conn.query_row(
            &format!(
                "SELECT id FROM messages m WHERE job=?1 AND kind=?2 AND sender=?3 AND recipient=?4 AND body=?5
               AND ref IS ?7 AND decisions IS ?8 AND approve IS ?9 AND wait_ok=?10
               AND {UNREAD_WHERE} AND created_at>=?6 ORDER BY id DESC LIMIT 1"
            ),
            params![
                m.job,
                m.kind,
                m.sender,
                m.recipient,
                m.body,
                now - DEDUP_MS,
                m.ref_,
                m.decisions,
                m.approve,
                m.wait_ok as i64
            ],
            |r| r.get(0),
        )
        .optional()?
    } else {
        None
    };
    if let Some(id) = dup {
        return Ok(Posted::Rerun(id));
    }
    conn.execute(
        "INSERT INTO messages(job, kind, sender, recipient, ref, body, decisions, approve, wait_ok, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            m.job,
            m.kind,
            m.sender,
            m.recipient,
            m.ref_,
            m.body,
            m.decisions,
            m.approve,
            m.wait_ok as i64,
            now
        ],
    )?;
    let id = conn.last_insert_rowid();
    let mut data = json!({"message": id, "kind": m.kind, "to": m.recipient, "ref": m.ref_});
    if let Some(head) = m.head {
        data["head"] = json!(head);
    }
    event(conn, Some(m.job), m.sender, POST_EVENT, &data)?;
    Ok(Posted::New(id))
}

/// The result of a post (for display).
#[derive(Debug, Clone)]
pub struct PostResult {
    pub posted: Posted,
    pub kind: MessageKind,
    pub job: String,
    pub recipient: String,
    pub state: JobState,
    pub notes: Vec<String>,
    pub next: String,
}

fn transition_fail(state: JobState, can: &str) -> Fail {
    Fail::new(
        Code::Transition,
        format!("the job is {}", state.label()),
        format!("what you can do in this state: {can}"),
    )
}

fn body_check(body: &str) -> Res<()> {
    if body.len() > BODY_MAX {
        return Err(Fail::new(
            Code::TooLarge,
            format!(
                "the body is {} bytes, over the limit of {BODY_MAX}",
                body.len()
            ),
            "put long content in a file and write its path in the body",
        ));
    }
    Ok(())
}

/// Posts to the banto in the lead's name (the decision check, the state check and dedup are the same as post question,
/// info and final). The role check is the caller's (`post` only for the lead, `ask-delete` for the lead and workers).
/// `head` is the integration head now, for a message that may ask for the merge approval.
pub fn post_as_lead(
    conn: &Connection,
    job_name: &str,
    kind: MessageKind,
    body: &str,
    head: Option<&str>,
) -> Res<PostResult> {
    body_check(body)?;
    if body.trim().is_empty() {
        return Err(Fail::usage(
            "empty body",
            format!("pass the body on stdin (e.g. {BIN} post {kind} < body.md)"),
        ));
    }
    let pts = match kind {
        crate::message::MessageKind::Question | crate::message::MessageKind::Final => {
            let p = decisions::parse(body, kind == crate::message::MessageKind::Final).map_err(
                |e| match e {
                    decisions::ParseError::Approve(m) => Fail::usage(
                        format!("decision approval format error: {m}"),
                        decisions::FORMAT_FIX,
                    ),
                    decisions::ParseError::Format(m) => Fail::new(
                        Code::Guard,
                        format!("decision format error: {m}"),
                        decisions::FORMAT_FIX,
                    ),
                },
            )?;
            Some(serde_json::to_string(&p)?)
        }
        _ => None,
    };
    let job = must_job(conn, job_name)?;
    let now = timefmt::now_ms();
    let actor = Role::Lead.addr();
    // the transition of a final (T3), written when the post is new
    let mut t3 = None;
    match kind {
        crate::message::MessageKind::Final => {
            let unread = unread_count(conn, &actor, Some(&job.name))?;
            match jobstate::next(Some(job.state), JobEvent::PostFinal { unread: unread > 0 }) {
                Ok(t) => t3 = Some(t),
                Err(Refusal::Already(_)) => {
                    let same: Option<i64> = conn
                        .query_row(
                            "SELECT id FROM messages WHERE job=?1 AND kind='final' AND superseded=0 AND done_at IS NULL
                           AND body=?2 ORDER BY id DESC LIMIT 1",
                            params![job.name, body],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if let Some(id) = same {
                        return Ok(PostResult {
                            posted: Posted::Rerun(id),
                            kind,
                            job: job.name,
                            recipient: "banto".into(),
                            state: JobState::AwaitingFinal,
                            notes: vec![],
                            next: lead_post_step(kind, JobState::AwaitingFinal),
                        });
                    }
                    return Err(transition_fail(
                        job.state,
                        "wait for an answer or request from the banto (a final cannot be posted again)",
                    ));
                }
                Err(Refusal::NoRule(s)) => {
                    return Err(transition_fail(s, &format!("{BIN} post question or info")));
                }
                Err(Refusal::Unread) => {
                    return Err(Fail::new(
                        Code::Guard,
                        format!("the lead has {unread} unread"),
                        format!(
                            "Unread: {unread}. Read them with {BIN} inbox, then post the final"
                        ),
                    ));
                }
                Err(
                    r @ (Refusal::Closed
                    | Refusal::Unfinished
                    | Refusal::NoWaitOk
                    | Refusal::Live
                    | Refusal::LiveUnknown
                    | Refusal::NoJob),
                ) => return Err(r.bug()),
            }
        }
        _ => {
            if job.state.is_closed() {
                return Err(transition_fail(job.state, &format!("{BIN} show")));
            }
        }
    }
    let posted = insert_message(
        conn,
        &NewMessage {
            job: &job.name,
            kind,
            sender: &actor,
            recipient: "banto",
            ref_: None,
            body,
            decisions: pts.clone(),
            approve: None,
            wait_ok: false,
            dedup: true,
            head,
        },
        now,
    )?;
    let mut state = job.state;
    if let Some(t) = t3
        && matches!(posted, Posted::New(_))
    {
        let title = pts
            .as_deref()
            .and_then(|p| serde_json::from_str::<Vec<decisions::Decision>>(p).ok())
            .and_then(|v| v.first().map(|p| p.title.clone()));
        transition_note(conn, &job.name, &actor, &t, title.as_deref())?;
        state = t.to;
    }
    Ok(PostResult {
        posted,
        kind,
        job: job.name,
        recipient: "banto".into(),
        state,
        notes: vec![],
        next: lead_post_step(kind, state),
    })
}

/// The lead's step after it posted a `kind` to the banto (the job now in `state`). A final (awaiting-final): wait in the
/// background for the banto's answer or request. A question: wait in the background for the answer and the workers
/// (questions also come while workers run). Any other kind: the lead goes on, so the turn may end.
fn lead_post_step(kind: MessageKind, state: JobState) -> String {
    let end = || "end the turn".to_string();
    match kind {
        MessageKind::Final if state == JobState::AwaitingFinal => format!(
            "{} (it returns on an answer or request from the banto)",
            crate::wait::bg_step("--message")
        ),
        MessageKind::Question => format!(
            "{} (it returns on the banto's answer or on the workers)",
            crate::wait::bg_step("")
        ),
        MessageKind::Final
        | MessageKind::Info
        | MessageKind::Answer
        | MessageKind::Request
        | MessageKind::Stop
        | MessageKind::Report
        | MessageKind::Rework => end(),
    }
}

/// Reads `--choice 1=2,2=1`.
pub fn parse_choice(s: &str) -> Res<BTreeMap<u32, u32>> {
    let bad = || {
        Fail::usage(
            format!("bad --choice: {s}"),
            "--choice <decision>=<option number>,… (e.g. --choice 1=2,2=1)",
        )
    };
    let mut out = BTreeMap::new();
    for part in s.split(',') {
        let (a, b) = part.split_once('=').ok_or_else(bad)?;
        let a: u32 = a.trim().parse().map_err(|_| bad())?;
        let b: u32 = b.trim().parse().map_err(|_| bad())?;
        if a == 0 || b == 0 || out.insert(a, b).is_some() {
            return Err(bad());
        }
    }
    Ok(out)
}

/// A flow approval: the `--approve` value, the always-ask item that makes the commands require it (None: always
/// required) and what it lets through (`bnt help ask-rules` lists them from here).
pub struct FlowApproval {
    pub name: &'static str,
    pub ask: Option<&'static str>,
    /// the `bnt` commands that check it (without the binary name)
    pub cmds: &'static [&'static str],
    /// what it lets through
    pub what: &'static str,
}

/// The flow approvals (make, merge, discard, install). install is the production install after the PR is merged.
pub const FLOW_APPROVALS: [FlowApproval; 4] = [
    FlowApproval {
        name: "pr",
        ask: Some(crate::flow::ASK_PR),
        cmds: &["pr create"],
        what: "creating the PR",
    },
    FlowApproval {
        name: "merge",
        ask: Some(crate::flow::ASK_MERGE),
        cmds: &["automerge enable", "merge --to-base"],
        what: "merging into the base",
    },
    FlowApproval {
        name: "discard",
        ask: Some(crate::flow::ASK_DISCARD),
        cmds: &["cleanup --discard"],
        what: "throwing away a task that is not merged or has uncommitted work; it cannot go with other approvals",
    },
    FlowApproval {
        name: "install",
        ask: None,
        cmds: &["self install"],
        what: "the production install after the PR is merged",
    },
];

/// The lines of `bnt help ask-rules` that say when each flow approval is needed (from [`FLOW_APPROVALS`]).
pub fn flow_approvals_help() -> String {
    let mut s = String::from(
        "Approvals (an answer with --approve <name>; a text answer is not an approval):\n",
    );
    for a in &FLOW_APPROVALS {
        let when = match a.ask {
            Some(ask) if ask == crate::flow::ASK_MERGE => format!(
                "when {ask} is in the always-ask list, or the change hits an exception (rights, data loss, cost, a lock, or {} of the repository)",
                names::REPO_FILE
            ),
            Some(ask) => format!("when {ask} is in the always-ask list"),
            None => "always".to_string(),
        };
        let cmds = a
            .cmds
            .iter()
            .map(|c| format!("{BIN} {c}"))
            .collect::<Vec<_>>()
            .join(", ");
        s.push_str(&format!(
            "- {} ({when}): {}. Checked by {cmds}\n",
            a.name, a.what
        ));
    }
    s
}

/// The table of the flow approvals followed by the always-ask category names (in the order of `config::ASK_ITEMS`).
const APPROVAL_LIST: [&str; FLOW_APPROVALS.len() + crate::config::ASK_ITEMS.len()] = {
    let mut out = [""; FLOW_APPROVALS.len() + crate::config::ASK_ITEMS.len()];
    let mut i = 0;
    while i < FLOW_APPROVALS.len() {
        out[i] = FLOW_APPROVALS[i].name;
        i += 1;
    }
    let mut j = 0;
    while j < crate::config::ASK_ITEMS.len() {
        out[i + j] = crate::config::ASK_ITEMS[j].id;
        j += 1;
    }
    out
};

/// The typed approvals (`post answer <ID> --approve <kind>`). After the flow approvals come the always-ask category names
/// (billing, data-delete, …): approvals that let an operation within the job pass an approval gate (`[[guard]]`; the
/// pretool hook reads them; delegation never gives them).
pub const APPROVALS: &[&str] = &APPROVAL_LIST;

/// The description of the `--approve` values (the usage line and the fix text).
pub const APPROVE_USAGE: &str = "pr|merge|discard|install|<always-ask category>";

/// Puts the `--approve` values (repeated and comma-separated, mixed freely) into the approval of one answer. The ledger
/// keeps them comma-separated in the order of `APPROVALS` (for example `merge,install`). Unknown, empty and duplicate
/// values, and discard together with another (make, merge, install), are refused as contradictions. None without
/// values.
pub fn parse_approve(vals: &[String]) -> Res<Option<String>> {
    if vals.is_empty() {
        return Ok(None);
    }
    let given = vals.join(",");
    let fix = format!(
        "one of --approve {APPROVE_USAGE} (categories: {}). Several: comma separated or repeated (e.g. --approve merge,install)",
        crate::config::ASK_ITEMS
            .iter()
            .map(|a| a.id)
            .collect::<Vec<_>>()
            .join(", ")
    );
    let mut got: Vec<&str> = Vec::new();
    for v in vals.iter().flat_map(|v| v.split(',')).map(str::trim) {
        if v.is_empty() {
            return Err(Fail::usage(
                format!("--approve {given} has an empty value"),
                fix,
            ));
        }
        if !APPROVALS.contains(&v) {
            return Err(Fail::usage(format!("--approve {v} is not allowed"), fix));
        }
        if got.contains(&v) {
            return Err(Fail::usage(
                format!("--approve {given} repeats {v}"),
                "write each approval once",
            ));
        }
        got.push(v);
    }
    if got.len() > 1 && got.contains(&"discard") {
        return Err(Fail::usage(
            format!(
                "--approve {given} contradicts itself (discard is the approval to throw away and cannot go with other approvals)"
            ),
            "to throw away, use --approve discard alone; to go on, drop discard",
        ));
    }
    Ok(Some(
        APPROVALS
            .iter()
            .filter(|a| got.contains(a))
            .copied()
            .collect::<Vec<_>>()
            .join(","),
    ))
}

/// The approval routes. button: the user answered with buttons (AskUserQuestion); text: an explicit instruction the user
/// wrote on their own (their words in `--said`); delegated: delegation (only within `[[delegate]]` of the config,
/// [`crate::delegate`]). bnt decides button and text by matching the approval ledger ([`crate::apprledger`],
/// [`decide_via`]). The decided value goes into `via` of the events op `approve`.
pub const VIAS: &[&str] = &[VIA_BUTTON, VIA_TEXT, VIA_DELEGATED];

pub const VIA_BUTTON: &str = "button";

/// the text route (needs `--said`)
pub const VIA_TEXT: &str = "text";

/// the delegation route
pub const VIA_DELEGATED: &str = "delegated";

/// The approval to pass (kinds, the declared route, the words, the head of the job's integration branch). [`decide_via`]
/// decides the route and keeps it in the events op `approve`.
#[derive(Debug, Clone)]
pub struct Grant<'a> {
    /// the kinds as `parse_approve` put them (for example `merge,install`)
    pub kinds: &'a str,
    /// the value of `--via` (None when absent; bnt decides by matching the ledger)
    pub via: Option<&'static str>,
    pub said: Option<&'a str>,
    pub head: Option<&'a str>,
    /// the session of the agent that ran the answer (`CLAUDE_CODE_SESSION_ID` of the environment); records do not count
    /// when it differs from the banto's session in the ledger
    pub session: Option<&'a str>,
    /// what delegation (`--via delegated`) needs, after check 1 (the config) passed ([`crate::delegate::Input`])
    pub delegate: Option<&'a crate::delegate::Input>,
    /// how to ask the user, for the fix of a refusal ([`crate::config::Config::ask_user_fix`]; follows `[ask] channel`)
    pub ask_fix: &'a str,
}

/// Checks the form of `--via` and `--said` and returns the declared route (None without `--via`). `--via` needs
/// `--approve`, and `--said` is needed only with `--via text`. All are exit 2 (matching the ledger is [`decide_via`];
/// delegated is [`crate::delegate`]). `ask_fix` is how to ask the user ([`crate::config::Config::ask_user_fix`]).
pub fn parse_via(
    via: Option<&str>,
    said: Option<&str>,
    approve: bool,
    ask_fix: &str,
) -> Res<Option<&'static str>> {
    let fix = format!(
        "{ask_fix}; or, for an instruction the user wrote on their own, --via text --said '<a copy of those words>'"
    );
    let fix = fix.as_str();
    let Some(v) = via else {
        if said.is_some() {
            return Err(Fail::usage("--said goes only with --via text", fix));
        }
        return Ok(None);
    };
    if !approve {
        return Err(Fail::usage(
            format!("--via {v} goes with --approve (the route is the route of the approval)"),
            fix,
        ));
    }
    let Some(v) = VIAS.iter().copied().find(|x| *x == v) else {
        return Err(Fail::usage(
            format!("--via {v} is not allowed (one of {})", VIAS.join(", ")),
            fix,
        ));
    };
    match (v, said.map(str::trim)) {
        (VIA_TEXT, None | Some("")) => Err(Fail::usage(
            "--via text needs --said '<words the user wrote on their own>'",
            fix,
        )),
        (VIA_TEXT, Some(_)) | (_, None) => Ok(Some(v)),
        (_, Some(_)) => Err(Fail::usage(
            format!("--said goes only with --via text (not with --via {v})"),
            fix,
        )),
    }
}

/// The refusal when no approval route is found (exit 15, reason no-approval-path).
fn no_path(msg: String, fix: String) -> Fail {
    Fail::new(Code::Unanswerable, msg, fix).with_reason(crate::error::Reason::NoApprovalPath)
}

/// The identifiers of the job being answered (a guard against slips): the PR number `#n` (plain digits would match dates
/// and the like, so they are not matched), the job name, theme, short and queue ID `q<n>`. A match inside a run of
/// letters and digits does not count.
struct JobIds {
    pr: Option<u64>,
    words: Vec<String>,
    qids: Vec<i64>,
}

impl JobIds {
    fn load(conn: &Connection, job: &str) -> Res<JobIds> {
        let r = crate::records::must_job_full(conn, job)?;
        let pr = r
            .pr_url
            .as_deref()
            .and_then(|u| u.rsplit_once("/pull/"))
            .and_then(|(_, n)| n.trim_end_matches('/').parse::<u64>().ok());
        let qids: Vec<i64> = conn
            .prepare("SELECT id FROM queue WHERE started=?1")?
            .query_map(params![job], |x| x.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut words: Vec<String> = vec![r.name.clone(), r.theme.clone(), r.short.clone()];
        words.retain(|w| !w.trim().is_empty());
        Ok(JobIds { pr, words, qids })
    }

    /// Whether `s` names the job.
    fn named_in(&self, s: &str) -> bool {
        let lower = s.to_lowercase();
        self.pr
            .is_some_and(|n| has_token(s, &format!("#{n}")) || has_token(s, &format!("＃{n}")))
            || self
                .words
                .iter()
                .any(|w| has_token(&lower, &w.to_lowercase()))
            || self
                .qids
                .iter()
                .any(|q| has_token(&lower, &format!("q{q}")))
    }

    /// The list of identifiers (added to the refusal text).
    fn list(&self) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        if let Some(n) = self.pr {
            ids.push(format!("#{n}"));
        }
        ids.extend(self.words.iter().cloned());
        ids.extend(self.qids.iter().map(|q| format!("q{q}")));
        ids
    }
}

/// From when on the user's words count ([`typed_words`]).
pub struct After {
    /// epoch ms
    pub at: i64,
    /// the same in words, for the refusal ("after message 12 was posted")
    pub what: String,
}

/// The `--said` match of `post answer --via text` and `bnt go on`: `said` is part of something the user typed in the
/// banto's session after `after`, and names the job `job` when there is one. `session` is the session of the agent that
/// runs the command. Returns the seq of that record; without a match, exit 15 (`no-approval-path`) with `fix`.
pub fn typed_words(
    conn: &Connection,
    said: &str,
    session: Option<&str>,
    after: &After,
    job: Option<&str>,
    fix: &str,
) -> Res<i64> {
    let recs = crate::apprledger::of_banto(conn, session, after.at)?;
    let Some(p) = recs.typed(said) else {
        return Err(no_path(
            format!(
                "the --said words are not in what the user said {} (the {} records)",
                after.what,
                names::USER_PROMPT_EVENT
            ),
            format!(
                "copy the user's typed words as is into --said. If you reworded them, copy again; if there are none, {fix}"
            ),
        ));
    };
    if let Some(job) = job {
        let ids = JobIds::load(conn, job)?;
        if !ids.named_in(said) {
            return Err(no_path(
                format!(
                    "the --said words do not name the job ({}). A reply like \"ok\" is not read as approval",
                    ids.list().join(", ")
                ),
                fix.to_string(),
            ));
        }
    }
    Ok(p.seq)
}

/// Decides the approval route by matching the ledger. The records that count are those in the banto's session
/// ([`context::banto_session`]; none when the session that ran the answer differs) after the post of the message being
/// answered. Returns (route, the id of the events used for the match).
/// - delegated: matched by [`crate::delegate`] (passes here)
/// - text: `--said` is part of something the user said (user-prompt) and names the job ([`typed_words`])
/// - button and no `--via`: the question text or the chosen answer of a button answer (ask-answer) names the job
///
/// When nothing matches, exit 15 (`no-approval-path`).
fn decide_via(
    conn: &Connection,
    job: &str,
    orig: &MessageRow,
    g: &Grant,
) -> Res<(&'static str, Option<i64>)> {
    if g.via == Some(VIA_DELEGATED) {
        return Ok((VIA_DELEGATED, None));
    }
    let id = orig.id;
    if g.via == Some(VIA_TEXT) {
        let said = g.said.map(str::trim).unwrap_or_default();
        let after = After {
            at: orig.created_at,
            what: format!("after message {id} was posted"),
        };
        let seq = typed_words(conn, said, g.session, &after, Some(job), g.ask_fix)?;
        return Ok((VIA_TEXT, Some(seq)));
    }
    let ids = JobIds::load(conn, job)?;
    let recs = crate::apprledger::of_banto(conn, g.session, orig.created_at)?;
    // button answers (in the banto's session) and ledger asks the ui answered (not filtered by session; an ask whose ref is
    // another message does not count)
    let ledger = crate::apprledger::answered_asks(conn, job, id, orig.created_at)?;
    let hit = recs.asks.iter().chain(ledger.iter()).find(|a| {
        a.answers
            .iter()
            .any(|x| ids.named_in(&x.question) || ids.named_in(&x.answer))
    });
    match hit {
        Some(a) => Ok((VIA_BUTTON, Some(a.seq))),
        None => Err(no_path(
            format!(
                "{}no button answer naming the job ({}) after message {id} was posted (the {} records)",
                if g.via == Some(VIA_BUTTON) {
                    "--via button, but "
                } else {
                    "the approval route is not resolved: "
                },
                ids.list().join(", "),
                names::ASK_ANSWER_EVENT
            ),
            g.ask_fix.to_string(),
        )),
    }
}

/// Whether `w` appears in `hay` with no letter or digit right before or after it.
fn has_token(hay: &str, w: &str) -> bool {
    hay.match_indices(w).any(|(i, _)| {
        let before = hay[..i].chars().next_back();
        let after = hay[i + w.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric())
            && !after.is_some_and(|c| c.is_ascii_alphanumeric())
    })
}

/// exit 6 when the job is closed.
pub(crate) fn require_open(job: &JobRow) -> Res<()> {
    match job.state {
        JobState::Done => Err(Fail::new(
            Code::Closed,
            format!("job {} is done", job.name),
            "start a new lead (use the old branch as the base branch)",
        )
        .with_reason(Reason::JobDone)),
        JobState::Held => Err(Fail::new(
            Code::Closed,
            format!("job {} is held", job.name),
            format!("reopen it with {BIN} reopen {}, then send", job.name),
        )
        .with_reason(Reason::JobHeld)),
        JobState::Starting
        | JobState::Active
        | JobState::AwaitingFinal
        | JobState::Waiting
        | JobState::Closing => Ok(()),
    }
}

/// The check of the roles that may run post answer (the role list and ui's refusal of --approve and --wait-ok, in one
/// place). [`post_answer`] uses it, and `cli` calls the same before it reads the body or git, to keep the order of
/// refusals.
pub fn answerer(ctx: &Ctx, approve: bool, wait_ok: bool) -> Res<&Role> {
    let role = ctx.require_role(
        &[
            crate::context::RoleKind::Banto,
            crate::context::RoleKind::Ui,
        ],
        &format!("{BIN} post answer"),
    )?;
    ctx.refuse_ui_grants(approve, wait_ok)?;
    Ok(role)
}

/// The wait choice of `post answer` (`--wait-ok` or `--no-wait`). The banto's answer to a final must carry one of
/// them. The ledger keeps only `wait_ok`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitChoice {
    /// Neither flag.
    Unset,
    /// `--wait-ok`: the lead may wait once.
    Ok,
    /// `--no-wait`: no permission to wait (stored the same as [`WaitChoice::Unset`]).
    No,
}

impl WaitChoice {
    /// The choice from the two flags. Both at once is exit 5 (reason wait-choice).
    pub fn from_flags(wait_ok: bool, no_wait: bool) -> Res<Self> {
        match (wait_ok, no_wait) {
            (true, true) => Err(Fail::new(
                Code::Guard,
                format!(
                    "--{} and --{} were both given",
                    names::WAIT_OK_FLAG,
                    names::NO_WAIT_FLAG
                ),
                format!(
                    "give only one: --{} (the lead may wait) or --{} (it may not)",
                    names::WAIT_OK_FLAG,
                    names::NO_WAIT_FLAG
                ),
            )
            .with_reason(Reason::WaitChoice)),
            (true, false) => Ok(WaitChoice::Ok),
            (false, true) => Ok(WaitChoice::No),
            (false, false) => Ok(WaitChoice::Unset),
        }
    }

    pub fn wait_ok(self) -> bool {
        self == WaitChoice::Ok
    }
}

/// The tail of a `post answer` line for a message of kind `kind`: ` <--wait-ok|--no-wait>` for a final, else empty.
/// Run as is, `<` and `|` are a syntax error in bash and zsh, so nothing runs until the banto keeps one flag (a bare
/// `--wait-ok|--no-wait` would pipe and post `--wait-ok`).
pub fn wait_choice_hint(kind: MessageKind) -> String {
    match kind {
        MessageKind::Final => format!(" <--{}|--{}>", names::WAIT_OK_FLAG, names::NO_WAIT_FLAG),
        MessageKind::Question
        | MessageKind::Info
        | MessageKind::Request
        | MessageKind::Answer
        | MessageKind::Report
        | MessageKind::Rework
        | MessageKind::Stop => String::new(),
    }
}

/// post answer <ID> of the banto or the UI (ui without --approve or --wait-ok). Returns the result, the warnings for
/// stderr, and the decided route of the approval (None when it is not an approval; a rerun gets the route of the earlier
/// record).
pub fn post_answer(
    conn: &Connection,
    ctx: &Ctx,
    orig_id: i64,
    body: &str,
    choice: Option<&BTreeMap<u32, u32>>,
    grant: Option<&Grant>,
    wait: WaitChoice,
) -> Res<(PostResult, Vec<String>, Option<String>)> {
    let wait_ok = wait.wait_ok();
    let approve = grant.map(|g| g.kinds);
    let role = answerer(ctx, approve.is_some(), wait_ok)?;
    body_check(body)?;
    if body.trim().is_empty() && choice.is_none() && approve.is_none() && !wait_ok {
        return Err(Fail::usage(
            "empty body (and no --choice, --approve or --wait-ok)",
            format!(
                "pass the body on stdin (e.g. echo go ahead | {BIN} post answer {orig_id}; for a final, add --{} or --{})",
                names::WAIT_OK_FLAG,
                names::NO_WAIT_FLAG
            ),
        ));
    }
    let orig = get_message(conn, orig_id)?.ok_or_else(|| {
        Fail::new(
            Code::Unanswerable,
            format!("no message {orig_id}"),
            format!("{BIN} post answer <message-id> (the id at the left of {BIN} inbox)"),
        )
        .with_reason(Reason::NoMessage)
    })?;
    let answerable = orig.kind.needs_answer() || is_declare(conn, orig.id, orig.kind, &orig.body)?;
    if orig.recipient != "banto" || !answerable {
        return Err(Fail::new(
            Code::Unanswerable,
            format!(
                "message {orig_id} is not a question, final or declaration info to the banto ({})",
                orig.kind
            ),
            "you can answer only a question or final to the banto, or a declaration info (\"declare\" in --json)",
        )
        .with_reason(Reason::NotAnswerable));
    }
    if *role == Role::Banto
        && let Some(a) = crate::ask::unread_answer_on(conn, orig_id)?
    {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "the user answered ask {} on message {orig_id}, and you have not read it",
                crate::ask::fmt_id(a.id)
            ),
            format!("read it with {BIN} inbox, then answer"),
        ));
    }
    let approve_s = approve.map(str::to_string);
    let choice_json = choice.map(|c| json!({ "choice": c }).to_string());
    if orig.state == MessageState::Withdrawn {
        return Err(Fail::new(
            Code::Already,
            format!(
                "message {orig_id} is withdrawn ({BIN} withdraw, or the lead read a later request)"
            ),
            format!("to answer again, send {BIN} post request {}", orig.job),
        )
        .with_reason(Reason::Superseded));
    }
    let prev: Option<MessageRow> = conn
        .query_row(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages WHERE kind='answer' AND ref=?1 ORDER BY id LIMIT 1"
            ),
            params![orig_id],
            message_from_row,
        )
        .optional()?;
    if let Some(p) = prev {
        if p.body == body
            && p.approve == approve_s
            && p.decisions == choice_json
            && p.wait_ok == wait_ok
        {
            let job = must_job(conn, &orig.job)?;
            let via = match grant {
                Some(_) => approve_via(conn, p.id)?,
                None => None,
            };
            return Ok((
                PostResult {
                    posted: Posted::Rerun(p.id),
                    kind: MessageKind::Answer,
                    job: job.name,
                    recipient: orig.sender,
                    state: job.state,
                    notes: vec![],
                    next: "nothing to do".into(),
                },
                Vec::new(),
                via,
            ));
        }
        return Err(Fail::new(
            Code::Already,
            format!("message {orig_id} already has answer {}", p.id),
            format!(
                "last result: {}. To add more, send {BIN} post request {}",
                p.id, orig.job
            ),
        )
        .with_reason(Reason::Answered));
    }
    if orig.state == MessageState::Done {
        return Err(Fail::new(
            Code::Already,
            format!("message {orig_id} is already done (no answer)"),
            format!("to add more, send {BIN} post request {}", orig.job),
        )
        .with_reason(Reason::MessageDone));
    }
    // The banto answers a final with a typed wait choice ("wait" in text is not permission). The screen (ui) cannot give
    // --wait-ok, so its answer needs no choice. After the withdrawn, answered and done checks, whose fix comes first.
    if orig.kind == MessageKind::Final && wait == WaitChoice::Unset && ctx.role != Some(Role::Ui) {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "message {orig_id} is a final: say whether the lead may wait (--{} or --{})",
                names::WAIT_OK_FLAG,
                names::NO_WAIT_FLAG
            ),
            format!(
                "add --{w} to let the lead wait for the next request ({BIN} post answer {orig_id} --{w}), or --{n} if not ({BIN} post answer {orig_id} --{n})",
                w = names::WAIT_OK_FLAG,
                n = names::NO_WAIT_FLAG
            ),
        )
        .with_reason(Reason::WaitChoice));
    }
    let pts: Vec<decisions::Decision> = orig
        .decisions
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default();
    // ui does not answer first a decision that needs an approval (the banto could no longer answer it with --approve)
    ctx.refuse_ui_needs_approval(orig_id, orig.kind, &pts)?;
    let job = must_job(conn, &orig.job)?;
    require_open(&job)?;
    if let Some(g) = grant
        && g.via == Some(VIA_DELEGATED)
    {
        let input = g.delegate.ok_or_else(|| {
            Fail::new(
                Code::Internal,
                "no delegation inputs",
                "a bnt bug. Ask the user and answer",
            )
        })?;
        let kinds: Vec<&str> = g.kinds.split(',').collect();
        crate::delegate::check_answer(conn, &job.name, orig_id, &pts, &kinds, input, g.ask_fix)?;
    }
    if let Some(g) = grant
        && g.via != Some(VIA_DELEGATED)
    {
        check_user_grant(conn, &job.name, &orig, &pts, g)?;
    }
    if let Some(c) = choice {
        for (n, k) in c {
            let ok = pts
                .iter()
                .find(|p| p.n == *n)
                .is_some_and(|p| (*k as usize) <= p.options.len());
            if !ok {
                return Err(Fail::new(
                    Code::Guard,
                    format!("--choice {n}={k} does not match the decisions of message {orig_id}"),
                    format!(
                        "check the decisions and option counts with {BIN} show {orig_id} and fix it"
                    ),
                )
                .with_reason(Reason::ChoiceMismatch));
            }
        }
    }
    // ui cannot give --approve, and decisions that need approval were refused above (ui's behavior does not change)
    let warns = if ctx.role == Some(Role::Ui) {
        Vec::new()
    } else {
        check_answer_approvals(orig_id, &pts, choice, approve)?
    };
    // the approval route (after matching the kinds and the options, so that a wrong message form is fixed first)
    let decided = grant
        .map(|g| decide_via(conn, &job.name, &orig, g))
        .transpose()?;
    let now = timefmt::now_ms();
    let actor = role.addr();
    let posted = insert_message(
        conn,
        &NewMessage {
            job: &job.name,
            kind: crate::message::MessageKind::Answer,
            sender: &actor,
            recipient: &orig.sender,
            ref_: Some(orig_id),
            body,
            decisions: choice_json,
            approve,
            wait_ok,
            dedup: false,
            head: None,
        },
        now,
    )?;
    mark_answered(conn, &job.name, &actor, orig_id, now)?;
    // for an answer "falling back to the CLI is fine" to the fixed question about MCP not working, keep the mark
    crate::mcpcheck::note_answer(conn, &job.name, &actor, orig_id, posted.id(), choice, body)?;
    if let (Some(g), Some((via, evidence))) = (grant, decided) {
        let kinds: Vec<&str> = g.kinds.split(',').collect();
        event(
            conn,
            Some(&job.name),
            &actor,
            names::APPROVE_EVENT,
            &json!({
                "op": "approve",
                "message": posted.id(),
                "job": job.name,
                "kinds": kinds,
                "via": via,
                "evidence": evidence,
                "said": g.said,
                "head": g.head,
                "by": g.delegate.map(|d| d.name.as_str()),
            }),
        )?;
    }
    Ok((
        PostResult {
            posted,
            kind: MessageKind::Answer,
            job: job.name,
            recipient: orig.sender,
            state: job.state,
            notes: vec![],
            next: "nothing to do (the lead reads it)".into(),
        },
        warns,
        decided.map(|(v, _)| v.to_string()),
    ))
}

/// The checks of an approval by the user's route (a delegation has its own in [`crate::delegate::check_answer`]), before
/// anything is written (exit 15 when one fails):
/// - every kind of `--approve` is one the question asked for ([`crate::approval::not_asked`])
/// - a merge approval approves the head the question showed (the PR head, or the integration head without a PR): it is
///   refused when that head moved after the question was posted ([`crate::approval::shown_head_moved`])
fn check_user_grant(
    conn: &Connection,
    job: &str,
    orig: &MessageRow,
    pts: &[decisions::Decision],
    g: &Grant,
) -> Res<()> {
    let id = orig.id;
    let kinds: Vec<&str> = g.kinds.split(',').collect();
    let extra = crate::approval::not_asked(pts, &kinds);
    if !extra.is_empty() {
        return Err(Fail::new(
            Code::Unanswerable,
            format!(
                "--approve {} is not asked for by message {id} (not in the \"- Approval:\" or the options' --approve of its decisions). Not posted",
                extra.join(",")
            ),
            format!(
                "give only the kinds the message asks for ({BIN} show {id}); for another kind, have the lead ask for it in a new question"
            ),
        ));
    }
    if kinds.contains(&"merge")
        && let Some(crate::approval::Moved { what, shown, now }) =
            crate::approval::shown_head_moved(
                conn,
                job,
                crate::approval::Question {
                    id,
                    at: orig.created_at,
                },
                g.head,
            )?
    {
        return Err(Fail::new(
            Code::Unanswerable,
            format!(
                "message {id} showed {what} {}, but the {what} is now {}: a merge approval approves the head the message showed. Not posted",
                crate::flow::short(&shown),
                now.as_deref().map_or("unknown", crate::flow::short)
            ),
            format!(
                "have the lead post the final again ({BIN} post request {job}), then answer the new one"
            ),
        ));
    }
    Ok(())
}

/// The route of the approval record (events op `approve`) of answer `message`.
fn approve_via(conn: &Connection, message: i64) -> Res<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT json_extract(data, '$.via') FROM events WHERE ev=?1
               AND json_extract(data, '$.message')=?2 ORDER BY seq DESC LIMIT 1",
            params![names::APPROVE_EVENT, message],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

/// The approval check of the banto's answer.
/// - When the text of a chosen option has `--approve X` (taken by [`decisions::approve_in_options`]) and the answer's
///   --approve lacks X: exit 15, [`Reason::AnswerNeedsApproval`]. The fix is the whole --approve with the missing kinds
///   added. A choice where adding them would put discard together with another cannot be met with --approve, so the fix
///   says to look at --choice again
/// - A kind in the decision's "- Approval:" that no option text of that decision has, missing from --approve: a warning
///   (returned text; the post passes)
pub(crate) fn check_answer_approvals(
    orig_id: i64,
    pts: &[decisions::Decision],
    choice: Option<&BTreeMap<u32, u32>>,
    approve: Option<&str>,
) -> Res<Vec<String>> {
    let given: Vec<&str> = approve.map(|a| a.split(',').collect()).unwrap_or_default();
    let mut missing: Vec<String> = Vec::new();
    let mut whence: Vec<String> = Vec::new();
    for (n, k) in choice.into_iter().flatten() {
        let Some(opt) = pts
            .iter()
            .find(|p| p.n == *n)
            .and_then(|p| p.options.get((*k as usize).checked_sub(1)?))
        else {
            continue;
        };
        // checked at post time; old messages that cannot be read give nothing
        let want = decisions::approve_in_options(*n, opt).unwrap_or_default();
        let lack: Vec<&str> = want
            .iter()
            .map(String::as_str)
            .filter(|x| !given.contains(x))
            .collect();
        if !lack.is_empty() {
            whence.push(format!(
                "decision {n} option {k} says --approve {}",
                lack.join(",")
            ));
            missing.extend(lack.into_iter().map(str::to_string));
        }
    }
    if !missing.is_empty() {
        let full: Vec<&str> = APPROVALS
            .iter()
            .copied()
            .filter(|a| given.contains(a) || missing.iter().any(|m| m == a))
            .collect();
        let msg = format!(
            "the chosen options of message {orig_id} need approval, but the answer's --approve lacks it ({}. Not posted)",
            whence.join(", ")
        );
        let fix = if full.len() > 1 && full.contains(&"discard") {
            format!(
                "the chosen options need discard and other approvals ({}) at once, which is not allowed. Check the options with {BIN} show {orig_id} and choose again for --choice",
                full.join(",")
            )
        } else {
            format!(
                "run it again with --approve {} (when you asked the user with buttons and they pressed it. For an instruction the user wrote on their own, also add --via text --said '<those words>')",
                full.join(",")
            )
        };
        return Err(
            Fail::new(Code::Unanswerable, msg, fix).with_reason(Reason::AnswerNeedsApproval)
        );
    }
    let mut warns = Vec::new();
    for p in pts {
        let in_opts =
            decisions::approve_in_options(p.n, &p.options.join(" / ")).unwrap_or_default();
        let lack: Vec<&str> = p
            .approvals()
            .iter()
            .map(String::as_str)
            .filter(|x| !given.contains(x) && !in_opts.iter().any(|o| o == x))
            .collect();
        if !lack.is_empty() {
            warns.push(format!(
                "Warning: decision {} of message {orig_id} lists {} under \"- Approval:\" but --approve lacks it (posted as an answer without approval)",
                p.n,
                lack.join(",")
            ));
        }
    }
    Ok(warns)
}

/// The banto's post request <job> and post stop <job>.
pub fn post_to_lead(
    conn: &Connection,
    ctx: &Ctx,
    kind: MessageKind,
    target: &str,
    body: &str,
    wait_ok: bool,
) -> Res<PostResult> {
    let role = ctx.require_role(
        &[crate::context::RoleKind::Banto],
        &format!("{BIN} post {kind}"),
    )?;
    body_check(body)?;
    if body.trim().is_empty() {
        return Err(Fail::usage(
            "empty body",
            format!("pass the body on stdin (e.g. echo go ahead | {BIN} post {kind} {target})"),
        ));
    }
    let job = resolve_job(conn, target)?;
    require_open(&job)?;
    let mut notes = Vec::new();
    if job.state == JobState::AwaitingFinal && kind == crate::message::MessageKind::Request {
        let fin: Option<i64> = conn
            .query_row(
                "SELECT id FROM messages WHERE job=?1 AND kind='final' AND superseded=0 AND done_at IS NULL
                 ORDER BY id DESC LIMIT 1",
                params![job.name],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(f) = fin {
            notes.push(format!("final {f} is withdrawn when the lead reads it"));
        }
    }
    if job.state == JobState::Closing {
        notes.push("the job is closing (the lead reads it before closing)".into());
    }
    let actor = role.addr();
    let posted = insert_message(
        conn,
        &NewMessage {
            job: &job.name,
            kind,
            sender: &actor,
            recipient: "lead",
            ref_: None,
            body,
            decisions: None,
            approve: None,
            wait_ok,
            dedup: true,
            head: None,
        },
        timefmt::now_ms(),
    )?;
    Ok(PostResult {
        posted,
        kind,
        job: job.name,
        recipient: "lead".into(),
        state: job.state,
        notes,
        next: "nothing to do (the lead reads it)".into(),
    })
}

/// One message shown in inbox.
#[derive(Debug, Clone)]
pub struct Shown {
    pub message: MessageRow,
    /// the whole text (empty for a bundled info; cli shows it as one line of the bundle list)
    pub text: String,
    /// an info bundled into one line in the banto's inbox instead of shown whole ([`is_bundled_info`])
    pub bundled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct InboxResult {
    pub shown: Vec<Shown>,
    /// how many did not fit and wait for the next time
    pub deferred: i64,
    /// the transitions that happened (for display)
    pub transitions: Vec<String>,
    /// the read mark could not be written
    pub read_unrecorded: bool,
}

/// Cuts to at most `max` bytes on a character boundary.
pub fn cut_at(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut i = max;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    &s[..i]
}

/// One page of show (from 1): (content, page count).
pub fn page_of(s: &str, page: usize) -> (&str, usize) {
    let mut pages = Vec::new();
    let mut rest = s;
    while !rest.is_empty() {
        let p = cut_at(rest, SHOW_PAGE);
        pages.push(p);
        rest = &rest[p.len()..];
    }
    if pages.is_empty() {
        pages.push("");
    }
    let total = pages.len();
    (
        pages.get(page.saturating_sub(1)).copied().unwrap_or(""),
        total,
    )
}

pub fn render_header(m: &MessageRow) -> String {
    let mut h = format!(
        "=== {} {} {} {} {}→{}",
        m.id,
        m.kind,
        m.job,
        timefmt::local_full(m.created_at),
        m.sender,
        m.recipient
    );
    if let Some(r) = m.ref_ {
        h.push_str(&format!(" ref={r}"));
    }
    if let Some(a) = &m.approve {
        h.push_str(&format!(" approve={a}"));
    }
    if m.wait_ok {
        h.push_str(" wait-ok");
    }
    if m.state == MessageState::Withdrawn {
        h.push_str(" (withdrawn)");
    }
    h
}

/// The stored `decisions` of an answer with `--choice` (`{"choice":{"1":2}}`, written by [`post_answer`]).
#[derive(serde::Deserialize)]
struct StoredChoice {
    choice: BTreeMap<u32, u32>,
}

/// One line per chosen decision of an answer (`Chosen 1: <title> -> 2. <option>`), from the decisions of the question
/// it answers, so a lead whose conversation was compacted can read the answer alone. A decision or option number that
/// the question does not have gives no line (`post answer` checks them; this is display only).
fn chosen_lines(conn: &Connection, m: &MessageRow) -> Res<Vec<String>> {
    let (MessageKind::Answer, Some(stored), Some(orig)) = (m.kind, &m.decisions, m.ref_) else {
        return Ok(Vec::new());
    };
    let choice = serde_json::from_str::<StoredChoice>(stored)?.choice;
    let pts: Vec<decisions::Decision> = get_message(conn, orig)?
        .and_then(|q| q.decisions)
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default();
    Ok(choice
        .iter()
        .filter_map(|(n, k)| {
            let p = pts.iter().find(|p| p.n == *n)?;
            let opt = p.options.get((*k as usize).checked_sub(1)?)?;
            Some(format!("Chosen {n}: {} -> {k}. {opt}", p.title))
        })
        .collect())
}

fn render_for_inbox(m: &MessageRow, chosen: &[String]) -> String {
    let mut s = render_header(m);
    s.push('\n');
    if let Some(p) = &m.decisions
        && m.kind == crate::message::MessageKind::Answer
    {
        s.push_str(&format!("Chosen: {p}\n"));
        for l in chosen {
            s.push_str(l);
            s.push('\n');
        }
    }
    let body = cut_at(&m.body, INBOX_ONE_MAX);
    s.push_str(body);
    if !body.ends_with('\n') {
        s.push('\n');
    }
    if body.len() < m.body.len() {
        s.push_str(&format!(
            "… (cut at {1} of {0} bytes. Rest: {BIN} show {2} --page 2)\n",
            m.body.len(),
            body.len(),
            m.id
        ));
    }
    s
}

fn select_unread(conn: &Connection, addr: &str, job: Option<&str>) -> Res<Vec<MessageRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_COLS} FROM messages m WHERE m.recipient=?1 AND {UNREAD_WHERE}
           AND (?2 IS NULL OR m.job=?2) ORDER BY m.id"
    ))?;
    let rows = stmt
        .query_map(params![addr, job], message_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Picks what fits in 20KB (the first message always fits). The banto's bundled info is not shown whole, so it counts
/// only as one line.
fn fit(conn: &Connection, role: &Role, unread: Vec<MessageRow>) -> Res<(Vec<Shown>, i64)> {
    let mut total = 0;
    let mut shown = Vec::new();
    let mut deferred = 0;
    for m in unread {
        let bundled = *role == Role::Banto && is_bundled_info(conn, &m)?;
        let (text, size) = if bundled {
            let n = bundle_line(&m).len();
            (String::new(), n)
        } else {
            let t = render_for_inbox(&m, &chosen_lines(conn, &m)?);
            let n = t.len();
            (t, n)
        };
        if deferred > 0 || (!shown.is_empty() && total + size > INBOX_TOTAL_MAX) {
            deferred += 1;
            continue;
        }
        total += size;
        shown.push(Shown {
            message: m,
            text,
            bundled,
        });
    }
    Ok((shown, deferred))
}

/// The length of the body on one line of the bundle list, in characters.
pub const BUNDLE_LINE_CHARS: usize = 60;

/// One line of the bundle list (ID, job name, the first line of the body).
pub fn bundle_line(m: &MessageRow) -> String {
    let first = m
        .body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let mut head: String = first.chars().take(BUNDLE_LINE_CHARS).collect();
    if first.chars().count() > BUNDLE_LINE_CHARS {
        head.push('…');
    }
    format!("{} {} {head}", m.id, m.job)
}

/// The bundled info to the banto that was read but is not done (by ID): the bundle list of inbox and the target of
/// `bnt done --digest`. Those read by an earlier inbox and not done are included too, so none is missed. Declarations and
/// `--wake` info are not included (a declaration is answered first; an urgent info is read whole and done one by one).
pub fn bundled_open(conn: &Connection) -> Res<Vec<MessageRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_COLS} FROM messages WHERE recipient='banto' AND kind='info'
           AND read_at IS NOT NULL AND done_at IS NULL AND superseded=0 ORDER BY id"
    ))?;
    let rows = stmt
        .query_map([], message_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for m in rows {
        if is_bundled_info(conn, &m)? {
            out.push(m);
        }
    }
    Ok(out)
}

/// `bnt done --digest` (banto): marks every [`bundled_open`] done. Returns the IDs it marked.
pub fn done_bundled(conn: &Connection, ctx: &Ctx) -> Res<Vec<i64>> {
    ctx.require_role(
        &[crate::context::RoleKind::Banto],
        &format!("{BIN} done --digest"),
    )?;
    let addr = Role::Banto.addr();
    let now = timefmt::now_ms();
    let mut out = Vec::new();
    for m in bundled_open(conn)? {
        mark_done(conn, &m, &addr, DoneBy::Digest, now)?;
        out.push(m.id);
    }
    Ok(out)
}

/// The write side of inbox (picks what to show, sets read and done and makes the transitions).
pub fn inbox_claim(conn: &Connection, ctx: &Ctx) -> Res<InboxResult> {
    let role = ctx.require_writer()?.clone();
    let (shown, deferred) = inbox_pick(conn, &role, ctx)?;
    let transitions = inbox_mark(conn, ctx, &shown)?;
    Ok(InboxResult {
        shown,
        deferred,
        transitions,
        read_unrecorded: false,
    })
}

/// Only the display, without writing: for a full disk, and for a lead's wait that marks read only after the bodies were
/// written to stdout ([`inbox_mark`]).
pub fn inbox_peek(conn: &Connection, ctx: &Ctx) -> Res<InboxResult> {
    let role = ctx.role.clone().ok_or_else(|| {
        Fail::context(
            "the role is not resolved",
            format!("check with {BIN} whoami"),
        )
    })?;
    let (shown, deferred) = inbox_pick(conn, &role, ctx)?;
    Ok(InboxResult {
        shown,
        deferred,
        transitions: vec![],
        read_unrecorded: true,
    })
}

/// The unread messages inbox shows to `role` now, and how many wait for the next time.
fn inbox_pick(conn: &Connection, role: &Role, ctx: &Ctx) -> Res<(Vec<Shown>, i64)> {
    let job = if *role == Role::Banto {
        None
    } else {
        Some(ctx.job_name()?.to_string())
    };
    fit(
        conn,
        role,
        select_unread(conn, &role.addr(), job.as_deref())?,
    )
}

/// Marks `shown` read (and done by kind) and makes the transitions of reading them. A message that is no longer unread
/// (another inbox took it, or it was withdrawn) is left as it is.
pub fn inbox_mark(conn: &Connection, ctx: &Ctx, shown: &[Shown]) -> Res<Vec<String>> {
    let role = ctx.require_writer()?.clone();
    let addr = role.addr();
    let now = timefmt::now_ms();
    let mut transitions = Vec::new();
    for s in shown {
        let m = &s.message;
        if !mark_read(conn, m, &addr, now)? {
            continue;
        }
        if role == Role::Lead {
            transitions.extend(lead_read_effects(conn, m, &addr)?);
        }
    }
    Ok(transitions)
}

/// The transitions caused by the lead reading a message.
fn lead_read_effects(conn: &Connection, m: &MessageRow, actor: &str) -> Res<Vec<String>> {
    let mut out = Vec::new();
    let job = must_job(conn, &m.job)?;
    let note: String = m
        .body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(NOTE_CHARS)
        .collect();
    let note = Some(note.as_str());
    let read = match m.kind {
        MessageKind::Request => Read::Request,
        MessageKind::Answer => {
            let to_final = match m.ref_ {
                Some(r) => get_message(conn, r)?
                    .is_some_and(|o| o.kind == crate::message::MessageKind::Final),
                None => false,
            };
            if to_final {
                Read::AnswerToFinal
            } else {
                Read::Answer
            }
        }
        MessageKind::Question
        | MessageKind::Info
        | MessageKind::Final
        | MessageKind::Stop
        | MessageKind::Report
        | MessageKind::Rework => Read::Other,
    };
    match jobstate::next(Some(job.state), JobEvent::Read(read)) {
        Ok(t) => {
            // T4': the final the request answers is withdrawn first
            let finals = if t.rule == Rule::T4Prime {
                let mut stmt = conn.prepare(
                    "SELECT id FROM messages WHERE job=?1 AND kind='final' AND superseded=0 AND done_at IS NULL",
                )?;
                let finals: Vec<i64> = stmt
                    .query_map(params![job.name], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let now = timefmt::now_ms();
                for f in &finals {
                    supersede_final(conn, &job.name, actor, *f, m.id, now)?;
                }
                finals
            } else {
                Vec::new()
            };
            transition_note(conn, &job.name, actor, &t, note)?;
            out.push(match t.rule {
                Rule::T4 => "Read the answer to the final: awaiting final → active".into(),
                Rule::T4Prime => format!(
                    "Read a request: awaiting final → active (final {} withdrawn)",
                    finals
                        .iter()
                        .map(i64::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                Rule::T6 => format!("Read a {}: waiting → active", m.kind),
                // the banto's extra request is taken (the epoch moves on). The workers were stopped during finish, so new
                // ones start
                Rule::T12 => format!(
                    "Read a request: closing → active (start extra work with a new {BIN} worker. When done, run {BIN} finish again)"
                ),
                Rule::T1
                | Rule::T2
                | Rule::T3
                | Rule::T5
                | Rule::T7
                | Rule::T8
                | Rule::T9
                | Rule::T10
                | Rule::T11
                | Rule::T13
                | Rule::T14 => {
                    return Err(Fail::internal(format!("reading a message made {}", t.rule)));
                }
            });
        }
        Err(Refusal::NoRule(_)) => {}
        Err(
            r @ (Refusal::Already(_)
            | Refusal::Closed
            | Refusal::Unread
            | Refusal::NoWaitOk
            | Refusal::Live
            | Refusal::Unfinished
            | Refusal::LiveUnknown
            | Refusal::NoJob),
        ) => return Err(r.bug()),
    }
    // the wait permission is taken only from the typed column (--wait-ok of job and answer; "you may wait" in text is not a
    // permission). It is used up by the next move to waiting (lifecycle::finish_wait)
    if matches!(m.kind, MessageKind::Request | MessageKind::Answer) && m.wait_ok {
        conn.execute("UPDATE jobs SET wait_ok=1 WHERE name=?1", params![job.name])?;
        out.push("Got permission to wait (--wait-ok)".into());
    }
    Ok(out)
}

/// `bnt done <ID>…`. When any one is invalid, nothing is done.
pub fn done(conn: &Connection, ctx: &Ctx, ids: &[i64]) -> Res<Vec<String>> {
    let role = ctx.require_writer()?;
    let addr = role.addr();
    let my_job = if *role == Role::Banto {
        None
    } else {
        Some(ctx.job_name()?)
    };
    let mut rows = Vec::new();
    for id in ids {
        let m = get_message(conn, *id)?.ok_or_else(|| {
            Fail::usage(
                format!("no message {id} (nothing done)"),
                format!("{BIN} done <message-id>… (the id at the left of {BIN} inbox)"),
            )
        })?;
        if m.recipient != addr || my_job.is_some_and(|r| r != m.job) {
            return Err(Fail::usage(
                format!(
                    "message {id} is not addressed to you (it is to {}. Nothing done)",
                    m.recipient
                ),
                format!("pass only ids of messages to you (the left of {BIN} inbox)"),
            ));
        }
        if m.state == MessageState::Unread {
            return Err(Fail::new(
                Code::Guard,
                format!("message {id} is not read yet (nothing done)"),
                format!("read it with {BIN} inbox first"),
            ));
        }
        if m.state == MessageState::Read && is_declare(conn, m.id, m.kind, &m.body)? {
            // an answer cannot be sent to a held job (require_open refuses it: no lead reads it), so it may be closed without an
            // answer
            let answered: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE kind='answer' AND ref=?1)",
                params![m.id],
                |r| r.get(0),
            )?;
            if !answered && !job_held(conn, &m.job)? {
                return Err(Fail::new(
                    Code::Guard,
                    format!("message {id} is a declaration info with no answer yet (nothing done)"),
                    format!(
                        "answer {}, or {}, with {BIN} post answer {id}, then done",
                        names::DECLARE_ANSWERS[0],
                        names::DECLARE_ANSWERS[1]
                    ),
                )
                .with_reason(Reason::DeclareNeedsAnswer));
            }
        }
        rows.push(m);
    }
    let now = timefmt::now_ms();
    let mut out = Vec::new();
    for m in rows {
        if m.state != MessageState::Read {
            out.push(format!("{}: already done", m.id));
            continue;
        }
        mark_done(conn, &m, &addr, DoneBy::Receiver, now)?;
        out.push(format!("{}: done ({})", m.id, m.kind));
    }
    Ok(out)
}

// ---------------------------------------------------------------- transitions of MessageState
// Each function is one transition of the state of a message and the only place that writes it, with its events row.

/// Unread -> read, and done too for the kinds that are done when read ([`MessageKind::done_on_read`]): what inbox and a
/// lead's wait do to the messages they showed. False (nothing written) when the message is no longer unread (another
/// inbox took it, or it was withdrawn).
fn mark_read(conn: &Connection, m: &MessageRow, actor: &str, now: i64) -> Res<bool> {
    let done = m.kind.done_on_read();
    let n = conn.execute(
        &format!(
            "UPDATE messages AS m SET read_at=?1, done_at=CASE WHEN ?2 THEN coalesce(done_at, ?1) ELSE done_at END
             WHERE id=?3 AND {UNREAD_WHERE}"
        ),
        params![now, done, m.id],
    )?;
    if n == 0 {
        return Ok(false);
    }
    event(
        conn,
        Some(&m.job),
        actor,
        "read",
        &json!({"message": m.id, "done": done}),
    )?;
    Ok(true)
}

/// Unread or read -> done, by an answer to it (`bnt post answer`; read too when it was unread).
fn mark_answered(conn: &Connection, job: &str, actor: &str, id: i64, now: i64) -> Res<()> {
    conn.execute(
        "UPDATE messages SET read_at=coalesce(read_at, ?1), done_at=?1 WHERE id=?2",
        params![now, id],
    )?;
    event(
        conn,
        Some(job),
        actor,
        "done",
        &json!({"message": id, "by": "answer"}),
    )?;
    Ok(())
}

/// Who marked a read message done ([`mark_done`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DoneBy {
    /// the receiver with `bnt done <ID>`
    Receiver,
    /// the banto with `bnt done --digest` (a bundled info)
    Digest,
}

/// Read -> done (`bnt done <ID>`, `bnt done --digest`).
fn mark_done(conn: &Connection, m: &MessageRow, actor: &str, by: DoneBy, now: i64) -> Res<()> {
    conn.execute(
        "UPDATE messages SET done_at=?1 WHERE id=?2",
        params![now, m.id],
    )?;
    let data = match by {
        DoneBy::Receiver => json!({"message": m.id}),
        DoneBy::Digest => json!({"message": m.id, "by": "info"}),
    };
    event(conn, Some(&m.job), actor, "done", &data)?;
    Ok(())
}

/// Sets the withdrawn columns: superseded=1, and read_at and done_at become now when missing. read_at is filled too, so
/// that a query that looks only at read_at leaves it out of the unread ones (superseded and the events say it was
/// withdrawn, not read).
fn set_withdrawn(conn: &Connection, id: i64, now: i64) -> Res<()> {
    conn.execute(
        "UPDATE messages SET superseded=1, read_at=coalesce(read_at, ?1), done_at=coalesce(done_at, ?1) WHERE id=?2",
        params![now, id],
    )?;
    Ok(())
}

/// A final that is not done -> withdrawn, because the lead read a request while awaiting the final (T4'). The events row
/// is `done` by `superseded` with the request.
fn supersede_final(
    conn: &Connection,
    job: &str,
    actor: &str,
    id: i64,
    request: i64,
    now: i64,
) -> Res<()> {
    set_withdrawn(conn, id, now)?;
    event(
        conn,
        Some(job),
        actor,
        "done",
        &json!({"message": id, "by": "superseded", "request": request}),
    )?;
    Ok(())
}

/// The events ev of withdrawing a message (`bnt withdraw` and the automatic withdrawal of cleanup).
pub const EV_WITHDRAW: &str = "withdraw";

/// Unread or read -> withdrawn ([`set_withdrawn`]): `bnt withdraw` and the cleanup of a task. Events keep the op, the
/// message, the reason and the role that ran it.
fn withdraw_row(
    conn: &Connection,
    m: &MessageRow,
    actor: &str,
    op: &str,
    reason: Option<&str>,
) -> Res<()> {
    set_withdrawn(conn, m.id, timefmt::now_ms())?;
    event(
        conn,
        Some(&m.job),
        actor,
        EV_WITHDRAW,
        &json!({
            "op": op,
            "message": m.id,
            "kind": m.kind,
            "recipient": m.recipient,
            "reason": reason,
        }),
    )?;
    Ok(())
}

/// Whether it is to a worker or reviewer (`worker:<task>`, `reviewer:<task>`).
fn to_worker(recipient: &str) -> bool {
    recipient.starts_with("worker:") || recipient.starts_with("reviewer:")
}

/// The result of `bnt withdraw <ID> [--reason R]`.
#[derive(Debug)]
pub enum Withdrawn {
    /// withdrawn, with the job transition when it was the job's live final (T14)
    Done(Box<MessageRow>, Option<Transition>),
    /// already withdrawn (nothing done)
    Already,
}

/// `bnt withdraw <ID> [--reason R]` (lead, banto). A lead withdraws messages it (lead) sent in its own job; the banto
/// withdraws messages it (banto) sent and unread messages to workers and reviewers of any job. Already withdrawn does
/// nothing (exit 0); a done message is exit 7, except an answer that approves (the lead's `bnt done` does not end an
/// approval).
pub fn withdraw(conn: &Connection, ctx: &Ctx, id: i64, reason: Option<&str>) -> Res<Withdrawn> {
    let role = ctx.require_role(
        &[
            crate::context::RoleKind::Banto,
            crate::context::RoleKind::Lead,
        ],
        &format!("{BIN} withdraw"),
    )?;
    let addr = role.addr();
    let m = get_message(conn, id)?.ok_or_else(|| {
        Fail::new(
            Code::Unanswerable,
            format!("no message {id} (nothing done)"),
            format!(
                "{BIN} withdraw <message-id> (the id at the left of the message in {BIN} show <job>)"
            ),
        )
        .with_reason(Reason::NoMessage)
    })?;
    let allowed = match role {
        Role::Banto => {
            m.sender == addr || (to_worker(&m.recipient) && m.state == MessageState::Unread)
        }
        _ => m.sender == addr && ctx.job.as_deref() == Some(m.job.as_str()),
    };
    if !allowed {
        let who = if *role == Role::Banto {
            "messages you sent, or unread messages to a worker or reviewer"
        } else {
            "messages you sent in your own job"
        };
        return Err(Fail::new(
            Code::Unanswerable,
            format!(
                "message {id} cannot be withdrawn ({}→{}, job {}. Nothing done)",
                m.sender, m.recipient, m.job
            ),
            format!("you can withdraw only {who}"),
        )
        .with_reason(Reason::NotAnswerable));
    }
    if m.state == MessageState::Withdrawn {
        return Ok(Withdrawn::Already);
    }
    // an approval passes until it is withdrawn, also after the lead closed the answer that carries it
    let approves = m.kind == MessageKind::Answer
        && !crate::approval::kinds(m.approve.as_deref().unwrap_or_default()).is_empty();
    if m.state == MessageState::Done && !approves {
        return Err(Fail::new(
            Code::Already,
            format!("message {id} is already closed ({}. Nothing done)", m.kind),
            "only message that is not closed can be withdrawn (nothing to do)",
        )
        .with_reason(Reason::MessageDone));
    }
    let t = if is_live_final(conn, &m)? {
        let job = must_job(conn, &m.job)?;
        match jobstate::next(Some(job.state), JobEvent::WithdrawFinal) {
            Ok(t) => Some(t),
            Err(Refusal::NoRule(_)) => None,
            Err(
                r @ (Refusal::Already(_)
                | Refusal::Closed
                | Refusal::Unread
                | Refusal::NoWaitOk
                | Refusal::Live
                | Refusal::Unfinished
                | Refusal::LiveUnknown
                | Refusal::NoJob),
            ) => return Err(r.bug()),
        }
    } else {
        None
    };
    withdraw_row(conn, &m, &addr, "withdraw", reason)?;
    if let Some(t) = &t {
        transition_note(conn, &m.job, &addr, t, None)?;
    }
    let m = get_message(conn, id)?.unwrap_or(m);
    Ok(Withdrawn::Done(Box::new(m), t))
}

/// Whether `m` is its job's live final: a final that is not done or withdrawn, with no newer such final in the job (an
/// older one is left from before a reopen).
fn is_live_final(conn: &Connection, m: &MessageRow) -> Res<bool> {
    if m.kind != MessageKind::Final || m.state.closed() {
        return Ok(false);
    }
    let newer: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE job=?1 AND kind='final' AND superseded=0 AND done_at IS NULL AND id>?2)",
        params![m.job, m.id],
        |r| r.get(0),
    )?;
    Ok(!newer)
}

/// Withdraws the unread messages to the workers and reviewers of a cleaned up (removed) task. Returns the withdrawn
/// message IDs.
pub fn withdraw_for_removed_task(
    conn: &Connection,
    job: &str,
    task: &str,
    actor: &str,
) -> Res<Vec<i64>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_COLS} FROM messages m WHERE m.job=?1 AND m.recipient IN (?2, ?3)
           AND {UNREAD_WHERE} ORDER BY m.id"
    ))?;
    let rows = stmt
        .query_map(
            params![job, format!("worker:{task}"), format!("reviewer:{task}")],
            message_from_row,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut ids = Vec::new();
    for m in rows {
        withdraw_row(conn, &m, actor, "cleanup", Some("task cleaned up"))?;
        ids.push(m.id);
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_respects_char_boundary() {
        let s = "あいう"; // 9 bytes
        assert_eq!(cut_at(s, 4), "あ");
        assert_eq!(cut_at(s, 9), s);
    }

    #[test]
    fn pages() {
        let s = "a".repeat(SHOW_PAGE * 2 + 1);
        assert_eq!(page_of(&s, 1).1, 3);
        assert_eq!(page_of(&s, 3).0, "a");
        assert_eq!(page_of("", 1), ("", 1));
    }

    #[test]
    fn choice_parse() {
        let c = parse_choice("1=2,2=1").unwrap();
        assert_eq!(c.get(&1), Some(&2));
        assert!(parse_choice("1=2,1=3").is_err());
        assert!(parse_choice("x").is_err());
        assert!(parse_choice("0=1").is_err());
    }
}
