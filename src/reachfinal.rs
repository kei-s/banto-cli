//! The reach check of features, at post final and right before a merge.
//!
//! The diff of the job's integration branch (from the merge-base of `origin/<base>`, else `<base>`, and head, to head;
//! the refs are chosen as in [`crate::readers::job_head`] and [`crate::readers::base_ref`]) decides the features touched.
//! For each one the current config does not reach, the final body must have a decision on the config needed to use it in
//! production (with the feature's name in Decide). Without it, exit 2. Right before a merge
//! ([`crate::flow::merge_checks`]) the decision may be in any final, question or decided info of the lead; without it,
//! exit 5.
//!
//! - touched features: (a) an id in the feature table of head ([`names::REACH_TABLE_FILE`]) that is not in the table at
//!   the merge-base, (b) a feature whose `defaults` in the head table holds a default-false bool constant added to
//!   [`names::REACH_CONFIG_FILE`] (the [`names::REACH_DEFAULT_FALSE`] lines), (c) a feature whose `gate` function is
//!   called by a line added under [`names::REACH_SRC_DIR`]
//! - a constant of (b) that is in neither `defaults` nor `EXCLUDED` of the head table is refused, not passed by a
//!   decision (put it in the table or in the excluded list)
//! - the table is read from the source of the head of the job's repo (the `id`, `name`, `flag`, `need`, `gate` and
//!   `defaults` of each row; `names::X` is looked up in the constants of [`names::REACH_NAMES_FILE`] at head). A repo
//!   with no table at head is not compared (only the bnt repo has one)
//! - whether a feature is reached comes from the predicates of this bnt's table ([`crate::reach::find`]) with the
//!   current config (`Config::load(env)` and env). An id that is not in this bnt's table (a new feature not installed
//!   yet) counts as not reached
//! - decisions are read with [`crate::decisions::parse`]. A format it cannot read is not refused here (the format check
//!   after it refuses)

use std::path::Path;

use crate::config::Config;
use crate::decisions::Decision;
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::names::{self, BIN};
use crate::records::JobFull;

/// One row of the head table (as read from the source).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    /// The name shown (with `--` in front for a flag).
    pub label: String,
    pub need: String,
    pub gate: Option<String>,
    pub defaults: Vec<String>,
}

/// One touched feature (and where it was touched).
#[derive(Debug, Clone)]
pub struct Touched {
    pub row: Row,
    pub why: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Outcome {
    /// Not compared (kind is not git, no table, or no feature touched).
    Quiet,
    Checked {
        /// the touched features the current config does not reach
        unreachable: Vec<Touched>,
        /// default-false constants that were added and are in neither the table nor the excluded list
        unmapped: Vec<String>,
    },
    /// The diff cannot be read; printed only, not refused.
    Unknown(String),
}

/// Turns a value of the source (`"…"`, `names::X`, `true`) into a string.
fn value(v: &str, names_text: &str) -> Option<String> {
    let v = v.trim().trim_end_matches(',').trim();
    if let Some(s) = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return Some(s.to_string());
    }
    if let Some(c) = v.strip_prefix("names::") {
        let pre = format!("pub const {c}: &str = \"");
        return names_text.lines().find_map(|l| {
            l.trim()
                .strip_prefix(&pre)
                .and_then(|r| r.strip_suffix("\";"))
                .map(str::to_string)
        });
    }
    Some(v.to_string())
}

/// Every `"…"` in the source text.
fn literals(v: &str) -> Vec<String> {
    v.split('"')
        .enumerate()
        .filter(|(i, s)| i % 2 == 1 && !s.is_empty())
        .map(|(_, s)| s.to_string())
        .collect()
}

/// Reads the rows and the names of the excluded constants from the source of the table.
fn parse_table(text: &str, names_text: &str) -> (Vec<Row>, Vec<String>) {
    let mut rows = Vec::new();
    let mut cur: Option<Vec<(String, String)>> = None;
    let mut excluded = Vec::new();
    let mut in_excluded = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("pub const EXCLUDED") {
            in_excluded = true;
        }
        if in_excluded {
            excluded.extend(literals(t).into_iter().filter(|s| s.ends_with("_DEFAULT")));
            if t == "];" {
                in_excluded = false;
            }
            continue;
        }
        if t == "Feature {" {
            cur = Some(Vec::new());
            continue;
        }
        if let Some(fields) = cur.as_mut() {
            if t == "}," || t == "}" {
                let get = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
                if let Some(id) = get("id").and_then(|v| value(&v, names_text)) {
                    let name = get("name")
                        .and_then(|v| value(&v, names_text))
                        .unwrap_or_else(|| id.clone());
                    let flag = get("flag").is_some_and(|v| v.trim_end_matches(',') == "true");
                    rows.push(Row {
                        label: if flag { format!("--{name}") } else { name },
                        need: get("need")
                            .and_then(|v| value(&v, names_text))
                            .unwrap_or_else(|| "the setting in the table".into()),
                        gate: get("gate").and_then(|v| literals(&v).into_iter().next()),
                        defaults: get("defaults").map(|v| literals(&v)).unwrap_or_default(),
                        id,
                    });
                }
                cur = None;
            } else if let Some((k, v)) = t.split_once(':') {
                fields.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
    }
    (rows, excluded)
}

/// The lines added in a diff (path and line).
fn added_lines(diff: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut path = String::new();
    for l in diff.lines() {
        if let Some(p) = l.strip_prefix("+++ ") {
            path = p.strip_prefix("b/").unwrap_or(p).to_string();
        } else if let Some(a) = l.strip_prefix('+') {
            out.push((path.clone(), a.to_string()));
        }
    }
    out
}

/// Whether a line calls the function `f` (the character before `f(` is not part of an identifier).
fn calls(line: &str, f: &str) -> bool {
    let pat = format!("{f}(");
    line.match_indices(&pat).any(|(i, _)| {
        !line[..i]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

/// The name of an added default-false bool constant (`pub const X_DEFAULT: bool = false;`).
fn added_default(line: &str) -> Option<String> {
    if !line.contains(names::REACH_DEFAULT_FALSE) {
        return None;
    }
    let rest = &line[line.find("const ")? + "const ".len()..];
    Some(rest[..rest.find(':')?].trim().to_string())
}

/// Decides the touched features and the constants with no row from the tables (head and merge-base) and the added lines.
pub fn touched(
    head_table: &str,
    head_names: &str,
    base_table: Option<&str>,
    base_names: &str,
    added: &[(String, String)],
) -> (Vec<Touched>, Vec<String>) {
    let (rows, excluded) = parse_table(head_table, head_names);
    let base_ids: Vec<String> = base_table
        .map(|t| parse_table(t, base_names).0)
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.id)
        .collect();
    let mut out: Vec<Touched> = Vec::new();
    let mut mark = |row: &Row, why: String| {
        if let Some(t) = out.iter_mut().find(|t| t.row.id == row.id) {
            if !t.why.contains(&why) {
                t.why.push(why);
            }
        } else {
            out.push(Touched {
                row: row.clone(),
                why: vec![why],
            });
        }
    };
    for r in rows.iter().filter(|r| !base_ids.contains(&r.id)) {
        mark(r, format!("added a row to {}", names::REACH_TABLE_FILE));
    }
    let mut unmapped = Vec::new();
    for (path, line) in added {
        if path == names::REACH_CONFIG_FILE
            && let Some(c) = added_default(line)
        {
            let hit: Vec<&Row> = rows.iter().filter(|r| r.defaults.contains(&c)).collect();
            if hit.is_empty() && !excluded.contains(&c) && !unmapped.contains(&c) {
                unmapped.push(c.clone());
            }
            for r in hit {
                mark(r, format!("added {c} with default false"));
            }
        }
        if path.starts_with(names::REACH_SRC_DIR) {
            for r in &rows {
                if let Some(g) = r.gate.as_deref()
                    && calls(line, g)
                {
                    mark(r, format!("added a line calling {g} ({path})"));
                }
            }
        }
    }
    (out, unmapped)
}

/// Whether the current config reaches a feature (an id not in this bnt's table is not reached).
pub fn reachable(id: &str, cfg: &Config, env: &Env) -> bool {
    crate::reach::find(id).is_some_and(|f| f.is_reachable(cfg, env))
}

fn show(dir: &Path, rev: &str, path: &str) -> Res<Option<String>> {
    let r = crate::ext::git::git(dir, &["show", &format!("{rev}:{path}")])?;
    Ok(r.ok().then_some(r.stdout))
}

/// Compares from the merge-base of base and head to head in the git dir.
pub fn check(cfg: &Config, env: &Env, dir: &Path, base: &str, head: &str) -> Outcome {
    let run = || -> Res<Option<(Vec<Touched>, Vec<String>)>> {
        let Some(head_table) = show(dir, head, names::REACH_TABLE_FILE)? else {
            return Ok(None);
        };
        let b = crate::readers::base_ref(dir, base)?;
        let mb = crate::ext::git::git(dir, &["merge-base", &b, head])?;
        if !mb.ok() {
            return Err(Fail::usage(format!("no merge-base of {b} and {head}"), ""));
        }
        let mb = mb.stdout.trim().to_string();
        let head_names = show(dir, head, names::REACH_NAMES_FILE)?.unwrap_or_default();
        let base_table = show(dir, &mb, names::REACH_TABLE_FILE)?;
        let base_names = show(dir, &mb, names::REACH_NAMES_FILE)?.unwrap_or_default();
        let diff = crate::ext::git::git(
            dir,
            &[
                "diff",
                "-U0",
                "--no-color",
                "--no-ext-diff",
                &mb,
                head,
                "--",
                names::REACH_SRC_DIR,
            ],
        )?;
        if !diff.ok() {
            return Err(Fail::usage(
                format!("cannot read the diff {mb}..{head}"),
                "",
            ));
        }
        Ok(Some(touched(
            &head_table,
            &head_names,
            base_table.as_deref(),
            &base_names,
            &added_lines(&diff.stdout),
        )))
    };
    match run() {
        Err(f) => Outcome::Unknown(f.msg),
        Ok(None) => Outcome::Quiet,
        Ok(Some((t, unmapped))) => {
            let unreachable: Vec<Touched> = t
                .into_iter()
                .filter(|t| !reachable(&t.row.id, cfg, env))
                .collect();
            if unreachable.is_empty() && unmapped.is_empty() {
                Outcome::Quiet
            } else {
                Outcome::Checked {
                    unreachable,
                    unmapped,
                }
            }
        }
    }
}

/// Compares on the job's integration branch (post final; a job whose kind is not git is not compared).
pub fn check_job(env: &Env, cfg: &Config, r: &JobFull) -> Outcome {
    match crate::readers::job_head(r) {
        None => Outcome::Quiet,
        Some(Err(why)) => Outcome::Unknown(why),
        Some(Ok((repo, base, h))) => check(cfg, env, repo, base, &h),
    }
}

/// An example decision (shown in the fix).
fn example(t: &Touched) -> String {
    let (l, n) = (&t.row.label, &t.row.need);
    format!(
        "## Decision N: config to use {l} in production\n- Decide: whether to set {n} to use {l} in production\n- Options: set it ({n} in config.toml) / install with it off by default (reason: <why keep it off>)\n- Recommend: <one of them>\n- Why: <reason>\n- If not chosen: install with it off by default\n- Approval: none"
    )
}

fn item(t: &Touched) -> String {
    format!(
        "- {} (needs {}. {})",
        t.row.label,
        t.row.need,
        t.why.join(", ")
    )
}

/// Where the check stands: what it refuses.
#[derive(Debug, Clone, Copy)]
enum At<'a> {
    /// `bnt post final` (exit 2)
    Final,
    /// right before a merge (exit 5); the command to run again, and whether the config asks for the merge approval
    Merge { again: &'a str, asked: bool },
}

impl At<'_> {
    fn code(self) -> Code {
        match self {
            At::Final => Code::Usage,
            At::Merge { .. } => Code::Guard,
        }
    }

    fn not_done(self) -> &'static str {
        match self {
            At::Final => "final not posted",
            At::Merge { .. } => "not merging",
        }
    }
}

fn unknown_line(why: &str) -> String {
    format!(
        "Reach: cannot compare ({why}). If you added a feature that the config turns off, check that it runs with the production config"
    )
}

fn covered(t: &Touched, decisions: &[Decision]) -> bool {
    decisions.iter().any(|p| p.decide.contains(&t.row.label))
}

/// Refuses a constant with no row in the table, and a touched feature that is not reached and has no decision.
fn gate(
    unreachable: &[Touched],
    unmapped: &[String],
    decisions: &[Decision],
    at: At<'_>,
) -> Res<()> {
    if !unmapped.is_empty() {
        let again = match at {
            At::Final => format!("run {BIN} post final again"),
            At::Merge { again, .. } => format!("run {again} again"),
        };
        return Err(Fail::new(
            at.code(),
            format!(
                "added constants with default false to {}, but the feature table {} has no row for them ({}): {}",
                names::REACH_CONFIG_FILE,
                names::REACH_TABLE_FILE,
                at.not_done(),
                unmapped.join(", ")
            ),
            format!(
                "put a constant that turns a feature off in the defaults of its table row, or a tuning that turns nothing off in EXCLUDED, then {again}"
            ),
        ));
    }
    let left: Vec<&Touched> = unreachable
        .iter()
        .filter(|t| !covered(t, decisions))
        .collect();
    if !left.is_empty() {
        let mut msg = vec![format!(
            "Reach: added features that do not run with the current config, but no decision on the production config ({})",
            at.not_done()
        )];
        msg.extend(left.iter().map(|t| item(t)));
        let examples: Vec<String> = left.iter().map(|t| example(t)).collect();
        let how = match at {
            At::Final => format!(
                "add a decision per feature with the feature name in Decide, then run {BIN} post final again"
            ),
            At::Merge { again, asked: true } => format!(
                "with {BIN} post question, post a decision per feature with the feature name in Decide, then run {again} again after the answer"
            ),
            // no final comes before this merge, so the lead may decide it alone
            At::Merge {
                again,
                asked: false,
            } => format!(
                "with {BIN} post info --decided, post a decision per feature with the feature name in Decide, then run {again} again. When the user must choose, use {BIN} post question and run {again} again after the answer"
            ),
        };
        return Err(Fail::new(
            at.code(),
            msg.join("\n"),
            format!(
                "{how} (this time: {}). Example:\n{}",
                left.iter()
                    .map(|t| t.row.label.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                examples.join("\n\n")
            ),
        ));
    }
    Ok(())
}

/// The check of post final: exit 2 when a touched feature that is not reached has no decision, or a constant has no row
/// in the table. When it passes, returns the lines to print.
pub fn gate_final(o: &Outcome, body: &str) -> Res<Vec<String>> {
    let (unreachable, unmapped) = match o {
        Outcome::Quiet => return Ok(Vec::new()),
        Outcome::Unknown(why) => return Ok(vec![unknown_line(why)]),
        Outcome::Checked {
            unreachable,
            unmapped,
        } => (unreachable, unmapped),
    };
    // a format it cannot read is left to the format check that comes later
    let Ok(decisions) = crate::decisions::parse(body, false) else {
        return gate(&[], unmapped, &[], At::Final).map(|()| Vec::new());
    };
    gate(unreachable, unmapped, &decisions, At::Final)?;
    Ok(unreachable
        .iter()
        .map(|t| format!("Reach: passed by a decision {}", item(t)))
        .collect())
}

/// The check right before a merge: as [`gate_final`], with the decisions of every final, question and decided info
/// the lead posted (`bodies`), and exit 5. `asked`: the config asks for the merge approval. When the diff cannot be read,
/// the warning line to print.
pub fn gate_merge(o: &Outcome, bodies: &[String], again: &str, asked: bool) -> Res<Option<String>> {
    let (unreachable, unmapped) = match o {
        Outcome::Quiet => return Ok(None),
        Outcome::Unknown(why) => return Ok(Some(format!("Warning: {}", unknown_line(why)))),
        Outcome::Checked {
            unreachable,
            unmapped,
        } => (unreachable, unmapped),
    };
    let decisions: Vec<Decision> = bodies
        .iter()
        .filter_map(|b| crate::decisions::parse(b, false).ok())
        .flatten()
        .collect();
    let at = At::Merge { again, asked };
    gate(unreachable, unmapped, &decisions, at).map(|()| None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_rows_and_diff_decide_touched_features() {
        let names_text = "pub const REACH_JUDGE: &str = \"judge\";\n";
        let head = "pub const FEATURES: &[Feature] = &[\n    Feature {\n        id: names::REACH_JUDGE,\n        name: \"judge\",\n        flag: true,\n        need: \"[autopilot] enabled = true\",\n        gate: \"autopilot_enabled\",\n        defaults: &[\"AUTOPILOT_ENABLED_DEFAULT\"],\n    },\n    Feature {\n        id: \"x\",\n        name: \"feature x\",\n        flag: false,\n        need: \"[x] on = true\",\n        gate: \"x_on\",\n        defaults: &[],\n    },\n];\npub const EXCLUDED: &[(&str, &str, &str)] = &[\n    (\"[limits] k\", \"K_DEFAULT\", \"tuning\"),\n];\n";
        let base =
            "pub const FEATURES: &[Feature] = &[\n    Feature {\n        id: \"x\",\n    },\n];\n";
        let added = vec![
            (
                "src/config.rs".to_string(),
                "pub const AUTOPILOT_ENABLED_DEFAULT: bool = false;".to_string(),
            ),
            (
                "src/config.rs".to_string(),
                "pub const K_DEFAULT: bool = false;".to_string(),
            ),
            (
                "src/config.rs".to_string(),
                "pub const NEW_DEFAULT: bool = false;".to_string(),
            ),
            ("src/a.rs".to_string(), "if cfg.x_on(env) {".to_string()),
            ("src/b.rs".to_string(), "fn max_on(x) {".to_string()),
            ("tests/c.rs".to_string(), "cfg.x_on(env)".to_string()),
        ];
        let (t, unmapped) = touched(head, names_text, Some(base), "", &added);
        assert_eq!(unmapped, vec!["NEW_DEFAULT".to_string()]);
        let ids: Vec<(&str, &str, usize)> = t
            .iter()
            .map(|t| (t.row.id.as_str(), t.row.label.as_str(), t.why.len()))
            .collect();
        assert_eq!(ids, vec![("judge", "--judge", 2), ("x", "feature x", 1)]);
    }
}
