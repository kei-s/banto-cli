//! `bnt branch-rule <repo>` (anyone, read-only): reads the branch rule files of a repository and the branch name
//! patterns of its GitHub rulesets (GET only), and prints them in fixed lines (src/branchrule.rs).

use std::path::{Path, PathBuf};

use crate::branchrule::{self, GithubRepo, NamePattern, Patterns};
use crate::ctx::Args;
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::ext::{gh, git};
use crate::names::{BIN, BRANCH_RULE_CMD};

pub(super) fn cmd_branch_rule(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!("{BIN} {BRANCH_RULE_CMD} <repo>");
    let a = Args::parse(rest, &[], &[], &usage)?;
    let repo = match a.pos.as_slice() {
        [r] => PathBuf::from(r),
        _ => return Err(Fail::usage("give one <repo>", usage)),
    };
    if !repo.is_dir() || !git::is_git(&repo) {
        return Err(Fail::usage(
            format!("{} is not the top of a git repository", repo.display()),
            format!("{usage} (the folder of the local clone)"),
        ));
    }
    let files = branchrule::files_to_read(|p| std::fs::read_to_string(repo.join(p)).ok());
    let rules = branchrule::naming_lines(files.iter().flat_map(branchrule::rule_lines).collect());
    let patterns = match read_patterns(&repo, env) {
        Ok(ps) => Patterns::Read(ps),
        Err(why) => Patterns::Unknown(why),
    };
    for line in branchrule::report_lines(&rules, &patterns) {
        println!("{line}");
    }
    Ok(())
}

/// The branch name patterns of every ruleset of the repository's GitHub origin, read with GET through gh.
fn read_patterns(repo: &Path, env: &Env) -> Result<Vec<NamePattern>, String> {
    let r = git::git(repo, &["remote", "get-url", "origin"]).map_err(|f| f.msg)?;
    if !r.ok() {
        return Err("no origin remote".into());
    }
    let url = r.stdout;
    let GithubRepo { owner, name } =
        branchrule::github_repo(&url).ok_or("the origin is not on GitHub")?;
    let gh = gh::gh_bin(env).map_err(|f| f.msg)?;
    let get = |path: &str| {
        gh::gh_ok(&gh, &["api", "--method", "GET", path], repo, "api")
            .map(|r| r.stdout)
            .map_err(|f| f.msg)
    };
    let base = format!("repos/{owner}/{name}/rulesets");
    let mut out = Vec::new();
    for id in branchrule::ruleset_ids(&get(&format!("{base}?per_page=100"))?)? {
        out.extend(branchrule::name_patterns(&get(&format!("{base}/{id}"))?)?);
    }
    Ok(out)
}
