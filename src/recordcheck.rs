//! Checks of the project records (pitfalls.md, memory.md) and of ops.md for kind external.
//!
//! - Forgotten records: around finish (closing with success or failure) and the final of next, a record older than the
//!   job's start, or missing, gets one warning line each
//! - ops.md: a successful cleanup of kind external checks that the workspace's ops.md has a line with the job name
//! - Related lines: the start phase of next picks out the lines that hold the keys taken from the job's messages and
//!   its declaration
//!
//! All of them only read (no file is made). `records::ProjectRecords` is used as it is.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

use crate::error::Res;
use crate::launch;
use crate::lifecycle::Outcome;
use crate::names;
use crate::records::{self, JobFull, ProjectRecords};
use crate::timefmt;

pub const LINES_PER_FILE: usize = 8;

/// Keys shorter than this are not used: short words such as `src`, `.rs` or `bnt` match too many lines.
pub const KEY_MIN_CHARS: usize = 4;

/// How many keys the keys line shows (the keys themselves are not cut).
const KEYS_SHOWN: usize = 12;

const LINE_CHARS: usize = 240;

/// The start of the job: the time of the transition to starting (events), else jobs.created_at.
pub fn started_at(conn: &Connection, r: &JobFull) -> Res<i64> {
    let at: Option<i64> = conn.query_row(
        "SELECT min(at) FROM events WHERE job=?1 AND ev='transition' AND json_extract(data, '$.to')='starting'",
        params![r.name],
        |x| x.get(0),
    )?;
    Ok(at.unwrap_or(r.created_at))
}

/// finish and next warn only when the job closes with success or failure (not abort; finish does not call it on wait).
pub fn result_checks_records(result: Outcome) -> bool {
    matches!(result, Outcome::Success | Outcome::Failure)
}

/// One line per project record not updated during the job (the path, "not updated in this job", the fix). Empty when
/// the project is none.
pub fn stale_lines(conn: &Connection, root: &Path, r: &JobFull) -> Res<Vec<String>> {
    let Some(p) = ProjectRecords::of(root, &r.project) else {
        return Ok(Vec::new());
    };
    let start = started_at(conn, r)?;
    let mut out = Vec::new();
    for (path, fix) in [
        (
            &p.pitfalls,
            format!(
                "add one line per failure that can happen again: {}",
                names::PITFALL_LINE_FORM
            ),
        ),
        (&p.memory, "add one line per decision".to_string()),
    ] {
        let tail = format!(
            "(fix: {fix}; no duplicates, create the file if missing, leave it as is if there is nothing to add)"
        );
        match crate::sys::mtime_ms(path) {
            None => out.push(format!(
                "Note: {} is missing (not updated in this job) {tail}",
                path.display()
            )),
            Some(m) if m < start => out.push(format!(
                "Note: {} is not updated in this job (last update: {}, job start: {}) {tail}",
                path.display(),
                timefmt::local_full(m),
                timefmt::local_full(start)
            )),
            Some(_) => {}
        }
    }
    Ok(out)
}

/// The ops.md of a kind external job (`jobs/<job>/ops.md` in the workspace).
pub fn ops_path(root: &Path, job: &str) -> PathBuf {
    launch::job_dir(root, job).join(names::JOB_OPS_FILE)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpsCheck {
    Ok,
    Missing,
    NoLine,
}

pub fn ops_check(root: &Path, job: &str) -> OpsCheck {
    match std::fs::read(ops_path(root, job)) {
        Err(_) => OpsCheck::Missing,
        Ok(b) if String::from_utf8_lossy(&b).lines().any(|l| l.contains(job)) => OpsCheck::Ok,
        Ok(_) => OpsCheck::NoLine,
    }
}

pub fn ops_why(root: &Path, job: &str, c: &OpsCheck) -> String {
    let p = ops_path(root, job);
    match c {
        OpsCheck::Ok => String::new(),
        OpsCheck::Missing => format!("{} is missing", p.display()),
        OpsCheck::NoLine => format!("{} has no line with the job name {job}", p.display()),
    }
}

pub fn ops_fix(root: &Path, job: &str) -> String {
    format!(
        "write one line to {} per external operation you ran (time, operation, how to undo, result): `- <YYYY-MM-DD HH:MM> {job} <operation> {}`",
        ops_path(root, job).display(),
        names::OPS_LINE_FORM
    )
}

/// The characters of a path-like word (ASCII letters, digits and `_.-/~`).
fn path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '/' | '~')
}

/// Holds `/`, or ends with an extension (`.` and 1 to 8 letters or digits with at least one letter).
fn looks_like_path(w: &str) -> bool {
    if w.contains('/') {
        return true;
    }
    match w.rsplit_once('.') {
        Some((stem, ext)) => {
            !stem.is_empty()
                && (1..=8).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
                && ext.chars().any(|c| c.is_ascii_alphabetic())
        }
        None => false,
    }
}

/// Decides the keys, deterministically (in the order written, without duplicates):
/// 1. words in backquotes in the bodies (closed within one line; code blocks are not used)
/// 2. path-like words in the bodies (runs of ASCII `[A-Za-z0-9_.-/~]` that hold `/` or an extension) and their last part
///    (the file name)
/// 3. the parts of the declared paths without glob characters (`*?[]{}`), without a leading or trailing `/`
///
/// Keys shorter than [`KEY_MIN_CHARS`] are not used.
pub fn keys(bodies: &[String], paths: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |k: &str| {
        let k = k.trim();
        if k.chars().count() >= KEY_MIN_CHARS && !out.iter().any(|x| x == k) {
            out.push(k.to_string());
        }
    };
    for body in bodies {
        for (i, seg) in body.split('`').enumerate() {
            if i % 2 == 1 && !seg.contains('\n') {
                push(seg);
            }
        }
        for w in body.split(|c: char| !path_char(c)) {
            let w = w.trim_matches(['.', '-', '/']);
            if looks_like_path(w) {
                push(w);
                if let Some(base) = w.rsplit('/').next().filter(|b| *b != w) {
                    push(base);
                }
            }
        }
    }
    for p in paths {
        for part in p.split(['*', '?', '[', ']', '{', '}']) {
            push(part.trim_matches('/'));
        }
    }
    out
}

/// The bodies of the job's request messages (oldest first).
fn request_bodies(conn: &Connection, job: &str) -> Res<Vec<String>> {
    let mut st =
        conn.prepare("SELECT body FROM messages WHERE job=?1 AND kind='request' ORDER BY id")?;
    let rows = st
        .query_map(params![job], |x| x.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The related lines of one file (heading, lines, how many are left). `text` is the whole file.
pub fn hit_lines(name: &str, path: &Path, text: &str, keys: &[String]) -> Vec<String> {
    let hits: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter(|l| keys.iter().any(|k| l.contains(k.as_str())))
        .collect();
    if hits.is_empty() {
        return vec![format!("{name}: no hits (full text: {})", path.display())];
    }
    let mut out = vec![format!(
        "{name}: {} related lines (full text: {}):",
        hits.len(),
        path.display()
    )];
    for l in hits.iter().take(LINES_PER_FILE) {
        let cut: String = l.chars().take(LINE_CHARS).collect();
        out.push(format!("  {cut}"));
    }
    if hits.len() > LINES_PER_FILE {
        out.push(format!(
            "  {} more lines (full text: {})",
            hits.len() - LINES_PER_FILE,
            path.display()
        ));
    }
    out
}

/// The related lines of the start phase. Empty when the project is none or neither file exists (then only the path lines
/// are shown, as before).
pub fn relevant_lines(conn: &Connection, root: &Path, r: &JobFull) -> Res<Vec<String>> {
    let Some(p) = ProjectRecords::of(root, &r.project) else {
        return Ok(Vec::new());
    };
    let files: Vec<(&str, &PathBuf, String)> = [
        (names::PROJECT_PITFALLS, &p.pitfalls),
        (names::PROJECT_MEMORY, &p.memory),
    ]
    .into_iter()
    .filter_map(|(n, path)| {
        let b = std::fs::read(path).ok()?;
        Some((n, path, String::from_utf8_lossy(&b).into_owned()))
    })
    .collect();
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let paths = records::get_declare(conn, &r.name)?
        .map(|d| d.paths)
        .unwrap_or_default();
    let keys = keys(&request_bodies(conn, &r.name)?, &paths);
    let mut out = vec![if keys.is_empty() {
        format!(
            "Keys for related lines: none (words in backquotes and path-like words in the job text, and declared paths, of {KEY_MIN_CHARS} characters or more)"
        )
    } else {
        let mut shown = keys
            .iter()
            .take(KEYS_SHOWN)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if keys.len() > KEYS_SHOWN {
            shown.push_str(&format!(", {} more", keys.len() - KEYS_SHOWN));
        }
        format!(
            "Keys for related lines: {shown} (lines with a key; sum up related pitfalls in the brief NOTES)"
        )
    }];
    for (name, path, text) in &files {
        out.extend(hit_lines(name, path, text, &keys));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn keys_from_backticks_paths_and_declare() {
        let k = keys(
            &s(&[
                "`deliver.rs` を直す。src/flow.rsを見る。`ab` と e.g. と https://example.com/x\n```\ncode\n```",
            ]),
            &s(&["docs/probes/**", "tests/*.rs", "src"]),
        );
        assert_eq!(
            k,
            s(&[
                "deliver.rs",
                "src/flow.rs",
                "flow.rs",
                "example.com/x",
                "docs/probes",
                "tests"
            ])
        );
    }

    #[test]
    fn hit_lines_limit_and_none() {
        let p = Path::new("/x/pitfalls.md");
        let text: String = (0..LINES_PER_FILE + 2)
            .map(|i| format!("- {i} deliver.rs\n"))
            .collect();
        let out = hit_lines("pitfalls.md", p, &text, &s(&["deliver.rs"]));
        assert_eq!(out.len(), 1 + LINES_PER_FILE + 1, "{out:?}");
        assert!(out.last().unwrap().contains("2 more lines"), "{out:?}");
        let out = hit_lines("pitfalls.md", p, "- 無関係\n", &s(&["deliver.rs"]));
        assert_eq!(
            out,
            s(&["pitfalls.md: no hits (full text: /x/pitfalls.md)"])
        );
    }

    #[test]
    fn result_words() {
        assert!(result_checks_records(Outcome::Success));
        assert!(result_checks_records(Outcome::Failure));
        assert!(!result_checks_records(Outcome::Abort));
    }
}
