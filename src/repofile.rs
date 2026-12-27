//! `bnt.toml` at the root of a job's repository: `[check] run`, the command of the integration verify, and `[[ask]]`,
//! the exceptions that this repository adds (docs/reference/repo-file.md).
//!
//! - What counts is the version of the default branch ([`on_default_branch`]), never the one of the change: a change
//!   cannot loosen the rules it is judged by. Nothing is fetched here ([`crate::mergeask`] does it before a merge)
//! - The change's own version is only checked for faults ([`integration_run`]) and compared with the one it started from
//!   ([`own_change`])

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

use toml::Spanned;
use toml::de::{DeTable, DeValue};

use crate::brief::{self, PathRule};
use crate::config::Config;
use crate::error::{Code, Fail, Res};
use crate::ext::git::{DefaultBase, branch_head, default_base, git_ok, is_git, rev};
use crate::external::inline;
use crate::names::{BIN, REPO_FILE};
use crate::readers::base_ref;
use crate::records::JobFull;

/// The `schema` this bnt reads.
const SCHEMA: i64 = 1;

/// What the file says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoFile {
    /// `[check] run`
    pub run: Option<String>,
    /// the `[[ask]]` elements, in the order written
    pub asks: Vec<Ask>,
}

/// One `[[ask]]`: a change that the user is asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub name: String,
    pub why: String,
    /// the globs of `paths` (the forms of the `Paths:` line of a brief)
    pub paths: PathRule,
    /// `added`: an added line must contain one of these texts (empty: any change of the paths)
    pub added: Vec<String>,
}

/// One fault of the file: where, what, and how to fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fault {
    line: Option<usize>,
    what: String,
    fix: String,
}

impl Fault {
    fn shown(&self) -> String {
        match self.line {
            Some(l) => format!("line {l}: {}", self.what),
            None => self.what.clone(),
        }
    }
}

/// A file that could be read.
#[derive(Debug)]
struct Parsed {
    file: RepoFile,
    /// the keys this bnt does not know (they are not in `file`)
    unknown: Vec<Fault>,
    /// every value outside `[[ask]]` by its table (empty at the top) and key, unknown ones too ([`compare`])
    rest: BTreeMap<(String, String), String>,
    /// the whole of each `[[ask]]`, unknown keys too, in the order of `file.asks`
    raw_asks: Vec<String>,
}

type Key<'i> = Spanned<std::borrow::Cow<'i, str>>;

fn parse(text: &str) -> Result<Parsed, Fault> {
    let doc = DeTable::parse(text).map_err(|e| Fault {
        line: e.span().map(|s| line_of(text, s.start)),
        what: format!("not TOML ({})", inline(e.message())),
        fix: "write it as TOML".into(),
    })?;
    let doc = doc.get_ref();
    let mut r = Reader {
        text,
        unknown: Vec::new(),
    };
    r.schema(doc)?;
    let mut out = Parsed {
        file: RepoFile::default(),
        unknown: Vec::new(),
        rest: BTreeMap::new(),
        raw_asks: Vec::new(),
    };
    for (k, v) in doc.iter() {
        match k.get_ref().as_ref() {
            "schema" => {}
            "check" => out.file.run = r.check(k, v)?,
            "ask" => {
                (out.file.asks, out.raw_asks) = r.asks(k, v)?;
                continue;
            }
            _ => r.unknown(k, ""),
        }
        let name = k.get_ref().to_string();
        match v.get_ref() {
            DeValue::Table(t) => {
                // the table itself too, so that an empty one is not lost
                out.rest
                    .insert((String::new(), name.clone()), "a table".into());
                out.rest.extend(
                    t.iter().map(|(k, v)| {
                        ((name.clone(), k.get_ref().to_string()), plain(v.get_ref()))
                    }),
                );
            }
            v => {
                out.rest.insert((String::new(), name), plain(v));
            }
        }
    }
    out.unknown = r.unknown;
    Ok(out)
}

fn line_of(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count() + 1
}

/// A value as text without its position, so that two files can be compared.
fn plain(v: &DeValue) -> String {
    match v {
        DeValue::String(s) => format!("{s:?}"),
        DeValue::Integer(i) => i.to_string(),
        DeValue::Float(f) => f.to_string(),
        DeValue::Boolean(b) => b.to_string(),
        DeValue::Datetime(d) => d.to_string(),
        DeValue::Array(a) => {
            let v: Vec<String> = a.iter().map(|e| plain(e.get_ref())).collect();
            format!("[{}]", v.join(", "))
        }
        DeValue::Table(t) => {
            let v: Vec<String> = t
                .iter()
                .map(|(k, v)| format!("{:?} = {}", k.get_ref(), plain(v.get_ref())))
                .collect();
            format!("{{{}}}", v.join(", "))
        }
    }
}

struct Reader<'t> {
    text: &'t str,
    unknown: Vec<Fault>,
}

impl Reader<'_> {
    fn fault(&self, span: Range<usize>, what: String, fix: &str) -> Fault {
        Fault {
            line: Some(line_of(self.text, span.start)),
            what,
            fix: fix.into(),
        }
    }

    fn unknown(&mut self, k: &Key, table: &str) {
        let f = self.fault(
            k.span(),
            format!("unknown key {table}{}", inline(k.get_ref())),
            "use only schema, [check] run, and name, why, paths and added in [[ask]]",
        );
        self.unknown.push(f);
    }

    fn schema(&self, doc: &DeTable) -> Result<(), Fault> {
        let fix = format!("write schema = {SCHEMA} at the top");
        let Some(v) = doc.get("schema") else {
            return Err(Fault {
                line: None,
                what: "no schema".into(),
                fix,
            });
        };
        match v.get_ref() {
            DeValue::Integer(i)
                if i64::from_str_radix(i.as_str(), i.radix()).ok() == Some(SCHEMA) =>
            {
                Ok(())
            }
            _ => Err(self.fault(v.span(), format!("schema is not {SCHEMA}"), &fix)),
        }
    }

    fn check(&mut self, k: &Key, v: &Spanned<DeValue>) -> Result<Option<String>, Fault> {
        let DeValue::Table(t) = v.get_ref() else {
            return Err(self.fault(
                k.span(),
                "check is not a table".into(),
                "write it as a [check] section",
            ));
        };
        let mut run = None;
        for (k, v) in t.iter() {
            match k.get_ref().as_ref() {
                "run" => run = Some(self.string("[check] run", v)?),
                _ => self.unknown(k, "[check] "),
            }
        }
        Ok(run)
    }

    /// The asks, and each of them as [`plain`] text.
    fn asks(&mut self, k: &Key, v: &Spanned<DeValue>) -> Result<(Vec<Ask>, Vec<String>), Fault> {
        let form = "write each one as an [[ask]] section";
        let DeValue::Array(a) = v.get_ref() else {
            return Err(self.fault(k.span(), "ask is not an array of tables".into(), form));
        };
        let mut asks = Vec::new();
        let mut raw = Vec::new();
        for e in a.iter() {
            let DeValue::Table(t) = e.get_ref() else {
                return Err(self.fault(e.span(), "ask is not an array of tables".into(), form));
            };
            asks.push(self.ask(e.span(), t)?);
            raw.push(plain(e.get_ref()));
        }
        Ok((asks, raw))
    }

    fn ask(&mut self, span: Range<usize>, t: &DeTable) -> Result<Ask, Fault> {
        let (mut name, mut why, mut globs, mut added) = (None, None, None, Vec::new());
        for (k, v) in t.iter() {
            match k.get_ref().as_ref() {
                "name" => name = Some(self.string("[[ask]] name", v)?),
                "why" => why = Some(self.string("[[ask]] why", v)?),
                "paths" => globs = Some(self.globs(v)?),
                "added" => added = self.strings("[[ask]] added", v)?,
                _ => self.unknown(k, "[[ask]] "),
            }
        }
        let missing = |key: &str| {
            self.fault(
                span.clone(),
                format!("[[ask]] has no {key}"),
                "write name, why and paths in each [[ask]]",
            )
        };
        Ok(Ask {
            name: name.ok_or_else(|| missing("name"))?,
            why: why.ok_or_else(|| missing("why"))?,
            paths: PathRule {
                globs: globs.ok_or_else(|| missing("paths"))?,
                unmatched: Vec::new(),
            },
            added,
        })
    }

    fn globs(&self, v: &Spanned<DeValue>) -> Result<Vec<String>, Fault> {
        let globs = self.strings("[[ask]] paths", v)?;
        match globs.iter().find(|g| !brief::looks_like_path(g)) {
            Some(g) => Err(self.fault(
                v.span(),
                format!("[[ask]] paths: \"{}\" is not a path glob", inline(g)),
                "write paths from the root of the repository, such as src/**",
            )),
            None => Ok(globs),
        }
    }

    fn string(&self, key: &str, v: &Spanned<DeValue>) -> Result<String, Fault> {
        match v.get_ref() {
            DeValue::String(s) if !s.trim().is_empty() => Ok(s.to_string()),
            _ => Err(self.fault(
                v.span(),
                format!("{key} is not a non-empty string"),
                "write it as a string in \"…\"",
            )),
        }
    }

    fn strings(&self, key: &str, v: &Spanned<DeValue>) -> Result<Vec<String>, Fault> {
        match v.get_ref() {
            DeValue::Array(a) if !a.is_empty() => a.iter().map(|e| self.string(key, e)).collect(),
            _ => Err(self.fault(
                v.span(),
                format!("{key} is not a list of strings with at least one"),
                "write it as [\"…\"]",
            )),
        }
    }
}

// ---------------------------------------------------------------- the version of the default branch

/// The file of the default branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefaultFile {
    /// the head of the default branch has no file
    Absent,
    Read {
        file: RepoFile,
        /// the commit it was read from: the head of the default branch, or an earlier one when the version there cannot
        /// be read
        commit: String,
        /// one line each, without a leading "Warning:"
        warnings: Vec<String>,
    },
    /// there is a file, but no version of it in the history of the branch can be read
    Unreadable {
        /// the commit that wrote the version of today
        commit: String,
        /// what is wrong with it
        why: String,
    },
}

/// The text of the file at `commit` (None when it has none).
fn text_at(dir: &Path, commit: &str) -> Res<Option<String>> {
    let ls = git_ok(
        dir,
        &["ls-tree", "--full-tree", commit, "--", REPO_FILE],
        "ls-tree",
    )?;
    if ls.stdout.is_empty() {
        return Ok(None);
    }
    let spec = format!("{commit}:{REPO_FILE}");
    Ok(Some(
        git_ok(dir, &["show", "--no-textconv", &spec], "show")?.stdout,
    ))
}

/// Reads the file of the default branch of `origin` (`origin/HEAD`, else `base`; the local `base` without a remote) from
/// the refs that are there.
pub fn on_default_branch(repo: &Path, base: &str) -> Res<DefaultFile> {
    let branch = match default_base(repo) {
        DefaultBase::Origin(b) => base_ref(repo, &b)?,
        DefaultBase::Fallback | DefaultBase::Stale(_) => base_ref(repo, base)?,
    };
    let tip = rev(repo, &branch)?.ok_or_else(|| {
        Fail::new(
            Code::External,
            format!("no commit at {branch}, so {REPO_FILE} of the default branch cannot be read"),
            format!("check the job's base ({BIN} show) and the branches of the repository"),
        )
    })?;
    let Some(text) = text_at(repo, &tip)? else {
        return Ok(DefaultFile::Absent);
    };
    let fault = match parse(&text) {
        Ok(p) => return Ok(read(p, tip, Vec::new())),
        Err(f) => f,
    };
    // only the versions the branch itself had (--first-parent), not those inside a branch that was merged into it
    let log = git_ok(
        repo,
        &["rev-list", "--first-parent", &tip, "--", REPO_FILE],
        "rev-list",
    )?;
    let mut commits = log.stdout.lines();
    let broken = commits.next().unwrap_or(&tip).to_string();
    let why = fault.shown();
    for c in commits {
        if let Some(t) = text_at(repo, c)?
            && let Ok(p) = parse(&t)
        {
            let line = format!(
                "{REPO_FILE} of the default branch cannot be read at {broken} ({why}); using the version of {c}"
            );
            return Ok(read(p, c.to_string(), vec![line]));
        }
    }
    Ok(DefaultFile::Unreadable {
        commit: broken,
        why,
    })
}

fn read(p: Parsed, commit: String, mut warnings: Vec<String>) -> DefaultFile {
    if !p.unknown.is_empty() {
        let keys: Vec<String> = p.unknown.iter().map(Fault::shown).collect();
        warnings.push(format!(
            "{REPO_FILE} of the default branch at {commit} has keys this {BIN} does not know (ignored): {}",
            keys.join("; ")
        ));
    }
    DefaultFile::Read {
        file: p.file,
        commit,
        warnings,
    }
}

// ---------------------------------------------------------------- the integration verify

/// The command that the integration verify runs once before the task VERIFYs: `[check] run` of the default branch, else
/// verify_full of the user's config. Prints the warnings of the file. Fails (exit 5) when the job's change leaves
/// `bnt.toml` broken or with an unknown key at the integration head.
pub fn integration_run(cfg: &Config, r: &JobFull) -> Res<Option<String>> {
    if let Some((repo, base)) = git_repo(r)
        && let Some(branch) = &r.branch
        && let Some(head) = branch_head(repo, branch)?
    {
        check_own(repo, base, &head)?;
    }
    let c = check_command(cfg, r)?;
    for w in c.warnings {
        eprintln!("{BIN}: Warning: {w}");
    }
    Ok(c.run)
}

/// The repository of the job and its base (None when it is not a git repository).
fn git_repo(r: &JobFull) -> Option<(&Path, &str)> {
    let repo = r.repo.as_deref().map(Path::new).filter(|p| is_git(p))?;
    let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
    Some((repo, base))
}

/// The command that checks a change of the job's repository, whatever its tasks say.
pub struct CheckCommand {
    /// `[check] run` of the default branch, else verify_full of the user's config
    pub run: Option<String>,
    /// the warnings of the file, without a leading "Warning:"
    pub warnings: Vec<String>,
}

/// Reads [`CheckCommand`]. Prints nothing and does not look at the job's own change ([`integration_run`] does both).
pub fn check_command(cfg: &Config, r: &JobFull) -> Res<CheckCommand> {
    let user = cfg.verify_full(&r.project).map(str::to_string);
    let Some((repo, base)) = git_repo(r) else {
        return Ok(CheckCommand {
            run: user,
            warnings: Vec::new(),
        });
    };
    let (run, warnings) = match on_default_branch(repo, base)? {
        DefaultFile::Absent => (None, Vec::new()),
        DefaultFile::Read { file, warnings, .. } => (file.run, warnings),
        DefaultFile::Unreadable { commit, why } => (
            None,
            vec![format!(
                "{REPO_FILE} of the default branch cannot be read at {commit} ({why}), nor can an earlier version; [check] run is not used"
            )],
        ),
    };
    Ok(CheckCommand {
        run: run.or(user),
        warnings,
    })
}

/// Fails when the change up to `head` touches the file and leaves it broken or with an unknown key. A fault that was
/// there before the change is not the change's.
fn check_own(repo: &Path, base: &str, head: &str) -> Res<()> {
    let Some(text) = text_at(repo, head)? else {
        return Ok(());
    };
    let from = merge_base(repo, &base_ref(repo, base)?, head)?;
    if text_at(repo, &from)?.as_ref() == Some(&text) {
        return Ok(());
    }
    let fault = match parse(&text) {
        Err(f) => Some(f),
        Ok(p) => p.unknown.into_iter().next(),
    };
    match fault {
        None => Ok(()),
        Some(f) => Err(Fail::new(
            Code::Guard,
            format!(
                "{REPO_FILE} of this change is wrong: {} (the integration verify did not run)",
                f.shown()
            ),
            format!(
                "{}. Fix it in a worker task, then {BIN} merge <task> and run the same command again",
                f.fix
            ),
        )),
    }
}

fn merge_base(dir: &Path, base: &str, head: &str) -> Res<String> {
    let r = git_ok(dir, &["merge-base", base, head], "merge-base")?;
    Ok(r.stdout.trim().to_string())
}

// ---------------------------------------------------------------- what a change hits

/// An ask that a change hits, and the changed paths that hit it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit<'a> {
    pub ask: &'a Ask,
    pub paths: Vec<String>,
}

/// `git diff` for [`hits`], whatever the user's config and the attributes in the change say. A rename is a removed and an
/// added path, so both paths count and a file moved into a path counts with all its lines.
const DIFF: [&str; 7] = [
    "diff",
    "--no-renames",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--ignore-submodules=none",
    "--text",
];

/// The asks that the change from the merge-base of `base` and `head` to `head` hits.
pub fn hits<'a>(asks: &'a [Ask], dir: &Path, base: &str, head: &str) -> Res<Vec<Hit<'a>>> {
    let from = merge_base(dir, base, head)?;
    let args = [&DIFF[..], &["--name-only", "-z", &from, head]].concat();
    let names = git_ok(dir, &args, "diff")?.stdout;
    let changed: Vec<&str> = names.split('\0').filter(|p| !p.is_empty()).collect();
    let mut out = Vec::new();
    for ask in asks {
        let mut paths = Vec::new();
        for p in changed.iter().filter(|p| ask.paths.matches(p)) {
            if ask.added.is_empty() || adds(dir, &from, head, p, &ask.added)? {
                paths.push(p.to_string());
            }
        }
        if !paths.is_empty() {
            out.push(Hit { ask, paths });
        }
    }
    Ok(out)
}

/// Whether a line added to `path` contains one of `texts`.
fn adds(dir: &Path, from: &str, head: &str, path: &str, texts: &[String]) -> Res<bool> {
    let spec = format!(":(top,literal){path}");
    let args = [&DIFF[..], &["-U0", from, head, "--", &spec]].concat();
    let diff = git_ok(dir, &args, "diff")?.stdout;
    // the `+++` line of a file's head is not an added line; the lines after its first `@@` are
    let mut in_hunk = false;
    for l in diff.lines() {
        if l.starts_with("diff --git ") {
            in_hunk = false;
        } else if l.starts_with("@@") {
            in_hunk = true;
        } else if in_hunk
            && let Some(a) = l.strip_prefix('+')
            && texts.iter().any(|t| a.contains(t.as_str()))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

// ---------------------------------------------------------------- a change of the file itself

/// What a change does to `bnt.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnChange {
    /// the same, or only more `[[ask]]`
    SameOrAddsAsk,
    /// the reasons to ask the user before the merge (at least one)
    Ask(Vec<String>),
}

/// Compares the file at the merge-base of `base` and `head` with the one at `head`.
pub fn own_change(dir: &Path, base: &str, head: &str) -> Res<OwnChange> {
    let old = text_at(dir, &merge_base(dir, base, head)?)?;
    let new = text_at(dir, head)?;
    let reasons = compare(old.as_deref(), new.as_deref());
    Ok(if reasons.is_empty() {
        OwnChange::SameOrAddsAsk
    } else {
        OwnChange::Ask(reasons)
    })
}

/// The reasons to ask about a change from `old` to `new` (None: no file).
fn compare(old: Option<&str>, new: Option<&str>) -> Vec<String> {
    let (old, new) = match (old, new) {
        (old, new) if old == new => return Vec::new(),
        (None, _) => return vec![format!("{REPO_FILE} is placed for the first time")],
        (_, None) => return vec![format!("{REPO_FILE} is removed")],
        (Some(old), Some(new)) => (parse(old), parse(new)),
    };
    let (old, new) = match (old, new) {
        (Ok(old), Ok(new)) => (old, new),
        (old, new) => {
            let cannot =
                |f: Fault, at: &str| format!("{REPO_FILE} {at} cannot be read ({})", f.shown());
            return [
                old.err().map(|f| cannot(f, "before the change")),
                new.err().map(|f| cannot(f, "after the change")),
            ]
            .into_iter()
            .flatten()
            .collect();
        }
    };
    let mut out = Vec::new();
    for (ask, raw) in old.file.asks.iter().zip(&old.raw_asks) {
        if !new.raw_asks.contains(raw) {
            let how = if new.file.asks.iter().any(|a| a.name == ask.name) {
                "changed"
            } else {
                "removed"
            };
            out.push(format!("[[ask]] {} is {how}", inline(&ask.name)));
        }
    }
    let keys: BTreeSet<&(String, String)> = old.rest.keys().chain(new.rest.keys()).collect();
    for k in keys {
        let how = match (old.rest.get(k), new.rest.get(k)) {
            (a, b) if a == b => continue,
            (None, _) => "added",
            (_, None) => "removed",
            _ => "changed",
        };
        let (table, key) = (inline(&k.0), inline(&k.1));
        out.push(if table.is_empty() {
            format!("{key} is {how}")
        } else {
            format!("[{table}] {key} is {how}")
        });
    }
    out
}
