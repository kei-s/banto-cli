//! git tools (`git -C <dir> …`, [`git`]).

use std::path::{Path, PathBuf};

use crate::error::{Code, Fail, Res};
use crate::ext::proc::{Ran, git_timeout, run_ext};

fn git_bin() -> PathBuf {
    PathBuf::from("git")
}

/// `git -C <dir> …`
pub fn git(dir: &Path, args: &[&str]) -> Res<Ran> {
    run_ext(&git_bin(), args, dir, git_timeout())
}

/// Runs git; a nonzero exit fails with exit 13 (`what` goes into the failure text).
pub fn git_ok(dir: &Path, args: &[&str], what: &str) -> Res<Ran> {
    let r = git(dir, args)?;
    if !r.ok() {
        return Err(Fail::new(
            Code::External,
            format!("git {what} failed: {}", r.why()),
            "read the git error, fix it, then run the same command again",
        ));
    }
    Ok(r)
}

/// Whether `dir` is the top of a git repository or worktree. A folder inside an outer repository (for example a test box
/// under target/tmp) is not taken as git.
pub fn is_git(dir: &Path) -> bool {
    git(dir, &["rev-parse", "--show-toplevel"]).is_ok_and(|r| {
        r.ok() && std::fs::canonicalize(r.stdout.trim()).ok() == std::fs::canonicalize(dir).ok()
    })
}

pub fn branch_head(repo: &Path, branch: &str) -> Res<Option<String>> {
    rev(repo, &format!("refs/heads/{branch}"))
}

/// The commit that `r` names in `dir` (None when it names none).
pub fn rev(dir: &Path, r: &str) -> Res<Option<String>> {
    let x = git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{r}^{{commit}}"),
        ],
    )?;
    Ok(x.ok().then(|| x.stdout.trim().to_string()))
}

pub fn is_ancestor(dir: &Path, a: &str, b: &str) -> Res<bool> {
    let r = git(dir, &["merge-base", "--is-ancestor", a, b])?;
    match r.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(Fail::new(
            Code::External,
            format!("git merge-base {a} {b} failed: {}", r.why()),
            "read the git error, fix it, then run the same command again",
        )),
    }
}

/// Whether two SHAs name the same commit (a short form of 7 or more characters matches by prefix).
pub fn same_sha(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || (a.len().min(b.len()) >= 7 && (a.starts_with(b) || b.starts_with(a)))
}

/// The default base for a new job without `--base`: the target of the repo's `refs/remotes/origin/HEAD` without
/// `origin/` (for example master), or [`crate::limits::BASE_DEFAULT`] when the repo is not git or has no readable
/// origin/HEAD.
pub fn default_base(repo: &Path) -> String {
    let prefix = format!("refs/remotes/{}/", crate::sync::REMOTE);
    git(repo, &["symbolic-ref", "--quiet", &format!("{prefix}HEAD")])
        .ok()
        .filter(Ran::ok)
        .and_then(|r| {
            r.stdout
                .trim()
                .strip_prefix(&prefix)
                .filter(|b| !b.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| crate::limits::BASE_DEFAULT.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha_compare() {
        assert!(same_sha("abcdef1234", "abcdef1234"));
        assert!(same_sha("abcdef1", "abcdef1234"));
        assert!(!same_sha("abcdef", "abcdef1234"));
        assert!(!same_sha("", ""));
        assert!(!same_sha("abcdef1234", "abcdef1235"));
    }
}
