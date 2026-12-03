//! `bnt branch-rule <repo>`: the branch rule lines of a throwaway repository's docs and the branch name patterns of
//! its GitHub rulesets, read through a fake gh (`BANTO_GH_BIN`) that logs its arguments.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::PathBuf;

use banto_cli::names;
use common::*;

/// A sandbox with a git repository `repo` (no commits) holding `files`, and `origin` set when given.
fn repo_with(files: &[(&str, &str)], origin: Option<&str>) -> (Sandbox, PathBuf) {
    let s = Sandbox::new();
    let repo = s.dir.join("repo");
    init_repo(&s.dir, &path_with_git(), &repo, "main");
    for (path, text) in files {
        let p = repo.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    if let Some(url) = origin {
        git_in(
            &s.dir,
            &path_with_git(),
            &repo,
            &["remote", "add", "origin", url],
        );
    }
    (s, repo)
}

/// A fake gh: `api` of the rulesets list prints `list`, `api` of one ruleset prints `one`; it exits `code` and writes
/// each call's arguments to `gh-calls.log`.
fn fake_gh(s: &Sandbox, list: &str, one: &str, code: i32) {
    let path = s.dir.join("fake-gh");
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> \"${{0%/*}}/gh-calls.log\"\n[ {code} = 0 ] || {{ echo 'HTTP 502: bad gateway' >&2; exit {code}; }}\ncase \"$*\" in\n  *rulesets/*) echo '{one}' ;;\n  *rulesets*) echo '{list}' ;;\n  *) exit 9 ;;\nesac\n"
    );
    std::fs::write(&path, script).unwrap();
    make_executable(&path);
}

fn branch_rule(s: &Sandbox, repo: &std::path::Path) -> Out {
    let mut c = s.cmd();
    c.env("PATH", path_with_git());
    use_tool(&mut c, Tool::Gh, s.dir.join("fake-gh"));
    run(c.arg(names::BRANCH_RULE_CMD).arg(repo), None)
}

fn lines(o: &Out) -> Vec<String> {
    o.stdout.lines().map(str::to_string).collect()
}

const AGENTS: &str = "# Repo\n\n## Branches\n\n- Name it `<type>/<short-topic>` in kebab case.\n\n## Tests\n\nRun them.\n";

#[test]
fn a_rule_line_of_agents_md_is_shown_with_its_place() {
    let (s, repo) = repo_with(&[("AGENTS.md", AGENTS)], None);
    let o = branch_rule(&s, &repo);
    o.ok();
    let l = lines(&o);
    assert_eq!(
        &l[..2],
        [
            "Rule-source: AGENTS.md:5",
            "Rule: - Name it `<type>/<short-topic>` in kebab case."
        ]
    );
    assert!(l[2].starts_with("Pattern: unknown ("), "{l:?}");
    assert_eq!(l[3], "Default: banto/<theme>");
    assert_eq!(l.len(), 4, "{l:?}");
}

#[test]
fn a_repo_without_a_rule_says_none() {
    let (s, repo) = repo_with(&[("AGENTS.md", "# Repo\n\nRun the tests.\n")], None);
    let o = branch_rule(&s, &repo);
    o.ok();
    assert_eq!(lines(&o)[0], "Rule: none");
}

#[test]
fn an_import_of_agents_md_in_claude_md_is_read_once() {
    let (s, repo) = repo_with(
        &[
            ("AGENTS.md", AGENTS),
            ("CLAUDE.md", "@AGENTS.md\n\nMore notes.\n"),
        ],
        None,
    );
    let o = branch_rule(&s, &repo);
    o.ok();
    let sources: Vec<String> = lines(&o)
        .into_iter()
        .filter(|l| l.starts_with("Rule-source: "))
        .collect();
    assert_eq!(sources, ["Rule-source: AGENTS.md:5"]);
}

#[test]
fn an_import_from_claude_md_is_read_after_it() {
    let (s, repo) = repo_with(
        &[
            ("CLAUDE.md", "See @docs/rules.md\n"),
            ("docs/rules.md", "Use a feature branch per change.\n"),
        ],
        None,
    );
    let o = branch_rule(&s, &repo);
    o.ok();
    assert_eq!(lines(&o)[0], "Rule-source: docs/rules.md:1");
}

#[test]
fn a_branch_name_pattern_of_the_rulesets_is_shown() {
    let (s, repo) = repo_with(&[], Some("https://github.com/acme/tool.git"));
    fake_gh(
        &s,
        r#"[{"id":42,"name":"names"}]"#,
        r#"{"id":42,"rules":[{"type":"deletion"},{"type":"branch_name_pattern","parameters":{"operator":"starts_with","pattern":"feat/","negate":false}}]}"#,
        0,
    );
    let o = branch_rule(&s, &repo);
    o.ok();
    assert_eq!(
        lines(&o),
        [
            "Rule: none",
            "Pattern: starts_with feat/",
            "Default: banto/<theme>"
        ]
    );
    // only reads: every call is a GET of the rulesets of acme/tool
    let calls = std::fs::read_to_string(s.dir.join("gh-calls.log")).unwrap();
    let calls: Vec<&str> = calls.lines().collect();
    assert_eq!(
        calls,
        [
            "api --method GET repos/acme/tool/rulesets?per_page=100",
            "api --method GET repos/acme/tool/rulesets/42"
        ]
    );
}

#[test]
fn no_rulesets_is_pattern_none() {
    let (s, repo) = repo_with(&[], Some("git@github.com:acme/tool.git"));
    fake_gh(&s, "[]", "{}", 0);
    let o = branch_rule(&s, &repo);
    o.ok();
    assert_eq!(lines(&o)[1], "Pattern: none");
}

#[test]
fn a_failing_gh_is_pattern_unknown_and_exit_0() {
    let (s, repo) = repo_with(
        &[("AGENTS.md", AGENTS)],
        Some("https://github.com/acme/tool"),
    );
    fake_gh(&s, "[]", "{}", 1);
    let o = branch_rule(&s, &repo);
    o.ok();
    let l = lines(&o);
    assert_eq!(l[0], "Rule-source: AGENTS.md:5");
    assert!(
        l[2].starts_with("Pattern: unknown (") && l[2].contains("HTTP 502"),
        "{l:?}"
    );
}

#[test]
fn only_the_naming_lines_are_shown_when_there_are_some() {
    let agents = "# Repo\n\n## Branches, commits and pull requests\n\n- Work on a branch, never on `main`. Name it `<type>/<short-topic>` in kebab case.\n- Commit messages follow Conventional Commits: `<type>: <summary>`.\n- Commit with your GitHub noreply address.\n- One topic per PR.\n- `main` only takes changes through PRs whose CI passes.\n\n## Tests\n\nRun them.\n";
    let (s, repo) = repo_with(&[("AGENTS.md", agents)], None);
    let o = branch_rule(&s, &repo);
    o.ok();
    let rules: Vec<String> = lines(&o)
        .into_iter()
        .filter(|l| l.starts_with("Rule"))
        .collect();
    assert_eq!(
        rules,
        [
            "Rule-source: AGENTS.md:5",
            "Rule: - Work on a branch, never on `main`. Name it `<type>/<short-topic>` in kebab case."
        ]
    );
}

#[test]
fn every_candidate_is_shown_when_none_is_a_naming_line() {
    let agents = "# Repo\n\n## Branches\n\n- Work on a feature branch.\n- Rebase before merging.\n";
    let (s, repo) = repo_with(&[("AGENTS.md", agents)], None);
    let o = branch_rule(&s, &repo);
    o.ok();
    let rules: Vec<String> = lines(&o)
        .into_iter()
        .filter(|l| l.starts_with("Rule"))
        .collect();
    assert_eq!(
        rules,
        [
            "Rule-source: AGENTS.md:5",
            "Rule: - Work on a feature branch.",
            "Rule-source: AGENTS.md:6",
            "Rule: - Rebase before merging."
        ]
    );
}
