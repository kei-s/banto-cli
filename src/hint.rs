//! What the banto needs to tell the user in one line.
//!
//! The banto's inbox and show print one [`names::USER_HINT_LABEL`] line under an info or final to the banto. It is built
//! only from the ledger (pr_url of jobs, automerge in events) and the production releases/history, and a missing value is
//! not guessed. The banto (an agent) writes the words; this only gives the facts.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::error::Res;
use crate::flow;
use crate::message::{self, MessageKind, MessageRow};
use crate::names::{self, BIN};

/// Whether a message gets the line: an info or final to the banto (not a question, request, report, …).
fn wants_hint(m: &MessageRow) -> bool {
    m.recipient == "banto" && matches!(m.kind, MessageKind::Info | MessageKind::Final)
}

/// The title of a decided info (None when empty): its first line when it is a decided info
/// ([`message::has_decided_mark`]).
pub fn decided_title(conn: &Connection, m: &MessageRow) -> Res<Option<String>> {
    if !message::has_decided_mark(conn, m.id, m.kind, &m.body)? {
        return Ok(None);
    }
    let Some(first) = m.body.lines().map(str::trim).find(|l| !l.is_empty()) else {
        return Ok(None);
    };
    let rest = message::strip_decided_body_mark(first)
        .unwrap_or(first)
        .trim();
    Ok((!rest.is_empty()).then(|| rest.to_string()))
}

/// One install ok line of releases/history (the format of `bnt self install`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct InstallOk {
    /// The installed version.
    pub ver: String,
    /// The version before (None for `-` or empty).
    pub prev: Option<String>,
    /// The installed SHA.
    pub sha: String,
}

/// The last install ok line of history installed with the approval of `job`: the line whose 8th column (the job name
/// when bnt self install checked the approval, `-` otherwise) is the whole name.
fn install_of_job(history: &str, job: &str) -> Option<InstallOk> {
    let mut last = None;
    for line in history.lines() {
        if line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 8 || f[1] != "install" || f[4] != "ok" || f[7] != job {
            continue;
        }
        last = Some(InstallOk {
            ver: f[2].to_string(),
            prev: Some(f[3].to_string()).filter(|p| !p.is_empty() && p != "-"),
            sha: f[5].to_string(),
        });
    }
    last
}

/// The installed version (just the version when it is the head of the SHA, else with the head of the SHA added) and the
/// version before.
fn install_words(i: &InstallOk) -> String {
    let mut s = if i.sha.is_empty() || i.sha == "-" || i.sha.starts_with(&i.ver) {
        i.ver.clone()
    } else {
        format!("{} ({})", i.ver, flow::short(&i.sha))
    };
    if let Some(p) = &i.prev {
        s.push_str(&format!(", previous {p}"));
    }
    s
}

/// The last record of a job's approval carried over (automerge events with carried: a sync that merged again, and
/// automerge enable).
fn last_carry(conn: &Connection, job: &str) -> Res<Option<String>> {
    let mut stmt =
        conn.prepare("SELECT data FROM events WHERE job=?1 AND ev=?2 ORDER BY seq DESC")?;
    let rows = stmt
        .query_map(params![job, flow::EV_AUTOMERGE], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for d in rows {
        let Ok(v) = serde_json::from_str::<Value>(&d) else {
            continue;
        };
        let c = &v["carried"];
        if !c.is_object() {
            continue;
        }
        let from = c["from"].as_str().unwrap_or("?");
        let to = c["to"].as_str().unwrap_or("?");
        if c["how"].as_str() == Some("diff") {
            let changed = c["changed"].as_u64().unwrap_or(0);
            return Ok(Some(format!(
                "{} → {} (PR changed lines match, {changed} lines)",
                flow::short(from),
                flow::short(to),
            )));
        }
        let steps = c["steps"].as_array().map_or(0, Vec::len);
        let commits = c["commits"].as_u64().unwrap_or(0);
        return Ok(Some(format!(
            "{} → {} ({BIN} sync merge-ins: {steps}, base commits: {commits})",
            flow::short(from),
            flow::short(to),
        )));
    }
    Ok(None)
}

/// The line (None unless [`wants_hint`]). `home` is the HOME whose production releases/history is read (without it, the
/// versions are left out).
pub fn user_hint(conn: &Connection, home: Option<&Path>, m: &MessageRow) -> Res<Option<String>> {
    if !wants_hint(m) {
        return Ok(None);
    }
    let mut parts = vec![format!("job {}", m.job)];
    if let Some(t) = decided_title(conn, m)? {
        parts.push(format!("title {t}"));
    }
    let pr: Option<String> = conn
        .query_row(
            "SELECT pr_url FROM jobs WHERE name=?1",
            params![m.job],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    match pr.filter(|u| !u.is_empty()) {
        Some(u) => parts.push(format!("PR {u}")),
        None => parts.push("no PR".into()),
    }
    let history = home.and_then(|h| {
        std::fs::read_to_string(h.join(names::RELEASES_REL).join(names::RELEASES_HISTORY)).ok()
    });
    if let Some(i) = history.as_deref().and_then(|t| install_of_job(t, &m.job)) {
        parts.push(format!("installed {}", install_words(&i)));
    }
    if let Some(c) = last_carry(conn, &m.job)? {
        parts.push(format!("approval carried over {c}"));
    }
    Ok(Some(format!(
        "{} {}",
        names::USER_HINT_LABEL,
        parts.join("; ")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "# heading\n\
        t1\tinstall\taaa1111\t-\tok\taaa1111ff\tapproved 3\tr-a\n\
        t2\tinstall\tbbb2222\taaa1111\tng-build\tbbb2222ff\tapproved 4\tr-a\n\
        t3\tinstall\tccc3333\taaa1111\tok\tccc3333ff\tapproved 5\tr-ab\n\
        t4\tinstall\tddd4444\tccc3333\tok\tddd4444ff\tno ledger\t-\n";

    #[test]
    fn install_of_job_matches_whole_name_and_ok_only() {
        let i = install_of_job(H, "r-a").unwrap();
        assert_eq!(i.ver, "aaa1111");
        assert_eq!(i.prev, None);
        assert_eq!(install_words(&i), "aaa1111");
        let i = install_of_job(H, "r-ab").unwrap();
        assert_eq!(install_words(&i), "ccc3333, previous aaa1111");
        assert_eq!(install_of_job(H, "r"), None);
    }

    #[test]
    fn install_of_job_reads_the_job_column_only() {
        // a row without the job column is not read, even when its note names the job
        let h = "t1\tinstall\taaa1111\t-\tok\taaa1111ff\tledger ok, approved 3 (job r-old)\n\
            t2\tinstall\tbbb2222\taaa1111\tok\tbbb2222ff\tapproved 4 (job r-other)\tr-new\n";
        assert_eq!(install_of_job(h, "r-old"), None);
        assert_eq!(install_of_job(h, "r-other"), None);
        assert_eq!(install_of_job(h, "r-new").unwrap().ver, "bbb2222");
    }
}
