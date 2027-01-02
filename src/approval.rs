//! The banto's approvals of a job, read in one place: the always-ask gate of the pre-tool hook, `bnt merge`, `pr
//! create`, `cleanup --discard`, `automerge enable`, `bnt sync`, `bnt next` and the gate of `bnt self install` (on its
//! copy of the ledger) all call [`approval`].
//!
//! An approval is an answer with the kind in its `approve` column (`bnt post answer <ID> --approve <kind>[,…]`, written
//! by `message::post_answer`) that is not withdrawn (`superseded=0`: `bnt withdraw`, cleanup, a later message replacing
//! it). The newest one counts.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::decisions::{Decision, approve_in_options};
use crate::error::Res;
use crate::flow::{EV_AUTOMERGE, EV_PR};

/// The SQL of [`approval`]: the newest answer of job `?1` that is not withdrawn and has kind `?2` among the
/// comma-separated kinds of its `approve` column (id, approve).
pub const APPROVAL_SQL: &str =
    "SELECT id, approve FROM messages WHERE job=?1 AND kind='answer' AND superseded=0
       AND instr(',' || approve || ',', ',' || ?2 || ',') > 0 ORDER BY id DESC LIMIT 1";

/// One approval: the answer (message `id`) and every kind it approves (one answer can approve several, for example
/// `merge,install`).
///
/// An approval is not used up: it lets the same kind of operation through any number of times until it is withdrawn
/// (an intent: docs/decisions/20261126-stage-20b0-fixes.md, 4). A merge approval is also bound to the head that was
/// approved ([`Approval::head`]): auto-merge at another head is refused (events `automerge` op=refuse
/// why=head-changed, [`Approval::refused`]) unless the change carries the approval, and then the final is asked again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub id: i64,
    pub kinds: Vec<String>,
}

/// The kinds of an `approve` column (comma-separated; empty for none).
pub fn kinds(approve: &str) -> Vec<String> {
    approve
        .split(',')
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .collect()
}

/// The job's approval of `kind` ([`APPROVAL_SQL`]), or None.
pub fn approval(conn: &Connection, job: &str, kind: &str) -> Res<Option<Approval>> {
    Ok(conn
        .query_row(APPROVAL_SQL, params![job, kind], |r| {
            Ok(Approval {
                id: r.get(0)?,
                kinds: kinds(&r.get::<_, String>(1)?),
            })
        })
        .optional()?)
}

/// The head a merge approval is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    /// Passed by delegation (`--via delegated`): the head kept in the approval's events (None when none was kept)
    Delegated(Option<String>),
    /// Passed by the user: the last head pushed by `bnt pr create` up to the time of the approval, or the integration
    /// head of its question when that showed no PR (None when the PR was created after the approval and the question kept
    /// no head)
    Pushed(Option<String>),
}

impl Head {
    pub fn sha(&self) -> Option<&str> {
        match self {
            Head::Delegated(h) | Head::Pushed(h) => h.as_deref(),
        }
    }

    pub fn delegated(&self) -> bool {
        match self {
            Head::Delegated(_) => true,
            Head::Pushed(_) => false,
        }
    }
}

impl Approval {
    /// The head this approval is bound to ([`Head`]).
    pub fn head(&self, conn: &Connection, job: &str) -> Res<Head> {
        if let Some(d) = crate::delegate::delegated_head(conn, job, self.id)? {
            return Ok(Head::Delegated(d.head().map(str::to_string)));
        }
        if let Some(q) = question_of(conn, self.id)?
            && pushed_by(conn, job, q.at)?.is_none()
            && let Some(asked) = asked_head(conn, job, q.id)?
        {
            return Ok(Head::Pushed(Some(asked)));
        }
        Ok(Head::Pushed(self.pushed(conn, job)?))
    }

    /// The last head pushed by `bnt pr create` up to the time of this approval, whether or not it was delegated.
    pub fn pushed(&self, conn: &Connection, job: &str) -> Res<Option<String>> {
        let at: i64 = conn.query_row(
            "SELECT created_at FROM messages WHERE id=?1",
            params![self.id],
            |r| r.get(0),
        )?;
        pushed_by(conn, job, at)
    }

    /// Whether `automerge enable` refused this approval because the head had changed, or because it is delegated and the
    /// change hits an exception or the user is asked about everything (events `automerge` op=refuse why=head-changed,
    /// [`crate::mergeask::WHY`] or [`crate::askall::WHY`]). A refused
    /// approval does not move the job to the approved phase (the final is asked again).
    pub fn refused(&self, conn: &Connection, job: &str) -> Res<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev=?2 AND json_extract(data, '$.op')='refuse'
               AND json_extract(data, '$.why') IN ('head-changed', 'exception', 'ask-all') AND json_extract(data, '$.approve')=?3)",
            params![job, EV_AUTOMERGE, self.id],
            |r| r.get::<_, i64>(0),
        )? != 0)
    }
}

/// Whether the ledger knows that PR `pr` was merged ([`note_merged`], or the merge of the serial path).
pub fn known_merged(conn: &Connection, job: &str, pr: u64) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev=?2 AND json_extract(data, '$.op') IN (?3, 'merge')
           AND json_extract(data, '$.pr')=?4)",
        params![job, EV_AUTOMERGE, OP_MERGED, i64::try_from(pr).ok()],
        |r| r.get(0),
    )?)
}

/// The last head pushed by `bnt pr create` or `bnt sync` (events `pr`) at or before time `at` (ms), or None.
pub fn pushed_by(conn: &Connection, job: &str, at: i64) -> Res<Option<String>> {
    let data: Option<String> = conn
        .query_row(
            "SELECT data FROM events WHERE job=?1 AND ev=?2 AND at<=?3 ORDER BY seq DESC LIMIT 1",
            params![job, EV_PR, at],
            |r| r.get(0),
        )
        .optional()?;
    Ok(data.and_then(|d| {
        let v: Value = serde_json::from_str(&d).ok()?;
        Some(v.get("head")?.as_str()?.to_string())
    }))
}

/// A question or final: its message ID and when it was posted (ms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Question {
    pub id: i64,
    pub at: i64,
}

/// The message that answer `ap` answers, or None.
fn question_of(conn: &Connection, ap: i64) -> Res<Option<Question>> {
    Ok(conn
        .query_row(
            "SELECT q.id, q.created_at FROM messages a JOIN messages q ON q.id=a.ref WHERE a.id=?1",
            params![ap],
            |r| {
                Ok(Question {
                    id: r.get(0)?,
                    at: r.get(1)?,
                })
            },
        )
        .optional()?)
}

/// The integration head when message `question` was posted, which its post event keeps (None for a question of an older
/// bnt, and for a job without an integration branch).
fn asked_head(conn: &Connection, job: &str, question: i64) -> Res<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT json_extract(data, '$.head') FROM events WHERE job=?1 AND ev=?2
               AND json_extract(data, '$.message')=?3 LIMIT 1",
            params![job, crate::message::POST_EVENT, question],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

/// The head a question was about, which is another one now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    /// which head it is, for the text of the refusal
    pub what: &'static str,
    pub shown: String,
    /// None when it cannot be read
    pub now: Option<String>,
}

/// A merge approval by the user's route approves what the question showed: the PR head, which is the head of the last pr
/// event when the question was posted, or the integration head then when there was no PR. When that head moved after the
/// question (`int_now` is the integration head now), the answer is refused and the lead asks again. None when it did not
/// move or the question kept no head.
pub fn shown_head_moved(
    conn: &Connection,
    job: &str,
    question: Question,
    int_now: Option<&str>,
) -> Res<Option<Moved>> {
    let (what, shown, now) = match pushed_by(conn, job, question.at)? {
        Some(shown) => ("PR head", shown, pushed_by(conn, job, i64::MAX)?),
        None => match asked_head(conn, job, question.id)? {
            Some(asked) => ("integration head", asked, int_now.map(str::to_string)),
            None => return Ok(None),
        },
    };
    Ok((now.as_deref() != Some(shown.as_str())).then_some(Moved { what, shown, now }))
}

/// The kinds of `kinds` that the question did not ask for: in none of its decisions' "- Approval:" kinds and none of
/// the `--approve X` in their options. An answer approves only kinds its question asked for, by every route
/// (`message::post_answer` and `delegate::check_answer` both refuse the rest).
pub fn not_asked<'a>(pts: &[Decision], kinds: &[&'a str]) -> Vec<&'a str> {
    let asked: Vec<String> = pts
        .iter()
        .flat_map(|p| {
            let in_opts = approve_in_options(p.n, &p.options.join(" / ")).unwrap_or_default();
            p.approvals().iter().cloned().chain(in_opts)
        })
        .collect();
    kinds
        .iter()
        .copied()
        .filter(|k| !asked.iter().any(|a| a == k))
        .collect()
}

/// The op of the events `automerge` that keeps the merge commit of a PR GitHub merged ([`note_merged`]).
const OP_MERGED: &str = "merged";

/// Whether the data of an event `automerge` says that its PR was merged (the same ops as [`known_merged`]).
pub fn merged_op(data: &Value) -> bool {
    matches!(data["op"].as_str(), Some(OP_MERGED | "merge"))
}

/// Keeps in the ledger the commit GitHub made on the base when it merged PR `pr` (`merge`; with a merge commit, a squash
/// or a rebase alike) and the PR head it merged (`head`), once per merge commit. `bnt next` writes it where it reads the
/// merged PR, so that [`merged_head`] is the commit `bnt next` gives to `bnt self install --sha`.
pub fn note_merged(
    conn: &Connection,
    job: &str,
    pr: u64,
    merge: &str,
    head: Option<&str>,
) -> Res<()> {
    let known: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev=?2 AND json_extract(data, '$.op')=?3
           AND json_extract(data, '$.merge')=?4)",
        params![job, EV_AUTOMERGE, OP_MERGED, merge],
        |r| r.get(0),
    )?;
    if !known {
        crate::message::event(
            conn,
            Some(job),
            "lead",
            EV_AUTOMERGE,
            &serde_json::json!({"op": OP_MERGED, "pr": pr, "merge": merge, "head": head}),
        )?;
    }
    Ok(())
}

/// The commit the job merged, as the ledger knows it: the merge commit of the PR GitHub merged ([`note_merged`]), else
/// the integration head `bnt merge --to-base` put in ([`crate::flow::base_merged`]), else None (not merged; the head
/// auto-merge was turned on at is not merged yet). The gate of `bnt self install --sha` installs only this commit or a
/// commit on the base that contains it.
pub fn merged_head(conn: &Connection, job: &str) -> Res<Option<String>> {
    let merge: Option<String> = conn
        .query_row(
            "SELECT json_extract(data, '$.merge') FROM events WHERE job=?1 AND ev=?2
               AND json_extract(data, '$.op')=?3 AND json_extract(data, '$.merge') IS NOT NULL
             ORDER BY seq DESC LIMIT 1",
            params![job, EV_AUTOMERGE, OP_MERGED],
            |r| r.get(0),
        )
        .optional()?;
    if merge.is_some() {
        return Ok(merge);
    }
    Ok(crate::flow::base_merged(conn, job)?.map(|(_, head)| head))
}

/// The integration head that answer `ap` approves: the one its question kept. For a delegated approval, and when the
/// question kept none, the one the answer was given at ([`given_at`]).
pub fn approved_int(conn: &Connection, job: &str, ap: i64) -> Res<Option<String>> {
    if crate::delegate::delegated_head(conn, job, ap)?.is_none()
        && let Some(q) = question_of(conn, ap)?
        && let Some(asked) = asked_head(conn, job, q.id)?
    {
        return Ok(Some(asked));
    }
    given_at(conn, job, ap)
}

/// The integration head an approval was given at: the head the approve event of answer `ap` kept
/// (`message::post_answer` writes it for every route; None for an answer without that event or without a head).
fn given_at(conn: &Connection, job: &str, ap: i64) -> Res<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT json_extract(data, '$.head') FROM events WHERE job=?1 AND ev=?2
               AND json_extract(data, '$.message')=?3 ORDER BY seq DESC LIMIT 1",
            params![job, crate::names::APPROVE_EVENT, ap],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

/// The newer merge approval of the job when there is one: an install approval (message `install`) counts only when no
/// merge approval is newer (the same answer with `--approve merge,install` has the same ID and counts). `bnt next` and
/// the gate of `bnt self install` both use it.
pub fn merge_after(conn: &Connection, job: &str, install: i64) -> Res<Option<i64>> {
    Ok(approval(conn, job, "merge")?
        .map(|m| m.id)
        .filter(|m| *m > install))
}
