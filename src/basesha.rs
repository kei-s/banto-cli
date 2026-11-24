//! The SHA of `origin/<base>` when an attempt starts (events op=[`OP_BASE`]), and how far it moved since.
//!
//! `bnt worker` (a restart too) and `bnt post rework` (the same worker's next attempt) fetch `origin/<base>` at that time
//! and write it in one events row. Before final-ready of `bnt next` and before `bnt cleanup` of scratch, the lines show
//! how far `origin/<base>` moved from the oldest recorded attempt (commit count and changed files). They are shown only;
//! nothing stops. When the fetch fails or there is no origin, the SHA is null (unknown) and the caller does not fail.

use std::path::PathBuf;

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::error::Res;
use crate::ext::git::{git, is_git};
use crate::message;
use crate::records::{Declare, JobFull};
use crate::sync::REMOTE;
use crate::timefmt;

pub const OP_BASE: &str = "base";
/// Changed files shown by name, at most (the rest only as a count).
pub const DIFF_FILES: usize = 10;
const SHORT: usize = 7;

/// Where the attempt started (`via` of the event).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// `bnt worker` (the first start or a restart)
    Worker,
    /// `bnt post rework` (the same worker's next attempt)
    Rework,
}

impl Via {
    fn word(self) -> &'static str {
        match self {
            Via::Worker => "worker",
            Via::Rework => "rework",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Target {
    pub repo: PathBuf,
    pub base: String,
}

impl Target {
    /// `origin/<base>`
    pub fn upstream(&self) -> String {
        format!("{REMOTE}/{}", self.base)
    }
}

/// The job's repo (git of kind repo or machine) or the declared repo (a git that scratch and others declared with
/// `--repo`). The base is the job's base, then the declared base, then the default. None without a git repo.
pub fn target(r: &JobFull, d: Option<&Declare>) -> Option<Target> {
    let git_dir = |p: &str| Some(PathBuf::from(p)).filter(|p| is_git(p));
    let repo = r
        .repo
        .as_deref()
        .and_then(git_dir)
        .or_else(|| d.and_then(|d| d.repo.as_deref()).and_then(git_dir))?;
    let base = r
        .base
        .clone()
        .or_else(|| d.and_then(|d| d.base_branch.clone()))
        .unwrap_or_else(|| crate::limits::BASE_DEFAULT.to_string());
    Some(Target { repo, base })
}

/// Updates only the remote-tracking ref with `git fetch origin <base>` (the local base and the work tree do not move) and
/// reads the SHA of `origin/<base>`. Err with the reason when the fetch fails or it cannot be read.
pub fn read_upstream(t: &Target) -> Result<String, String> {
    let upstream = t.upstream();
    let refspec = format!("+refs/heads/{}:refs/remotes/{upstream}", t.base);
    match git(&t.repo, &["fetch", "-q", REMOTE, &refspec]) {
        Ok(f) if f.ok() => {}
        Ok(f) => return Err(format!("git fetch failed: {}", f.why().trim())),
        Err(e) => return Err(format!("git fetch failed: {}", e.msg.trim())),
    }
    match git(
        &t.repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/remotes/{upstream}^{{commit}}"),
        ],
    ) {
        Ok(o) if o.ok() => Ok(o.stdout.trim().to_string()),
        _ => Err(format!("cannot read {upstream} after the fetch")),
    }
}

/// What goes into the recorded row (the fetch is done outside the ledger transaction).
#[derive(Debug, Clone)]
pub struct Reading {
    pub base: Option<String>,
    pub sha: Option<String>,
    pub why: Option<String>,
}

/// Reads `origin/<base>` of the job (sha is None, with the reason, without a git repo or when the fetch fails).
pub fn reading(r: &JobFull, d: Option<&Declare>) -> Reading {
    match target(r, d) {
        None => Reading {
            base: r.base.clone(),
            sha: None,
            why: Some("no git repo".into()),
        },
        Some(t) => match read_upstream(&t) {
            Ok(sha) => Reading {
                base: Some(t.base),
                sha: Some(sha),
                why: None,
            },
            Err(why) => Reading {
                base: Some(t.base),
                sha: None,
                why: Some(why),
            },
        },
    }
}

impl Reading {
    pub fn line(&self) -> String {
        let up = format!(
            "{REMOTE}/{}",
            self.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT)
        );
        match (&self.sha, &self.why) {
            (Some(s), _) => format!("Recorded {up} as the start of this attempt: {}", short(s)),
            (None, why) => format!(
                "Recorded {up} at the start of this attempt as unknown ({})",
                why.as_deref().unwrap_or("cannot read")
            ),
        }
    }
}

/// Writes one events row (op=base). task and via tie it to the attempt: the terminal name for worker, the message ID for
/// rework.
pub fn record(
    conn: &Connection,
    job: &str,
    task: &str,
    via: Via,
    term: Option<&str>,
    message_id: Option<i64>,
    r: &Reading,
) -> Res<()> {
    let mut data =
        json!({"op": OP_BASE, "task": task, "via": via.word(), "base": r.base, "sha": r.sha});
    if let Some(t) = term {
        data["term"] = Value::String(t.into());
    }
    if let Some(id) = message_id {
        data["message"] = json!(id);
    }
    if let Some(w) = &r.why {
        data["why"] = Value::String(w.clone());
    }
    message::event(conn, Some(job), "lead", "note", &data)?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Mark {
    pub at: i64,
    pub task: String,
    pub sha: Option<String>,
    pub why: Option<String>,
}

/// The op=base rows of the job (only the task when given), oldest first.
pub fn marks(conn: &Connection, job: &str, task: Option<&str>) -> Res<Vec<Mark>> {
    let mut st = conn.prepare(
        "SELECT at, json_extract(data, '$.task'), json_extract(data, '$.sha'), json_extract(data, '$.why')
         FROM events WHERE job=?1 AND ev='note' AND json_extract(data, '$.op')=?2
           AND (?3 IS NULL OR json_extract(data, '$.task')=?3)
         ORDER BY seq",
    )?;
    let rows = st
        .query_map(params![job, OP_BASE, task], |r| {
            Ok(Mark {
                at: r.get(0)?,
                task: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                sha: r.get(2)?,
                why: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn short(s: &str) -> &str {
    s.get(..SHORT).unwrap_or(s)
}

fn head(t: Option<&Target>) -> String {
    match t {
        Some(t) => format!("{} progress", t.upstream()),
        None => format!("{REMOTE} progress"),
    }
}

/// The lines of how far `origin/<base>` moved from the oldest attempt's SHA (shown only; a git failure becomes a line).
pub fn drift_lines(t: Option<&Target>, marks: &[Mark]) -> Vec<String> {
    let h = head(t);
    if marks.is_empty() {
        return vec![format!("{h}: no record (task started before this version)")];
    }
    let Some(t) = t else {
        return vec![format!("{h}: not compared (the job has no git repo)")];
    };
    let Some(old) = marks.iter().find(|m| m.sha.is_some()) else {
        let why = marks
            .iter()
            .rev()
            .find_map(|m| m.why.clone())
            .unwrap_or_else(|| "cannot read".into());
        return vec![format!(
            "{h}: unknown (could not read it when the attempt started: {why})"
        )];
    };
    let sha = old.sha.as_deref().unwrap_or_default();
    let from = format!(
        "the oldest attempt (task {} at {}, {})",
        old.task,
        timefmt::local_minute(old.at),
        short(sha)
    );
    let now = match read_upstream(t) {
        Ok(s) => s,
        Err(why) => {
            return vec![format!(
                "{h}: cannot read the current {} ({why})",
                t.upstream()
            )];
        }
    };
    if now == sha {
        return vec![format!("{h}: no new commits since {from}")];
    }
    let repo = &t.repo;
    let ok = |args: &[&str]| git(repo, args).ok().filter(|o| o.ok());
    if ok(&["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_none() {
        return vec![format!(
            "{h}: the SHA of {from} is not in the repo (now {}; history may have been rewritten)",
            short(&now)
        )];
    }
    let n = ok(&["rev-list", "--count", &format!("{sha}..{now}")])
        .map_or_else(|| "?".into(), |o| o.stdout.trim().to_string());
    let rewritten = ok(&["merge-base", "--is-ancestor", sha, &now]).is_none();
    let files: Vec<String> = ok(&["diff", "--name-only", sha, &now])
        .map(|o| o.stdout.lines().map(str::to_string).collect())
        .unwrap_or_default();
    let mut lines = vec![format!(
        "{h}: {n} commits since {from} (now {}{})",
        short(&now),
        if rewritten {
            "; the recorded SHA is not in the current history"
        } else {
            ""
        }
    )];
    if files.is_empty() {
        lines.push("Changed files: none".into());
    } else {
        let shown = files
            .iter()
            .take(DIFF_FILES)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let rest = files.len().saturating_sub(DIFF_FILES);
        lines.push(format!(
            "Changed files ({}): {shown}{}",
            files.len(),
            if rest > 0 {
                format!(" (and {rest} more)")
            } else {
                String::new()
            }
        ));
        lines.push(format!(
            "If any are relevant, read the changes (git -C {} diff {} {} -- <file>)",
            repo.display(),
            short(sha),
            t.upstream()
        ));
    }
    lines
}

/// The drift lines of the job (only the task when given). Reads the ledger first, then runs git outside the transaction.
pub fn drift_for(l: &mut crate::ledger::Ledger, job: &str, task: Option<&str>) -> Vec<String> {
    let read = l.read(|tx| {
        Ok((
            crate::records::must_job_full(tx, job)?,
            crate::records::get_declare(tx, job)?,
            marks(tx, job, task)?,
        ))
    });
    match read {
        Ok((r, d, m)) => drift_lines(target(&r, d.as_ref()).as_ref(), &m),
        Err(f) => vec![format!(
            "{REMOTE} progress: cannot read the ledger ({})",
            f.msg
        )],
    }
}
