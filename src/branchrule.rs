//! The branch naming rule of a target repository (`bnt branch-rule`, src/cli/branchrule.rs): which files to read, the
//! lines in them that name a branch rule, the `branch_name_pattern` rules of its GitHub rulesets, and the fixed lines
//! that the command prints. Plain functions, except [`github_origin`]; the command reads the files and runs gh.

use std::collections::HashSet;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::ext::git;
use crate::names;

/// The files of a repository that may hold its branch rule, relative to its top, in the order they are read. The
/// `@path` imports of [`IMPORTS_FROM`] are read right after it.
pub const RULE_FILES: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    ".github/CONTRIBUTING.md",
    "CONTRIBUTING.md",
    "docs/CONTRIBUTING.md",
];

/// The file whose `@path` imports are followed (one level).
const IMPORTS_FROM: &str = "CLAUDE.md";

/// A line is picked when it, or a heading it is under, holds this word (in any case).
const RULE_WORD: &str = "branch";

/// Among the picked lines, a line that holds one of these words (whole word, any case) may name the branch naming rule.
const NAMING_WORDS: &[&str] = &["name", "names", "named", "naming", "prefix", "prefixes"];

/// The mark of a code span (a branch-shaped example is one, [`has_example`]).
const CODE_MARK: char = '`';

/// A file read for the rule: its path relative to the repository and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleFile {
    pub path: String,
    pub text: String,
}

/// The files to read, in order: [`RULE_FILES`], with the files that [`IMPORTS_FROM`] imports (`@path`) right after
/// it. `read` gives the text of a path relative to the repository (None when there is no such file). Each file is read
/// once, so a `CLAUDE.md` that imports `AGENTS.md` does not give its lines twice.
pub fn files_to_read(read: impl Fn(&str) -> Option<String>) -> Vec<RuleFile> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut take = |path: &str, out: &mut Vec<RuleFile>| {
        if !seen.insert(path.to_string()) {
            return;
        }
        if let Some(text) = read(path) {
            out.push(RuleFile {
                path: path.to_string(),
                text,
            });
        }
    };
    for f in RULE_FILES {
        take(f, &mut out);
        if *f == IMPORTS_FROM
            && let Some(file) = out.last().filter(|r| r.path == IMPORTS_FROM)
        {
            for p in imports(&file.text.clone()) {
                take(&p, &mut out);
            }
        }
    }
    out
}

/// The `@path` imports of a file, as paths relative to the repository. Only paths inside the repository (not absolute,
/// not under `~`, no `..`); code blocks and code spans are not imports.
fn imports(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (_, line, _) in plain_lines(text) {
        for word in line.split_whitespace() {
            let Some(p) = word.strip_prefix('@') else {
                continue;
            };
            let p = p.strip_prefix("./").unwrap_or(p);
            let inside = !p.is_empty()
                && !p.starts_with('/')
                && !p.starts_with('~')
                && p.split('/').all(|c| !c.is_empty() && c != "..");
            if inside {
                out.push(p.to_string());
            }
        }
    }
    out
}

/// The lines outside fenced code blocks (with their 0-based index), with whether each is a Markdown heading (its level,
/// 1 to 6).
fn plain_lines(text: &str) -> impl Iterator<Item = (usize, &str, Option<usize>)> {
    let mut fenced = false;
    text.lines().enumerate().filter_map(move |(i, line)| {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            return None;
        }
        if fenced {
            return None;
        }
        let hashes = t.chars().take_while(|c| *c == '#').count();
        let heading =
            (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') && line.len() - t.len() < 4;
        Some((i, line, heading.then_some(hashes)))
    })
}

/// A line of a file that names a branch rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleLine {
    pub file: String,
    /// 1-based
    pub line: usize,
    pub text: String,
}

/// The lines of a file whose text, or a heading they are under, holds [`RULE_WORD`] (in any case). Empty lines,
/// headings and fenced code blocks are left out; a heading that holds the word gives the lines under it.
pub fn rule_lines(file: &RuleFile) -> Vec<RuleLine> {
    let has_word = |s: &str| s.to_lowercase().contains(RULE_WORD);
    // the headings above the current line: (level, whether it holds the word)
    let mut headings: Vec<(usize, bool)> = Vec::new();
    let mut out = Vec::new();
    for (i, line, heading) in plain_lines(&file.text) {
        let t = line.trim();
        if let Some(level) = heading {
            while headings.last().is_some_and(|(l, _)| *l >= level) {
                headings.pop();
            }
            headings.push((level, has_word(t)));
        } else if !t.is_empty() && (has_word(t) || headings.iter().any(|(_, w)| *w)) {
            out.push(RuleLine {
                file: file.path.clone(),
                line: i + 1,
                text: crate::external::inline(t),
            });
        }
    }
    out
}

/// The lines of `rules` that name the branch naming rule, in order: the lines with a branch-shaped example
/// ([`has_example`]) when there are any, else the lines with a naming word ([`has_naming_word`]), else all of `rules`,
/// so a rule such as "work on a feature branch" is still shown.
pub fn naming_lines(rules: Vec<RuleLine>) -> Vec<RuleLine> {
    for naming in [has_example, has_naming_word] {
        if rules.iter().any(|r| naming(&r.text)) {
            return rules.into_iter().filter(|r| naming(&r.text)).collect();
        }
    }
    rules
}

/// Whether a line holds one of [`NAMING_WORDS`] as a whole word (any case).
fn has_naming_word(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|w| NAMING_WORDS.contains(&w.to_lowercase().as_str()))
}

/// Whether a line holds a code span shaped like a branch name: one word with a `/` right after a letter, a digit or
/// the `>` of a placeholder (`<type>/<topic>`, `feat/...`, `banto/`), and no file extension (a `.` other than `...`),
/// so a path such as `src/names.rs` is not one.
fn has_example(text: &str) -> bool {
    text.split(CODE_MARK).skip(1).step_by(2).any(|span| {
        let slash_after_word = span.char_indices().any(|(i, c)| {
            c == '/'
                && span[..i]
                    .chars()
                    .last()
                    .is_some_and(|p| p.is_alphanumeric() || p == '>')
        });
        slash_after_word
            && !span.contains(char::is_whitespace)
            && !span.replace("...", "").contains('.')
    })
}

/// The owner and name of a GitHub repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubRepo {
    pub owner: String,
    pub name: String,
}

const GITHUB_HOST: &str = "github.com";

/// The GitHub repository of a remote URL (`https://github.com/o/r(.git)`, `git@github.com:o/r(.git)`,
/// `ssh://git@github.com/o/r(.git)`). None for another host or form.
pub fn github_repo(url: &str) -> Option<GithubRepo> {
    let url = url.trim();
    let path = ["https://", "http://", "ssh://git@", "git://"]
        .iter()
        .find_map(|s| url.strip_prefix(s))
        .and_then(|rest| rest.strip_prefix(GITHUB_HOST)?.strip_prefix('/'))
        .or_else(|| url.strip_prefix(&format!("git@{GITHUB_HOST}:")))?;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.split_once('/')?;
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (ok(owner) && ok(name)).then(|| GithubRepo {
        owner: owner.to_string(),
        name: name.to_string(),
    })
}

/// The GitHub repository that `origin` of a local clone names.
pub fn github_origin(repo: &Path) -> Result<GithubRepo, String> {
    let r = git::git(repo, &["remote", "get-url", "origin"]).map_err(|f| f.msg)?;
    if !r.ok() {
        return Err("no origin remote".into());
    }
    github_repo(&r.stdout).ok_or_else(|| "the origin is not on GitHub".into())
}

/// How a `branch_name_pattern` rule compares a branch name with its pattern (GitHub's `operator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operator {
    StartsWith,
    EndsWith,
    Contains,
    Regex,
}

impl Operator {
    /// The word GitHub uses (also what the `Pattern:` line shows).
    pub fn word(self) -> &'static str {
        match self {
            Operator::StartsWith => "starts_with",
            Operator::EndsWith => "ends_with",
            Operator::Contains => "contains",
            Operator::Regex => "regex",
        }
    }
}

/// A `branch_name_pattern` rule of a ruleset. A `Regex` pattern is only shown, never matched.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct NamePattern {
    pub operator: Operator,
    pub pattern: String,
    /// The name must not match.
    #[serde(default)]
    pub negate: bool,
}

/// The rule type GitHub gives a branch name pattern.
const BRANCH_NAME_PATTERN: &str = "branch_name_pattern";

#[derive(Deserialize)]
struct RulesetRef {
    id: i64,
}

#[derive(Deserialize)]
struct Ruleset {
    #[serde(default)]
    rules: Vec<Rule>,
}

#[derive(Deserialize)]
struct Rule {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    parameters: Value,
}

/// The ids of the rulesets in the output of `GET /repos/{owner}/{repo}/rulesets`.
pub fn ruleset_ids(list: &str) -> Result<Vec<i64>, String> {
    serde_json::from_str::<Vec<RulesetRef>>(list.trim())
        .map(|v| v.into_iter().map(|r| r.id).collect())
        .map_err(|e| format!("the rulesets list is not readable: {e}"))
}

/// The `branch_name_pattern` rules in the output of `GET /repos/{owner}/{repo}/rulesets/{id}`.
pub fn name_patterns(ruleset: &str) -> Result<Vec<NamePattern>, String> {
    let r: Ruleset = serde_json::from_str(ruleset.trim())
        .map_err(|e| format!("a ruleset is not readable: {e}"))?;
    r.rules
        .into_iter()
        .filter(|r| r.kind == BRANCH_NAME_PATTERN)
        .map(|r| {
            serde_json::from_value(r.parameters)
                .map_err(|e| format!("a {BRANCH_NAME_PATTERN} rule is not readable: {e}"))
        })
        .collect()
}

/// What the GitHub rulesets say about branch names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Patterns {
    /// Read; empty when no ruleset has a branch name pattern.
    Read(Vec<NamePattern>),
    /// Could not be read (no gh, no GitHub origin, a gh error or time out), with the reason.
    Unknown(String),
}

/// The lines `bnt branch-rule` prints: a `Rule-source:` and `Rule:` pair per rule line (or `Rule: none`), the
/// `Pattern:` lines (or `none`, or `unknown (<reason>)`), then the default name of `bnt start`.
pub fn report_lines(rules: &[RuleLine], patterns: &Patterns) -> Vec<String> {
    let mut out = Vec::new();
    for r in rules {
        out.push(format!("{}{}:{}", names::RULE_SOURCE_MARK, r.file, r.line));
        out.push(format!("{}{}", names::RULE_MARK, r.text));
    }
    if rules.is_empty() {
        out.push(format!("{}none", names::RULE_MARK));
    }
    match patterns {
        Patterns::Read(ps) if ps.is_empty() => out.push(format!("{}none", names::PATTERN_MARK)),
        Patterns::Read(ps) => {
            for p in ps {
                let not = if p.negate { "not " } else { "" };
                out.push(format!(
                    "{}{not}{} {}",
                    names::PATTERN_MARK,
                    p.operator.word(),
                    crate::external::inline(&p.pattern)
                ));
            }
        }
        Patterns::Unknown(why) => out.push(format!(
            "{}unknown ({})",
            names::PATTERN_MARK,
            crate::external::inline(why)
        )),
    }
    out.push(format!("{}<theme>", names::DEFAULT_MARK));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_patterns_reads_only_branch_name_rules() {
        let ruleset = r#"{"id":7,"name":"names","target":"branch","rules":[
            {"type":"deletion"},
            {"type":"branch_name_pattern","parameters":{"name":"","operator":"starts_with","pattern":"feat/","negate":false}},
            {"type":"branch_name_pattern","parameters":{"operator":"regex","pattern":"^wip","negate":true}}
        ]}"#;
        assert_eq!(
            name_patterns(ruleset).unwrap(),
            vec![
                NamePattern {
                    operator: Operator::StartsWith,
                    pattern: "feat/".into(),
                    negate: false
                },
                NamePattern {
                    operator: Operator::Regex,
                    pattern: "^wip".into(),
                    negate: true
                },
            ]
        );
        assert_eq!(name_patterns(r#"{"id":8,"rules":[]}"#).unwrap(), vec![]);
        assert!(
            name_patterns(
                r#"{"rules":[{"type":"branch_name_pattern","parameters":{"operator":"glob","pattern":"x"}}]}"#
            )
            .is_err()
        );
        assert_eq!(
            ruleset_ids(r#"[{"id":3,"name":"a"},{"id":9}]"#).unwrap(),
            vec![3, 9]
        );
    }

    #[test]
    fn naming_words_and_examples() {
        assert!(has_naming_word("Branch names are short."));
        assert!(has_naming_word("Use the PREFIX of the job."));
        assert!(!has_naming_word("Rename the username branch."));
        assert!(has_example("Branches look like `feat/login`."));
        assert!(has_example("Name it `<type>/<topic>` or `banto/...`."));
        assert!(!has_example(
            "Pin it in `.github/workflows/actions.lock` or `src/names.rs`."
        ));
        assert!(!has_example("Never push to `main` or `/tmp`."));
    }

    #[test]
    fn github_repo_reads_the_usual_remote_forms() {
        let want = Some(GithubRepo {
            owner: "acme".into(),
            name: "tool".into(),
        });
        assert_eq!(github_repo("https://github.com/acme/tool.git"), want);
        assert_eq!(github_repo("git@github.com:acme/tool.git"), want);
        assert_eq!(github_repo("ssh://git@github.com/acme/tool"), want);
        assert_eq!(github_repo("https://gitlab.com/acme/tool.git"), None);
        assert_eq!(github_repo("/srv/git/tool.git"), None);
    }

    #[test]
    fn rule_lines_take_the_lines_under_a_branch_heading() {
        let f = RuleFile {
            path: "AGENTS.md".into(),
            text: "# Repo\n\nRun tests.\n\n## Branches\n\nName it `<type>/<topic>`.\n```\n# not a heading\n```\n## Tests\n\nNo branch here? yes, here.\nPlain.\n".into(),
        };
        let got: Vec<(usize, String)> = rule_lines(&f)
            .into_iter()
            .map(|r| (r.line, r.text))
            .collect();
        assert_eq!(
            got,
            vec![
                (7, "Name it `<type>/<topic>`.".to_string()),
                (13, "No branch here? yes, here.".to_string()),
            ]
        );
    }
}
