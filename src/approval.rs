//! The banto's approvals of a job, read in one place: the always-ask gate of the pre-tool hook, `bnt merge`, `pr
//! create`, `cleanup --discard`, `automerge enable`, `bnt sync`, `bnt next` and the gate of `bnt self install` (on its
//! copy of the ledger) all call [`approval`].
//!
//! An approval is an answer with the kind in its `approve` column (`bnt post answer <ID> --approve <kind>[,…]`, written
//! by `message::post_answer`) that is not withdrawn (`superseded=0`: `bnt withdraw`, cleanup, a later message replacing
//! it). The newest one counts.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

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
    /// Passed by the user's buttons: the last head pushed by `bnt pr create` up to the time of the approval (None when
    /// the PR was created after it)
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
        Ok(Head::Pushed(self.pushed(conn, job)?))
    }

    /// The last head pushed by `bnt pr create` up to the time of this approval, whether or not it was delegated.
    pub fn pushed(&self, conn: &Connection, job: &str) -> Res<Option<String>> {
        let data: Option<String> = conn
            .query_row(
                "SELECT e.data FROM events e, messages m WHERE m.id=?3 AND e.job=?1 AND e.ev=?2 AND e.at<=m.created_at
                 ORDER BY e.seq DESC LIMIT 1",
                params![job, EV_PR, self.id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(data.and_then(|d| {
            let v: Value = serde_json::from_str(&d).ok()?;
            Some(v.get("head")?.as_str()?.to_string())
        }))
    }

    /// Whether `automerge enable` refused this approval because the head had changed (events `automerge` op=refuse
    /// why=head-changed). A refused approval does not move the job to the approved phase (the final is asked again).
    pub fn refused(&self, conn: &Connection, job: &str) -> Res<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev=?2 AND json_extract(data, '$.op')='refuse'
               AND json_extract(data, '$.why')='head-changed' AND json_extract(data, '$.approve')=?3)",
            params![job, EV_AUTOMERGE, self.id],
            |r| r.get::<_, i64>(0),
        )? != 0)
    }
}

/// The integration head an approval was given at: the head the approve event of answer `ap` kept
/// (`message::post_answer` writes it for every route; None for an answer without that event or without a head).
pub fn given_at(conn: &Connection, job: &str, ap: i64) -> Res<Option<String>> {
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
