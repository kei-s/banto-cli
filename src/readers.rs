//! Comparing the JSON version for the UI with its readers.
//!
//! When the diff of the job's branch (from the merge-base of `<base>` and head to head) changes the version in
//! [`names::JSON_CONTRACT_FILE`], each reader file of `[projects.<project>] contract_readers` in the config is read with
//! its pattern, to see whether it can read the new version.
//!
//! - A pattern is the text before and after `{v}` (not a regex, to add no dependency). The value runs from the first
//!   match of the text before up to the text after (the end of the line when empty). It is one integer, or integers
//!   separated by `,` or spaces. With several matches, the first one that reads as a value is used
//! - Readable: one integer means "reads up to that version" (the same as the new one or higher); a list means "reads
//!   these versions" (the new one is in it)
//! - Nothing is shown when the version did not change, when the new version cannot be read (no file), or for a project
//!   without readers
//! - `bnt post final` refuses with exit 2 when a reader disagrees or could not be read. A reader with a line
//!   `- <name>: <reason>` in the "## Readers" section of the final body passes. `bnt verify --integration` only shows it
//!   in the summary (the exit code does not change)

use std::path::{Path, PathBuf};

use crate::config::{Config, ContractReader, READER_SLOT};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::names::{self, BIN};
use crate::records::JobFull;

/// The heading of the section of the final body that gives the reasons to leave a mismatch, in Japanese.
pub const SECTION_HEAD_JA: &str = "## 読み手";
/// The heading of the section of the final body that gives the reasons to leave a mismatch.
pub const SECTION_HEAD: &str = "## Readers";

pub fn is_section_head(t: &str) -> bool {
    t == SECTION_HEAD_JA || t == SECTION_HEAD
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// reads the new version (the reader's values)
    Ok(Vec<i64>),
    /// cannot read the new version (the reader's values)
    Behind(Vec<i64>),
    /// could not read it (the reason)
    Unreadable(String),
}

#[derive(Debug, Clone)]
pub struct ReaderResult {
    pub reader: ContractReader,
    /// the file read (the repo/file as written when it cannot be expanded)
    pub path: String,
    pub verdict: Verdict,
}

impl ReaderResult {
    pub fn failing(&self) -> bool {
        !matches!(self.verdict, Verdict::Ok(_))
    }
}

#[derive(Debug, Clone)]
pub struct Check {
    /// the version at the merge-base (None when there is no file or it does not match the form)
    pub old: Option<i64>,
    pub new: i64,
    pub results: Vec<ReaderResult>,
}

#[derive(Debug, Clone)]
pub enum Outcome {
    /// nothing to compare (no readers, or the version did not change): show nothing
    Quiet,
    Checked(Check),
    /// whether the version changed cannot be checked (git cannot be read): shown only, not refused
    Unknown(String),
}

/// Takes the version values out of text with a pattern (the text before and after `{v}`).
pub fn extract(text: &str, pattern: &str) -> Option<Vec<i64>> {
    let (pre, post) = pattern.split_once(READER_SLOT)?;
    if pre.is_empty() {
        return None;
    }
    let mut from = 0;
    while let Some(i) = text[from..].find(pre) {
        let start = from + i + pre.len();
        let rest = &text[start..];
        let end = if post.is_empty() {
            rest.find('\n').unwrap_or(rest.len())
        } else {
            rest.find(post)?
        };
        if let Some(v) = parse_values(&rest[..end]) {
            return Some(v);
        }
        from = start;
    }
    None
}

fn parse_values(s: &str) -> Option<Vec<i64>> {
    let v: Option<Vec<i64>> = s
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .map(|t| t.parse::<i64>().ok())
        .collect();
    v.filter(|v| !v.is_empty())
}

/// Whether the reader's values read the new version (one value: the same or higher; a list: it is in it).
pub fn readable(vals: &[i64], new: i64) -> bool {
    match vals {
        [one] => *one >= new,
        many => many.contains(&new),
    }
}

fn show_values(v: &[i64]) -> String {
    match v {
        [one] => one.to_string(),
        many => format!(
            "[{}]",
            many.iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// The version in `<rev>:<JSON_CONTRACT_FILE>` (None when there is no file or it does not match the form).
fn version_at(dir: &Path, rev: &str) -> Res<Option<i64>> {
    let r = crate::ext::git::git(
        dir,
        &["show", &format!("{rev}:{}", names::JSON_CONTRACT_FILE)],
    )?;
    if !r.ok() {
        return Ok(None);
    }
    Ok(extract(&r.stdout, names::JSON_CONTRACT_PATTERN).and_then(|v| v.first().copied()))
}

/// The ref to compare the base with: `origin/<base>` when it exists, else `<base>` (the integration branch is made from
/// the origin's base). [`crate::reachfinal`] uses it too.
pub(crate) fn base_ref(dir: &Path, base: &str) -> Res<String> {
    let up = format!("refs/remotes/{}/{base}", crate::sync::REMOTE);
    let r = crate::ext::git::git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{up}^{{commit}}"),
        ],
    )?;
    Ok(if r.ok() { up } else { base.to_string() })
}

fn read_one(env: &Env, r: &ContractReader, new: i64) -> ReaderResult {
    let shown = format!("{}/{}", r.repo.trim_end_matches('/'), r.file);
    let Some(repo) = r.repo_path(env) else {
        return ReaderResult {
            reader: r.clone(),
            path: shown,
            verdict: Verdict::Unreadable("no HOME, cannot expand ~".into()),
        };
    };
    let path: PathBuf = repo.join(&r.file);
    let shown = path.display().to_string();
    let verdict = if !repo.is_dir() {
        Verdict::Unreadable(format!("no repo {}", repo.display()))
    } else {
        match std::fs::read_to_string(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Verdict::Unreadable("no file".into())
            }
            Err(e) => Verdict::Unreadable(format!("cannot read the file: {e}")),
            Ok(text) => match extract(&text, &r.pattern) {
                None => Verdict::Unreadable(format!(
                    "no version value matches pattern \"{}\"",
                    r.pattern
                )),
                Some(v) if readable(&v, new) => Verdict::Ok(v),
                Some(v) => Verdict::Behind(v),
            },
        }
    };
    ReaderResult {
        reader: r.clone(),
        path: shown,
        verdict,
    }
}

/// In the git dir: if the JSON version changed from the merge-base of `base` and `head` to head, compares it with the
/// readers.
pub fn check(env: &Env, readers: &[ContractReader], dir: &Path, base: &str, head: &str) -> Outcome {
    if readers.is_empty() {
        return Outcome::Quiet;
    }
    let versions = || -> Result<(Option<i64>, Option<i64>), String> {
        let b = base_ref(dir, base).map_err(|f| f.msg)?;
        let mb = crate::ext::git::git(dir, &["merge-base", &b, head]).map_err(|f| f.msg)?;
        if !mb.ok() {
            return Err(format!("no merge-base of {b} and {head}"));
        }
        let mb = mb.stdout.trim().to_string();
        let old = version_at(dir, &mb).map_err(|f| f.msg)?;
        let new = version_at(dir, head).map_err(|f| f.msg)?;
        Ok((old, new))
    };
    match versions() {
        Err(why) => Outcome::Unknown(why),
        Ok((_, None)) => Outcome::Quiet,
        Ok((old, Some(new))) if old == Some(new) => Outcome::Quiet,
        Ok((old, Some(new))) => Outcome::Checked(Check {
            old,
            new,
            results: readers.iter().map(|r| read_one(env, r, new)).collect(),
        }),
    }
}

/// The integration branch of a job to compare at post final: `(repo, base, head)`. None when it is not a git
/// job (no repo or branch, or the repo is not git), `Some(Err(why))` when the branch head cannot be read.
/// Shared with [`crate::reachfinal::check_job`]
pub(crate) fn job_head(r: &JobFull) -> Option<Result<(&Path, &str, String), String>> {
    let (Some(repo), Some(branch)) = (r.repo.as_deref(), r.branch.as_deref()) else {
        return None;
    };
    let repo = Path::new(repo);
    if !crate::ext::git::is_git(repo) {
        return None;
    }
    let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
    Some(match crate::ext::git::branch_head(repo, branch) {
        Ok(Some(h)) => Ok((repo, base, h)),
        Ok(None) => Err(format!("no integration branch {branch}")),
        Err(f) => Err(f.msg),
    })
}

/// Compares on the job's integration branch (post final; nothing for a job whose kind is not git).
pub fn check_job(env: &Env, cfg: &Config, r: &JobFull) -> Outcome {
    let readers = cfg.contract_readers(&r.project);
    if readers.is_empty() {
        return Outcome::Quiet;
    }
    match job_head(r) {
        None => Outcome::Quiet,
        Some(Err(why)) => Outcome::Unknown(why),
        Some(Ok((repo, base, h))) => check(env, readers, repo, base, &h),
    }
}

impl Check {
    fn head_line(&self) -> String {
        let old = self
            .old
            .map(|v| v.to_string())
            .unwrap_or_else(|| "none".into());
        let behind = self
            .results
            .iter()
            .filter(|r| matches!(r.verdict, Verdict::Behind(_)))
            .count();
        let unread = self
            .results
            .iter()
            .filter(|r| matches!(r.verdict, Verdict::Unreadable(_)))
            .count();
        let what = if behind + unread == 0 {
            format!("{} in line", self.results.len())
        } else {
            let mut v = Vec::new();
            if behind > 0 {
                v.push(format!("{behind} behind"));
            }
            if unread > 0 {
                v.push(format!("{unread} unreadable"));
            }
            v.join(", ")
        };
        format!(
            "Readers: {what} (JSON_VERSION in {}: {old} → {})",
            names::JSON_CONTRACT_FILE,
            self.new
        )
    }

    fn item_line(&self, r: &ReaderResult) -> String {
        let new = self.new;
        let tail = match &r.verdict {
            Verdict::Ok(v) => format!("reads {}", show_values(v)),
            Verdict::Behind(v) => format!(
                "reads {}, not {new} (fix: set the reader's constant to {new}, or add {new} to its list of versions)",
                show_values(v)
            ),
            Verdict::Unreadable(why) => format!(
                "unreadable ({why}) (fix: check repo, file and pattern of contract_readers in the config, and make the reader read {new})"
            ),
        };
        format!("- {} ({}): {tail}", r.reader.name, r.path)
    }

    /// The heading line and one line per reader.
    pub fn lines(&self) -> Vec<String> {
        let mut v = vec![self.head_line()];
        v.extend(self.results.iter().map(|r| self.item_line(r)));
        v
    }
}

/// The summary lines of verify (empty when nothing is shown).
pub fn summary_lines(o: &Outcome) -> Vec<String> {
    match o {
        Outcome::Quiet => Vec::new(),
        Outcome::Checked(c) => c.lines(),
        Outcome::Unknown(why) => vec![format!("Readers: cannot compare ({why})")],
    }
}

/// The `- <name>: <reason>` lines of the "## Readers" section of the final body (lines with an empty reason are
/// dropped).
pub fn waivers(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in body.lines() {
        let t = line.trim();
        if is_section_head(t) {
            inside = true;
            continue;
        }
        if line.starts_with("## ") {
            inside = false;
            continue;
        }
        if !inside {
            continue;
        }
        let Some(item) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) else {
            continue;
        };
        let Some(i) = item.find([':', '：']) else {
            continue;
        };
        let c = item[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        let name = item[..i].trim().trim_matches(['`', '*']).trim();
        let reason = item[i + c..].trim();
        if !name.is_empty() && !reason.is_empty() {
            out.push((name.to_string(), reason.to_string()));
        }
    }
    out
}

/// The check of post final: exit 2 when a reader disagrees or could not be read and has no reason under "## Readers".
/// When it passes, returns the lines to show (empty when none).
pub fn gate_final(o: &Outcome, body: &str) -> Res<Vec<String>> {
    let c = match o {
        Outcome::Quiet => return Ok(Vec::new()),
        Outcome::Unknown(why) => {
            return Ok(vec![format!(
                "Readers: cannot compare ({why}). If you changed the JSON version, check the readers by eye"
            )]);
        }
        Outcome::Checked(c) => c,
    };
    let w = waivers(body);
    let left: Vec<&ReaderResult> = c
        .results
        .iter()
        .filter(|r| r.failing() && !w.iter().any(|(n, _)| *n == r.reader.name))
        .collect();
    if !left.is_empty() {
        let mut msg = vec![format!(
            "{}. Some readers cannot read the new version (final not posted)",
            c.head_line()
        )];
        msg.extend(left.iter().map(|r| c.item_line(r)));
        let names: Vec<&str> = left.iter().map(|r| r.reader.name.as_str()).collect();
        return Err(Fail::new(
            Code::Usage,
            msg.join("\n"),
            format!(
                "update the readers, then run {BIN} post final again. To post without updating, add a \"{SECTION_HEAD}\" section to the body with \"- <name>: <reason to leave it>\" per reader (this time: {})",
                names.join(", ")
            ),
        ));
    }
    let mut out = c.lines();
    for r in c.results.iter().filter(|r| r.failing()) {
        if let Some((_, why)) = w.iter().find(|(n, _)| *n == r.reader.name) {
            out.push(format!(
                "Passed by the reason in {SECTION_HEAD}: {} ({why})",
                r.reader.name
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_single_and_list_and_suffix() {
        assert_eq!(extract("const V = 3\n", "const V = {v}"), Some(vec![3]));
        assert_eq!(
            extract("x\nvar S = []int{1, 2}\n", "var S = []int{{v}}"),
            Some(vec![1, 2])
        );
        assert_eq!(
            extract("// const V = は版\nconst V = 4;\n", "const V = {v};"),
            Some(vec![4])
        );
        assert_eq!(extract("const V = x\n", "const V = {v}"), None);
        assert_eq!(extract("nothing", "const V = {v}"), None);
        assert_eq!(
            extract(
                "pub const JSON_VERSION: i64 = 2;\n",
                names::JSON_CONTRACT_PATTERN
            ),
            Some(vec![2])
        );
    }

    #[test]
    fn readable_rules() {
        assert!(readable(&[3], 3));
        assert!(readable(&[4], 3));
        assert!(!readable(&[2], 3));
        assert!(readable(&[2, 3], 3));
        assert!(!readable(&[1, 2], 3));
        assert!(!readable(&[3, 4], 2));
    }

    #[test]
    fn waivers_need_name_and_reason_inside_the_section() {
        let b = "## 判断点 1: 題\n- 理由: x\n## 読み手\n- screen: 後で直す\n- empty:\n- `cli`：画面が無い\n## 経緯・試験詳細\n- late: 外\n";
        assert_eq!(
            waivers(b),
            vec![
                ("screen".to_string(), "後で直す".to_string()),
                ("cli".to_string(), "画面が無い".to_string())
            ]
        );
    }
}
