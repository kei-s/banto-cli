//! What a GitHub Actions workflow can do: the scopes it can write, the secrets it can read and the triggers that run it
//! with the rights of the base repository.

use std::collections::BTreeSet;
use std::fmt;

use super::hcl_value::Budget;
use super::yaml::{self, Yaml};
use super::{Hit, Kind, MAX_FILE, Visibility};

/// One thing that a workflow can do.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Power {
    Write {
        job: String,
        scope: String,
    },
    WriteAll {
        job: String,
    },
    /// A job without `permissions` gets the default of the repository.
    DefaultPermissions {
        job: String,
    },
    Secret(String),
    AllSecrets,
    Trigger(&'static str),
}

impl fmt::Display for Power {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Power::Write { job, scope } => write!(f, "job {job} can write {scope}"),
            Power::WriteAll { job } => write!(f, "job {job} can write everything"),
            Power::DefaultPermissions { job } => write!(
                f,
                "job {job} sets no permissions, so the default of the repository applies"
            ),
            Power::Secret(name) => write!(f, "reads the secret {name}"),
            Power::AllSecrets => f.write_str("reads every secret"),
            Power::Trigger(t) => write!(f, "runs on {t}, with the rights of the base repository"),
        }
    }
}

/// What a workflow file says.
#[derive(Default)]
struct Workflow {
    jobs: BTreeSet<String>,
    powers: BTreeSet<Power>,
}

/// The bytes that the rights of all jobs may take. The permissions at the top count again for every job.
const MAX_RIGHTS: usize = 8 << 20;

/// The triggers that run with secrets and a write token also for a change from outside.
const STRONG_TRIGGERS: [&str; 2] = ["pull_request_target", "workflow_run"];

/// The token that every job has anyway; `permissions` says what it can do.
const JOB_TOKEN: &str = "GITHUB_TOKEN";

pub(super) fn applies(path: &str) -> bool {
    path.strip_prefix(".github/workflows/")
        .is_some_and(|n| !n.contains('/') && (n.ends_with(".yml") || n.ends_with(".yaml")))
}

pub(super) fn hits(
    path: &str,
    old: Option<&str>,
    new: Option<&str>,
    visibility: Visibility,
) -> Vec<Hit> {
    let Some(now) = read(new.unwrap_or_default(), visibility) else {
        return vec![Hit::cannot_read(path)];
    };
    let old = old.unwrap_or_default();
    // what the old file could do is not known when it cannot be read: everything counts as new
    let before = read(old, visibility).unwrap_or_default();
    let default = |p: &Power| matches!(p, Power::DefaultPermissions { .. });
    let all_had_theirs = !before.powers.iter().any(default);
    now.powers
        .difference(&before.powers)
        .filter(|p| match p {
            // a new file without `permissions` takes nothing away. In a file that was there, the default is a change
            // for a job that had its permissions set, and for a new job when all the others had theirs set
            Power::DefaultPermissions { job } => {
                !old.trim().is_empty() && (all_had_theirs || before.jobs.contains(job))
            }
            _ => true,
        })
        .map(|p| Hit::new(Kind::Permission, path, &p.to_string()))
        .collect()
}

/// None when the file cannot be read as a workflow.
fn read(text: &str, visibility: Visibility) -> Option<Workflow> {
    if text.len() > MAX_FILE {
        return None;
    }
    let mut workflow = Workflow::default();
    let out = &mut workflow.powers;
    let doc = yaml::parse(text)?;
    let all = match &doc {
        Yaml::Null => return Some(workflow),
        Yaml::Map(_) => &doc,
        Yaml::Text(_) | Yaml::List(_) => return None,
    };
    for name in names(all.get("on")) {
        let strong = STRONG_TRIGGERS
            .iter()
            .find(|t| t.eq_ignore_ascii_case(name));
        out.extend(strong.map(|t| Power::Trigger(t)));
    }
    let jobs = match all.get("jobs") {
        Some(Yaml::Map(jobs)) => &jobs[..],
        Some(Yaml::Null) | None => &[],
        Some(Yaml::Text(_) | Yaml::List(_)) => return None,
    };
    let budget = Budget::new(MAX_RIGHTS);
    for (name, job) in jobs {
        let Yaml::Map(_) = job else { return None };
        let own = job.get("permissions").or_else(|| all.get("permissions"));
        permissions(name, own, visibility, &budget, out)?;
        workflow.jobs.insert(name.clone());
        if matches!(job.get("secrets"), Some(Yaml::Text(s)) if s.eq_ignore_ascii_case("inherit")) {
            out.insert(Power::AllSecrets);
        }
    }
    doc.each_text(&mut |t| secrets(t, out));
    Some(workflow)
}

/// The names in `on:`, in each of its forms (one name, a list, a map).
fn names(on: Option<&Yaml>) -> Vec<&str> {
    match on {
        Some(Yaml::Text(t)) => vec![t],
        Some(Yaml::List(l)) => l
            .iter()
            .filter_map(|v| match v {
                Yaml::Text(t) => Some(t.as_str()),
                Yaml::Null | Yaml::List(_) | Yaml::Map(_) => None,
            })
            .collect(),
        Some(Yaml::Map(m)) => m.iter().map(|(k, _)| k.as_str()).collect(),
        Some(Yaml::Null) | None => Vec::new(),
    }
}

/// Every value other than the known weak ones counts as a write. None when the budget is used up.
fn permissions(
    job: &str,
    p: Option<&Yaml>,
    visibility: Visibility,
    budget: &Budget,
    out: &mut BTreeSet<Power>,
) -> Option<()> {
    let job = job.to_string();
    match p {
        None | Some(Yaml::Null) => {
            out.insert(Power::DefaultPermissions { job });
        }
        Some(Yaml::Text(t)) if t == "read-all" => {}
        Some(Yaml::Text(_)) => {
            out.insert(Power::WriteAll { job });
        }
        Some(Yaml::Map(m)) => {
            for (scope, access) in m {
                let weak = matches!(access, Yaml::Text(a) if a == "read" || a == "none");
                let undoable = visibility == Visibility::OwnPrivate
                    && (scope == "issues" || scope == "pull-requests");
                if !weak && !undoable {
                    if !budget.spend(job.len() + scope.len() + 64) {
                        return None;
                    }
                    out.insert(Power::Write {
                        job: job.clone(),
                        scope: scope.clone(),
                    });
                }
            }
        }
        Some(Yaml::List(_)) => return None,
    }
    Some(())
}

/// Adds the secrets that the `${{ … }}` expressions of a value name.
fn secrets(text: &str, out: &mut BTreeSet<Power>) {
    let mut rest = text;
    while let Some(at) = rest.find("${{") {
        rest = expression(&rest[at + 3..], out);
    }
}

/// Reads one expression up to its `}}` and returns the text after it.
fn expression<'a>(text: &'a str, out: &mut BTreeSet<Power>) -> &'a str {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut rest = text;
    // whether the last sign was a dot, so that the next word is a property and not the context
    let mut property = false;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("}}") {
            return after;
        }
        if c == '\'' {
            // text; a doubled quote inside it reads as two texts
            rest = rest[1..].split_once('\'').map_or("", |(_, r)| r);
            property = false;
        } else if word(c) {
            let end = rest.find(|c| !word(c)).unwrap_or(rest.len());
            let (name, after) = rest.split_at(end);
            if !property && name.eq_ignore_ascii_case("secrets") {
                match secret_name(after.trim_start()) {
                    Some(n) if n.eq_ignore_ascii_case(JOB_TOKEN) => {}
                    Some(n) => {
                        out.insert(Power::Secret(n.to_ascii_uppercase()));
                    }
                    None => {
                        out.insert(Power::AllSecrets);
                    }
                }
            }
            rest = after;
            property = false;
        } else {
            if !c.is_whitespace() {
                property = c == '.';
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    rest
}

/// The name in `.NAME` or `['NAME']` right after `secrets`. None for any other use, which can reach all of them.
fn secret_name(after: &str) -> Option<&str> {
    if let Some(n) = after.strip_prefix('.') {
        let n = n.trim_start();
        let end = n
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(n.len());
        return Some(&n[..end]).filter(|n| !n.is_empty());
    }
    let n = after.strip_prefix('[')?.trim_start().strip_prefix('\'')?;
    let (name, close) = n.split_once('\'')?;
    close.trim_start().starts_with(']').then_some(name)
}
