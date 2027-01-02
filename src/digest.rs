//! The digest: what went in and what was chosen without asking the user, once a day. The banto gets it with the user's
//! first message of a local day (UserPromptSubmit), and `bnt digest` shows the last one again.
//!
//! - A digest is one events row ([`names::DIGEST_EVENT`], [`Digest`]) with its items, so its numbers and letters stay. The
//!   first look of a day with nothing to list writes a row without items, and nothing is said
//! - Two hooks at once: the look and the row are one write transaction, so only one of them makes the digest. The time that
//!   decides is taken in it, after the lock: one taken before is older than a row that the other hook wrote meanwhile
//! - The hook writes [`names::DIGEST_TOLD_EVENT`] after it printed. A digest without it (the hook was stopped in between)
//!   counts as never made after [`TELL_MS`]: the next message of the user gets its items again, in a new digest
//! - A merge without an approval is one whose merge step names a go row ([`mergeask::note_go`]) with no approval of the user in it

use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::context::Role;
use crate::ctx::{no_args, open_ctx};
use crate::env::Env;
use crate::error::Res;
use crate::ext::gh::PrState;
use crate::flow::{self, EV_AUTOMERGE, EV_MERGE};
use crate::ground;
use crate::hint;
use crate::ledger::Ledger;
use crate::mergeask::{self, EV_GO};
use crate::message::{self, QuestionWhy};
use crate::names::{self, BIN, NEXT_MARK};
use crate::queue;
use crate::records;
use crate::timefmt;

/// The most changes, and the most choices, that the banto gets by itself; `bnt digest` shows all.
const SHOWN: usize = 10;
/// How long the hook that made a digest may take to print it: longer than the timeout of the hook (10 seconds in
/// `share/plugin/hooks/hooks.json`), so it does not run any more after that.
const TELL_MS: i64 = 30_000;
/// How long [`told`] waits for the ledger: the agent waits for the end of the hook.
const TOLD_WAIT: Duration = Duration::from_secs(1);
/// How far back the first digest of a ledger looks for choices and questions (an older ledger has many, told long ago).
const FIRST_MS: i64 = 7 * 86_400_000;

/// Where a digest starts: after this events row and this message. `at` is None for the first one.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct From {
    seq: i64,
    message: i64,
    at: Option<i64>,
}

/// A change that was merged without an approval.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Change {
    job: String,
    project: String,
    title: String,
    /// the URL of the PR, or where it went in without one
    place: String,
}

/// A choice that a job made for the user (a decided info).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Choice {
    message: i64,
    job: String,
    title: String,
}

/// The data of a [`names::DIGEST_EVENT`] row.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Digest {
    from: From,
    /// where the next digest starts
    next: From,
    changes: Vec<Change>,
    choices: Vec<Choice>,
    /// questions and finals that went to the user, and those of them with `--why start`
    asked: i64,
    asked_start: i64,
}

impl Digest {
    fn empty(&self) -> bool {
        self.changes.is_empty() && self.choices.is_empty()
    }

    /// The lines, with at most `max` changes and `max` choices.
    fn lines(&self, max: usize) -> Vec<String> {
        let since = self
            .from
            .at
            .map(|t| format!(" since {}", timefmt::local_minute(t)))
            .unwrap_or_default();
        let changes = self.changes.iter().enumerate().map(|(i, c)| {
            format!(
                "{}. {}: {} (job {}) {}",
                i + 1,
                c.project,
                c.title,
                c.job,
                c.place
            )
        });
        let choices = self.choices.iter().enumerate().map(|(i, c)| {
            format!(
                "{}. {} (message {}, job {})",
                letters(i),
                c.title,
                c.message,
                c.job
            )
        });
        let mut out = Vec::new();
        for (head, items) in [
            (
                "Merged without asking the user",
                changes.collect::<Vec<_>>(),
            ),
            ("Chosen for the user", choices.collect()),
        ] {
            if items.is_empty() {
                continue;
            }
            out.push(format!("{head}{since}: {}", items.len()));
            let more = items.len().saturating_sub(max);
            out.extend(items.into_iter().take(max));
            if more > 0 {
                out.push(format!("… and {more} more: {BIN} digest"));
            }
        }
        out.push(format!(
            "Questions and finals that went to the user{since}: {} (--why start: {})",
            self.asked, self.asked_start
        ));
        out
    }
}

/// The letters of item `i` (from 0): A to Z, then AA, AB, …
fn letters(i: usize) -> String {
    let last = char::from(b'A' + u8::try_from(i % 26).unwrap_or_default());
    match i / 26 {
        0 => last.to_string(),
        n => format!("{}{last}", letters(n - 1)),
    }
}

/// A digest row: its seq, its time and its data.
type Row = (i64, i64, Digest);

/// The newest digest row that `is` accepts.
fn newest(conn: &Connection, is: impl Fn(&Row) -> Res<bool>) -> Res<Option<Row>> {
    let mut st = conn.prepare(
        "SELECT seq, at, data FROM events WHERE job IS NULL AND ev=?1 ORDER BY seq DESC",
    )?;
    let mut rows = st.query(params![names::DIGEST_EVENT])?;
    while let Some(r) = rows.next()? {
        // a row that this version cannot read is no digest
        let Ok(d) = serde_json::from_str(&r.get::<_, String>(2)?) else {
            continue;
        };
        let row = (r.get(0)?, r.get(1)?, d);
        if is(&row)? {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

/// Whether nothing is left to print of a digest: it was printed, or it has no items.
fn settled(conn: &Connection, (seq, _, d): &Row) -> Res<bool> {
    Ok(d.empty()
        || conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE job IS NULL AND ev=?1 AND json_extract(data, '$.digest')=?2)",
            params![names::DIGEST_TOLD_EVENT, seq],
            |r| r.get(0),
        )?)
}

/// Where the digest that is due now starts. None when today's look was done, or another hook may be printing.
fn due(conn: &Connection, now: i64) -> Res<Option<From>> {
    if let Some(last) = newest(conn, |_| Ok(true))?
        && !settled(conn, &last)?
        && (0..TELL_MS).contains(&(now - last.1))
    {
        return Ok(None);
    }
    Ok(match newest(conn, |r| settled(conn, r))? {
        Some((_, at, _)) if timefmt::local_day(at) == timefmt::local_day(now) => None,
        Some((_, _, d)) => Some(d.next),
        // every go row is new to a ledger without a digest, so all merges count
        None => Some(From {
            seq: 0,
            message: conn.query_row(
                "SELECT ifnull(max(id), 0) FROM messages WHERE created_at<?1",
                params![now - FIRST_MS],
                |r| r.get(0),
            )?,
            at: None,
        }),
    })
}

/// The events of a merge step after `from`, that is, the changes that are known to be merged since then.
fn changes(conn: &Connection, from: &From) -> Res<Vec<Change>> {
    let rows = conn
        .prepare("SELECT seq, job, ev, data FROM events WHERE seq>?1 AND ev IN (?2, ?3) AND job IS NOT NULL ORDER BY seq")?
        .query_map(params![from.seq, EV_AUTOMERGE, EV_MERGE], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<Vec<(i64, String, String, String)>>>()?;
    let mut out = Vec::new();
    for (seq, job, ev, data) in rows {
        let Ok(d) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        let place = if ev == EV_MERGE {
            if d["to_base"] != true || !base_unasked(conn, &job, seq, &d)? {
                continue;
            }
            let commit = d["merge"].as_str().or(d["head"].as_str());
            format!(
                "no PR, merged into {} at {}",
                d["base"].as_str().unwrap_or("the base"),
                commit.map_or("?", flow::short)
            )
        } else {
            let Some(pr) = d["pr"].as_u64() else { continue };
            if !crate::approval::merged_op(&d)
                || !pr_unasked(conn, &pr_events(conn, &job, seq, pr)?)?
            {
                continue;
            }
            let url = records::must_job_full(conn, &job)?.pr_url;
            // the job may have made another PR since
            match url.as_deref().and_then(|u| u.rsplit_once("/pull/")) {
                Some((repo, _)) => format!("{repo}/pull/{pr}"),
                None => format!("PR #{pr}"),
            }
        };
        let r = records::must_job_full(conn, &job)?;
        out.push(Change {
            title: queue::job_title(conn, &job, &r.theme)?,
            project: r.project,
            job,
            place,
        });
    }
    Ok(out)
}

/// The events of PR `pr` of the job before the event `seq`, newest first.
fn pr_events(conn: &Connection, job: &str, seq: i64, pr: u64) -> Res<Vec<Value>> {
    let pr = i64::try_from(pr).unwrap_or(i64::MAX);
    let mut st = conn.prepare(
        "SELECT data FROM events WHERE job=?1 AND ev=?2 AND seq<?3 AND json_extract(data, '$.pr')=?4 ORDER BY seq DESC",
    )?;
    st.query_map(params![job, EV_AUTOMERGE, seq, pr], |r| {
        r.get::<_, String>(0)
    })?
    .map(|d| Ok(serde_json::from_str::<Value>(&d?).unwrap_or_default()))
    .collect()
}

/// The PRs of the job that the digest would list if GitHub merged them, and whose end the ledger does not know: no merge,
/// and not seen closed after the step that last turned the merge on (`heldpr` reads them once the job is done).
pub fn unasked_open(conn: &Connection, job: &str) -> Res<Vec<u64>> {
    let prs = conn
        .prepare(
            "SELECT DISTINCT json_extract(data, '$.pr') FROM events
              WHERE job=?1 AND ev=?2 AND json_extract(data, '$.pr') IS NOT NULL",
        )?
        .query_map(params![job, EV_AUTOMERGE], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for pr in prs.into_iter().filter_map(|n| u64::try_from(n).ok()) {
        let events = pr_events(conn, job, i64::MAX, pr)?;
        let closed = events
            .iter()
            .find(|d| matches!(d["op"].as_str(), Some("enable" | "carry" | "stale")))
            .is_some_and(|d| d["op"] == "stale" && d["state"] == PrState::Closed.as_str());
        if !closed && pr_unasked(conn, &events)? {
            out.push(pr);
        }
    }
    Ok(out)
}

/// Whether a PR with the events `before` its merge (newest first) went in without an approval: the step that last turned
/// its auto-merge (or the serial path) on names a go row, or was stopped too late by `bnt go off`, and nothing turned it
/// off after that. False when one of the events has the merge already (the serial path writes one, and `bnt next` another).
fn pr_unasked(conn: &Connection, before: &[Value]) -> Res<bool> {
    if before.iter().any(crate::approval::merged_op) {
        return Ok(false);
    }
    let step = before.iter().find(|d| match d["op"].as_str() {
        Some("enable" | "carry" | "disable" | ground::OP_ENABLING | ground::OP_NOT_ENABLED) => true,
        // only a refusal that turned it off
        Some("refuse") => d["disabled"] == true,
        _ => false,
    });
    let Some(step) = step else {
        return Ok(false);
    };
    // a step that died before its record: the intent says what it rested on
    if step["op"] == ground::OP_ENABLING {
        return Ok(step["approve"].is_null() && step[mergeask::GO_BY_USER].is_null());
    }
    match step["go"].as_i64() {
        Some(go) => unasked(conn, go),
        // no go: an approval carries it, or bnt go off stopped it and GitHub had merged already
        None => Ok(!step[mergeask::STEP_STOPPED].is_null()),
    }
}

/// The same for a merge into the base without a PR (`d`, the data of the event `seq`). When the command was stopped
/// between the merge and its event, the event of the next run (`already`) names no go: the go row of its head counts.
fn base_unasked(conn: &Connection, job: &str, seq: i64, d: &Value) -> Res<bool> {
    let head = d["head"].as_str();
    let known: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE job=?1 AND ev=?2 AND seq<?3
           AND json_extract(data, '$.to_base')=1 AND json_extract(data, '$.head')=?4)",
        params![job, EV_MERGE, seq, head],
        |r| r.get(0),
    )?;
    if known || base_approved(conn, job, d)? {
        return Ok(false);
    }
    let go = match d["go"].as_i64() {
        None if d["already"] == true => conn
            .query_row(
                "SELECT seq FROM events WHERE job=?1 AND ev=?2 AND seq<?3 AND json_extract(data, '$.head')=?4
                 ORDER BY seq DESC LIMIT 1",
                params![job, EV_GO, seq, head],
                |r| r.get(0),
            )
            .optional()?,
        go => go,
    };
    go.map_or(Ok(false), |go| unasked(conn, go))
}

/// Whether the user approved the merge into the base `d` at its head though nobody had to ask (its go row does not say so:
/// this merge step does not rest on such an approval).
fn base_approved(conn: &Connection, job: &str, d: &Value) -> Res<bool> {
    let (Some(ap), Some(head)) = (d["approve"].as_i64(), d["head"].as_str()) else {
        return Ok(false);
    };
    Ok(crate::delegate::delegated_head(conn, job, ap)?.is_none()
        && crate::approval::approved_int(conn, job, ap)?
            .is_some_and(|at| crate::ext::git::same_sha(&at, head)))
}

/// Whether the go row `seq` has no approval of the user.
fn unasked(conn: &Connection, seq: i64) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT json_extract(data, ?2) IS NULL FROM events WHERE seq=?1",
        params![seq, format!("$.{}", mergeask::GO_BY_USER)],
        |r| r.get(0),
    )?)
}

/// The decided infos after `from` (`bnt post info --decided`) that are not withdrawn.
fn choices(conn: &Connection, from: &From) -> Res<Vec<Choice>> {
    let ids = conn
        .prepare(
            "SELECT m.id FROM messages m WHERE m.id>?1 AND m.recipient=?2 AND m.kind='info' AND m.superseded=0
               AND EXISTS(SELECT 1 FROM events e WHERE e.job=m.job AND e.ev=?3 AND json_extract(e.data, '$.message')=m.id)
             ORDER BY m.id",
        )?
        .query_map(
            params![from.message, Role::Banto.addr(), names::DECIDED_INFO_EVENT],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut out = Vec::new();
    for id in ids {
        let Some(m) = message::get_message(conn, id)? else {
            continue;
        };
        let title = hint::decided_title(conn, &m)?.unwrap_or_default();
        out.push(Choice {
            message: id,
            title: records::first_line(&title, TITLE_CHARS),
            job: m.job,
        });
    }
    Ok(out)
}

/// The most characters of the title of a choice.
const TITLE_CHARS: usize = 120;

/// The questions and finals after `from` that went to the user, and how many of them had `--why start`. One that the banto
/// settles (`--why banto`), one that a delegation answered and a withdrawn one did not.
fn asked(conn: &Connection, from: &From) -> Res<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT count(*), count(CASE WHEN why=?6 THEN 1 END) FROM (
           SELECT (SELECT json_extract(e.data, '$.why') FROM events e WHERE e.job=m.job AND e.ev=?3
                     AND json_extract(e.data, '$.message')=m.id) AS why
           FROM messages m WHERE m.id>?1 AND m.recipient=?2 AND m.kind IN ('question', 'final') AND m.superseded=0
             AND NOT EXISTS(SELECT 1 FROM events e JOIN messages a ON a.id=json_extract(e.data, '$.message')
                   WHERE e.job=m.job AND e.ev=?4 AND json_extract(e.data, '$.via')='delegated' AND a.ref=m.id))
         WHERE why IS NOT ?5",
        params![
            from.message,
            Role::Banto.addr(),
            names::QUESTION_WHY_EVENT,
            names::APPROVE_EVENT,
            QuestionWhy::Banto.as_str(),
            QuestionWhy::Start.as_str()
        ],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Everything after `from`. Without items, the next digest starts at the same place, so that its counts cover this time
/// too (the first look of a ledger sets the place).
fn collect(conn: &Connection, from: From, now: i64) -> Res<Digest> {
    let (asked, asked_start) = asked(conn, &from)?;
    let mut d = Digest {
        changes: changes(conn, &from)?,
        choices: choices(conn, &from)?,
        next: from.clone(),
        from,
        asked,
        asked_start,
    };
    if !d.empty() || d.from.at.is_none() {
        let max = |sql: &str| conn.query_row(sql, [], |r| r.get(0));
        d.next = From {
            seq: max("SELECT ifnull(max(seq), 0) FROM events")?,
            message: max("SELECT ifnull(max(id), 0) FROM messages")?,
            at: Some(now),
        };
    }
    Ok(d)
}

/// Writes the row of the digest that is due and returns its seq and data. None when none is due or nothing is to list.
fn make(l: &mut Ledger, clock: impl Fn() -> i64) -> Res<Option<(i64, Digest)>> {
    // only spares most messages the write lock; the look in the write transaction decides
    if l.read(|tx| due(tx, clock()))?.is_none() {
        return Ok(None);
    }
    l.write_quiet(|tx| {
        let now = clock();
        let Some(from) = due(tx, now)? else {
            return Ok(None);
        };
        let d = collect(tx, from, now)?;
        let actor = format!("hook:{}", names::HOOK_USER_PROMPT);
        let seq = message::event(tx, None, &actor, names::DIGEST_EVENT, &json!(d))?;
        Ok((!d.empty()).then_some((seq, d)))
    })
}

/// The user talks to the banto: the digest that is due, as its seq (for [`told`]) and the text for the banto. None when
/// none is due or nothing is to list.
pub fn at_prompt(env: &Env, deadline: Instant) -> Res<Option<(i64, String)>> {
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(None);
    };
    l.wait_until(deadline)?;
    Ok(make(&mut l, timefmt::now_ms)?.map(|(seq, d)| {
        let mut lines = vec!["The digest of today (what was done without asking the user):".to_string()];
        lines.extend(d.lines(SHOWN));
        lines.push(format!(
            "Tell the user this in the user's language, with your answer to their message, and keep the numbers and letters. {BIN} digest shows it again. \
             To undo or change an item (\"undo 2\", \"change A\") is a new job"
        ));
        (seq, lines.join("\n"))
    }))
}

/// The digest `seq` was printed.
pub fn told(env: &Env, seq: i64) -> Res<()> {
    let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
        return Ok(());
    };
    l.wait_until(Instant::now() + TOLD_WAIT)?;
    l.write_quiet(|tx| {
        let actor = format!("hook:{}", names::HOOK_USER_PROMPT);
        message::event(
            tx,
            None,
            &actor,
            names::DIGEST_TOLD_EVENT,
            &json!({"digest": seq}),
        )?;
        Ok(())
    })
}

/// `bnt digest` (read-only): the last digest again, whole.
pub fn cmd_digest(rest: &[String], env: &Env) -> Res<()> {
    no_args(rest, &format!("{BIN} digest"))?;
    let (mut l, _) = open_ctx(env)?;
    match l.read(|tx| newest(tx, |(_, _, d)| Ok(!d.empty())))? {
        None => println!("No digest yet (nothing was merged or chosen without asking)"),
        Some((_, at, d)) => {
            println!("Digest of {}", timefmt::local_minute(at));
            for line in d.lines(usize::MAX) {
                println!("{line}");
            }
        }
    }
    println!("{NEXT_MARK}nothing to do (to undo or change an item is a new job)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::testdir::TestDir;

    /// Another hook makes the digest right after this one read the clock, whenever the ledger lets it: one digest
    #[test]
    fn a_hook_that_waited_for_the_other_makes_no_second_digest() {
        let dir = TestDir::new("digest");
        let mut l = Ledger::open(&dir).unwrap();
        l.write_quiet(|tx| {
            tx.execute(
                "INSERT INTO jobs(name, short, theme, project, kind, model, state, created_at)
                 VALUES ('j', 'j', 'j', 'p', 'scratch', 'm', 'active', 0)",
                [],
            )?;
            tx.execute(
                "INSERT INTO messages(job, kind, sender, recipient, body, created_at)
                 VALUES ('j', 'info', 'lead', 'banto', 'Use tabs', ?1)",
                [timefmt::now_ms()],
            )?;
            let id = tx.last_insert_rowid();
            message::event(
                tx,
                Some("j"),
                "lead",
                names::DECIDED_INFO_EVENT,
                &json!({"message": id}),
            )
        })
        .unwrap();

        let other = RefCell::new(Ledger::open(&dir).unwrap());
        other.borrow_mut().wait_until(Instant::now()).unwrap();
        let by_other = Cell::new(0);
        let mine = make(&mut l, || {
            let now = timefmt::now_ms();
            while timefmt::now_ms() <= now {
                std::hint::spin_loop();
            }
            // an error is the lock that this hook holds
            if let Ok(Some(_)) = make(&mut other.borrow_mut(), timefmt::now_ms) {
                by_other.set(by_other.get() + 1);
            }
            now
        })
        .unwrap();
        assert_eq!((by_other.get(), mine.is_some()), (1, false));
    }

    #[test]
    fn letters_go_on_after_z() {
        let got: Vec<String> = [0, 25, 26, 53, 701, 702].map(letters).to_vec();
        assert_eq!(got, ["A", "Z", "AA", "BB", "ZZ", "AAA"]);
    }
}
