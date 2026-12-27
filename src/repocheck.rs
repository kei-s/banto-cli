//! Whether the repository of a job has a check of its own ([`own_check`]), and the rule that goes by it
//! ([`refuse_no_review`]): without one, nothing but a task's VERIFY (which the lead writes) looks at a change, so the
//! reviewer looks at every task. It is judged once, when the review of a task is written in the ledger; the gates read
//! the ledger's value. The reads run git and gh, so call it outside a ledger transaction.

use std::path::Path;

use serde_json::Value;

use crate::branchrule::GithubRepo;
use crate::config::Config;
use crate::env::Env;
use crate::error::Res;
use crate::ext::gh;
use crate::external::inline;
use crate::names::{BIN, REPO_FILE};
use crate::records::JobFull;
use crate::repofile;

/// The rule type GitHub gives the status checks that a ruleset requires.
const REQUIRED_CHECKS: &str = "required_status_checks";

/// What checks a change of the repository besides the VERIFY of its task.
#[derive(Debug, Clone, PartialEq, Eq)]
enum OwnCheck {
    Yes,
    /// nothing found; `github` says what GitHub gave (one line)
    No {
        github: String,
    },
}

/// Why a task of the job may not go without a review: one line with the reason and one with the fix. None when it may:
/// the repository has a check of its own, or the job merges into no branch of a repository.
pub fn refuse_no_review(
    cfg: &Config,
    env: &Env,
    r: &JobFull,
    task: &str,
) -> Res<Option<(String, String)>> {
    if r.branch.is_none() || crate::flow::is_nogit_machine(r) {
        return Ok(None);
    }
    let OwnCheck::No { github } = own_check(cfg, env, r)? else {
        return Ok(None);
    };
    Ok(Some((
        format!(
            "the repository has no check of its own ({REPO_FILE} of the default branch has no [check] run; {github}), so the reviewer looks at every task"
        ),
        format!(
            "put [check] run in {REPO_FILE} on the default branch, or require a CI check on {} on GitHub, then {BIN} task {task} --review no",
            base(r)
        ),
    )))
}

fn base(r: &JobFull) -> &str {
    r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT)
}

/// Whether the repository has a check of its own: the command of the integration verify, else a status check that GitHub
/// requires on the job's base. GitHub is asked only when there is no command; what cannot be read there is no check.
fn own_check(cfg: &Config, env: &Env, r: &JobFull) -> Res<OwnCheck> {
    if repofile::check_command(cfg, r)?.run.is_some() {
        return Ok(OwnCheck::Yes);
    }
    let base = base(r);
    let read = r
        .repo
        .as_deref()
        .ok_or_else(|| "the job has no repository".to_string())
        .and_then(|repo| github_requires(Path::new(repo), base, env));
    Ok(match read {
        Ok(true) => OwnCheck::Yes,
        Ok(false) => OwnCheck::No {
            github: format!("GitHub requires no status check on {base}"),
        },
        Err(why) => OwnCheck::No {
            github: format!(
                "whether GitHub requires a status check on {base} could not be read: {}",
                inline(&why)
            ),
        },
    })
}

/// Whether GitHub requires a status check on `branch`, by a ruleset or by the classic branch protection (two GETs at
/// most). One of them that says yes is enough, whatever happened to the other; no needs both.
fn github_requires(repo: &Path, branch: &str, env: &Env) -> Result<bool, String> {
    let GithubRepo { owner, name } = crate::branchrule::github_origin(repo)?;
    let gh = gh::gh_bin(env).map_err(|f| f.msg)?;
    let branch = path_segment(branch);
    let get = |path: &str| gh::api_get(&gh, repo, path).map_err(|f| f.msg);
    let rules = get(&format!(
        "repos/{owner}/{name}/rules/branches/{branch}?per_page=100"
    ))
    .and_then(|t| rules_require(&t));
    if rules == Ok(true) {
        return Ok(true);
    }
    let classic =
        get(&format!("repos/{owner}/{name}/branches/{branch}")).and_then(|t| branch_requires(&t));
    if classic == Ok(true) {
        return Ok(true);
    }
    rules.and(classic)
}

/// A branch name as one segment of a URL path.
fn path_segment(branch: &str) -> String {
    branch
        .bytes()
        .map(|b| match b {
            b if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) => char::from(b).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// Whether the output of `GET /repos/{owner}/{repo}/rules/branches/{branch}` (the active rules of the branch) requires a
/// status check.
fn rules_require(out: &str) -> Result<bool, String> {
    let bad = || "the rules of the branch are not readable".to_string();
    let rules: Vec<Value> = serde_json::from_str(out.trim()).map_err(|_| bad())?;
    for r in &rules {
        if r.get("type").and_then(Value::as_str).ok_or_else(bad)? == REQUIRED_CHECKS {
            let checks = r
                .pointer("/parameters/required_status_checks")
                .and_then(Value::as_array)
                .ok_or_else(bad)?;
            if !checks.is_empty() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Whether the output of `GET /repos/{owner}/{repo}/branches/{branch}` shows a classic protection that requires a status
/// check. A branch without one has `enabled` false, or an `enforcement_level` of `off`.
fn branch_requires(out: &str) -> Result<bool, String> {
    let bad = || "the protection of the branch is not readable".to_string();
    let v: Value = serde_json::from_str(out.trim()).map_err(|_| bad())?;
    if !v
        .get("protected")
        .and_then(Value::as_bool)
        .ok_or_else(bad)?
    {
        return Ok(false);
    }
    let p = v.get("protection").ok_or_else(bad)?;
    if !p.get("enabled").and_then(Value::as_bool).ok_or_else(bad)? {
        return Ok(false);
    }
    let Some(c) = p.get(REQUIRED_CHECKS) else {
        return Ok(false);
    };
    let level = c
        .get("enforcement_level")
        .and_then(Value::as_str)
        .ok_or_else(bad)?;
    let names = c
        .get("contexts")
        .and_then(Value::as_array)
        .ok_or_else(bad)?;
    Ok(level != "off" && !names.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_of_a_branch() {
        assert_eq!(rules_require("[]"), Ok(false));
        assert_eq!(rules_require(r#"[{"type":"deletion"}]"#), Ok(false));
        let rule = |checks: &str| {
            format!(
                r#"[{{"type":"deletion"}},{{"type":"required_status_checks","parameters":{{"strict_required_status_checks_policy":false,"required_status_checks":[{checks}]}}}}]"#
            )
        };
        assert_eq!(rules_require(&rule(r#"{"context":"test"}"#)), Ok(true));
        assert_eq!(rules_require(&rule("")), Ok(false));
        assert!(rules_require(r#"{"message":"Not Found"}"#).is_err());
        assert!(rules_require(r#"[{"type":"required_status_checks"}]"#).is_err());
    }

    #[test]
    fn classic_protection_of_a_branch() {
        let branch = |enabled: bool, level: &str, contexts: &str| {
            format!(
                r#"{{"name":"main","protected":true,"protection":{{"enabled":{enabled},"required_status_checks":{{"enforcement_level":"{level}","contexts":[{contexts}],"checks":[]}}}}}}"#
            )
        };
        assert_eq!(
            branch_requires(&branch(true, "non_admins", r#""test""#)),
            Ok(true)
        );
        assert_eq!(branch_requires(&branch(true, "off", "")), Ok(false));
        // protected by a ruleset only
        assert_eq!(branch_requires(&branch(false, "off", "")), Ok(false));
        assert_eq!(
            branch_requires(r#"{"name":"main","protected":false}"#),
            Ok(false)
        );
        assert!(branch_requires(r#"{"message":"Branch not found"}"#).is_err());
        assert!(branch_requires(r#"{"protected":true}"#).is_err());
    }

    #[test]
    fn a_branch_name_is_one_path_segment() {
        assert_eq!(path_segment("release/1.x"), "release%2F1.x");
        assert_eq!(path_segment("a#b?c"), "a%23b%3Fc");
    }
}
