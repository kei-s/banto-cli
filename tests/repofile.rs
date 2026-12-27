//! `bnt.toml` of a repository: which `[[ask]]` a change hits, and whether a change of the file itself only adds
//! `[[ask]]`. The two are functions of the crate that read a throwaway git repository. What the integration verify does
//! with the file is in tests/worker.rs and tests/sync.rs.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use banto_cli::names::{self, REPO_FILE};
use banto_cli::repofile::{self, DefaultFile, OwnChange};
use common::*;

/// Runs `body` in a child process of this test binary that has only a throwaway HOME, PATH and no config: the functions
/// under test start git in the environment of their process.
fn isolated(test: &str, body: impl FnOnce(&Path)) {
    const DIR: &str = "REPOFILE_TEST_DIR";
    if let Some(d) = std::env::var_os(DIR) {
        return body(Path::new(&d));
    }
    let s = Sandbox::new();
    let o = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env_clear()
        .env("HOME", &s.dir)
        .env("PATH", TEST_PATH)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(names::env_var("CONFIG"), "none")
        .env(DIR, &s.dir)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        o.status.success() && out.contains("1 passed"),
        "{out}\n{}",
        String::from_utf8_lossy(&o.stderr)
    );
}

fn git(repo: &Path, args: &[&str]) -> String {
    git_in(repo, TEST_PATH, repo, args)
}

/// Commits `files` (None removes one) on the current branch and returns the commit.
fn commit(repo: &Path, files: &[(&str, Option<&str>)]) -> String {
    for (f, text) in files {
        let p = repo.join(f);
        match text {
            Some(t) => {
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, t).unwrap();
            }
            None => fs::remove_file(p).unwrap(),
        }
    }
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "--allow-empty", "-m", "c"]);
    git(repo, &["rev-parse", "HEAD"])
}

/// A repository with `files` on main, checked out on a new branch `change`.
fn repo(dir: &Path, name: &str, files: &[(&str, Option<&str>)]) -> PathBuf {
    let r = dir.join(name);
    init_repo(&r, TEST_PATH, &r, "main");
    commit(&r, files);
    git(&r, &["checkout", "-q", "-b", "change"]);
    r
}

const ASKS: &str = r#"schema = 1
[[ask]]
name = "schema"
why = "it changes stored data"
paths = ["db/**", "*.sql"]
[[ask]]
name = "drop"
why = "it removes data"
paths = ["db/**"]
added = ["DROP TABLE", "TRUNCATE"]
"#;

/// The names of the asks of [`ASKS`] on main that `files` hit, each with its paths.
fn hit(
    dir: &Path,
    name: &str,
    base: &[(&str, Option<&str>)],
    files: &[(&str, Option<&str>)],
) -> Vec<(String, Vec<String>)> {
    let r = repo(dir, name, &[&[(REPO_FILE, Some(ASKS))], base].concat());
    let head = commit(&r, files);
    // main moves on: only the change counts, not what main got since
    git(&r, &["checkout", "-q", "main"]);
    commit(&r, &[("db/other.txt", Some("DROP TABLE x\n"))]);
    let DefaultFile::Read { file, .. } = repofile::on_default_branch(&r, "main").unwrap() else {
        panic!("not read");
    };
    repofile::hits(&file.asks, &r, "main", &head)
        .unwrap()
        .into_iter()
        .map(|h| (h.ask.name.clone(), h.paths))
        .collect()
}

fn want(v: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    v.iter()
        .map(|(n, p)| (n.to_string(), p.iter().map(|p| p.to_string()).collect()))
        .collect()
}

#[test]
fn an_ask_is_hit_by_a_changed_path_and_with_added_by_an_added_line_of_it() {
    isolated(
        "an_ask_is_hit_by_a_changed_path_and_with_added_by_an_added_line_of_it",
        |d| {
            let old = [("db/a.txt", Some("one\nDROP TABLE a\n"))];
            // a path outside the globs, even with the text
            let got = hit(d, "outside", &old, &[("src/a.rs", Some("DROP TABLE a\n"))]);
            assert_eq!(got, want(&[]));
            // the text was there before, and a removed line does not count
            let got = hit(
                d,
                "kept",
                &old,
                &[("db/a.txt", Some("two\nDROP TABLE a\n"))],
            );
            assert_eq!(got, want(&[("schema", &["db/a.txt"])]));
            let got = hit(d, "removed", &old, &[("db/a.txt", Some("one\n"))]);
            assert_eq!(got, want(&[("schema", &["db/a.txt"])]));
            // the text only in the name of the path
            let got = hit(d, "name", &old, &[("db/TRUNCATE.txt", Some("plain\n"))]);
            assert_eq!(got, want(&[("schema", &["db/TRUNCATE.txt"])]));
            // an added line
            let new = [
                ("db/a.txt", Some("one\nDROP TABLE a\nTRUNCATE b\n")),
                ("db/b c.txt", Some("plain\n")),
                ("top.sql", Some("DROP TABLE a\n")),
            ];
            assert_eq!(
                hit(d, "added", &old, &new),
                want(&[
                    ("schema", &["db/a.txt", "db/b c.txt", "top.sql"]),
                    ("drop", &["db/a.txt"]),
                ])
            );
        },
    );
}

/// A rename counts as both paths, and a file moved into the paths of an ask counts with all its lines
#[test]
fn an_ask_is_hit_by_both_paths_of_a_rename() {
    isolated("an_ask_is_hit_by_both_paths_of_a_rename", |d| {
        let text = Some("one\ntwo\nthree\nDROP TABLE a\n");
        let got = hit(
            d,
            "out",
            &[("db/a.txt", text)],
            &[("db/a.txt", None), ("src/a.txt", text)],
        );
        assert_eq!(got, want(&[("schema", &["db/a.txt"])]));
        let got = hit(
            d,
            "in",
            &[("src/a.txt", text)],
            &[("src/a.txt", None), ("db/a.txt", text)],
        );
        assert_eq!(
            got,
            want(&[("schema", &["db/a.txt"]), ("drop", &["db/a.txt"])])
        );
    });
}

/// A change cannot hide its added lines by marking the file as binary
#[test]
fn an_attribute_in_the_change_does_not_hide_added_lines() {
    isolated(
        "an_attribute_in_the_change_does_not_hide_added_lines",
        |d| {
            let r = repo(d, "attr", &[(REPO_FILE, Some(ASKS))]);
            let head = commit(
                &r,
                &[
                    (".gitattributes", Some("*.txt binary\n")),
                    ("db/a.txt", Some("DROP TABLE a\n")),
                ],
            );
            let DefaultFile::Read { file, .. } = repofile::on_default_branch(&r, "main").unwrap()
            else {
                panic!("not read");
            };
            let hits = repofile::hits(&file.asks, &r, "main", &head).unwrap();
            let names: Vec<&str> = hits.iter().map(|h| h.ask.name.as_str()).collect();
            assert_eq!(names, ["schema", "drop"]);
        },
    );
}

const FILE: &str = r#"schema = 1
[check]
run = "make test"
[[ask]]
name = "schema"
why = "it changes stored data"
paths = ["db/**"]
"#;
const MORE: &str = r#"[[ask]]
name = "api"
why = "others call it"
paths = ["api/**"]
"#;

#[test]
fn a_change_of_the_file_asks_unless_it_only_adds_asks() {
    isolated("a_change_of_the_file_asks_unless_it_only_adds_asks", |d| {
        let ask = |v: &[&str]| OwnChange::Ask(v.iter().map(|s| s.to_string()).collect());
        let cases: Vec<(&str, Option<String>, Option<String>, OwnChange)> = vec![
            ("none", None, None, OwnChange::SameOrAddsAsk),
            (
                "same",
                Some(FILE.into()),
                Some(FILE.into()),
                OwnChange::SameOrAddsAsk,
            ),
            // the new one goes first and a comment is added
            (
                "add",
                Some(FILE.into()),
                Some(format!(
                    "# note\n{}",
                    FILE.replacen("[[ask]]", &format!("{MORE}[[ask]]"), 1)
                )),
                OwnChange::SameOrAddsAsk,
            ),
            (
                "remove",
                Some(format!("{FILE}{MORE}")),
                Some(FILE.into()),
                ask(&["[[ask]] api is removed"]),
            ),
            (
                "narrow",
                Some(FILE.into()),
                Some(format!("{FILE}added = [\"DROP\"]\n")),
                ask(&["[[ask]] schema is changed"]),
            ),
            (
                "run",
                Some(FILE.into()),
                Some(FILE.replace("make test", "true") + MORE),
                ask(&["[check] run is changed"]),
            ),
            // a key this bnt does not know
            (
                "unknown",
                Some(FILE.into()),
                Some(FILE.replace("[check]\n", "[check]\nlater = 1\n")),
                ask(&["[check] later is added"]),
            ),
            // a table with nothing in it, unknown or known
            (
                "empty-gone",
                Some("schema = 1\n[deploy]\n".into()),
                Some("schema = 1\n".into()),
                ask(&["deploy is removed"]),
            ),
            (
                "empty-new",
                Some("schema = 1\n".into()),
                Some("schema = 1\n[check]\n".into()),
                ask(&["check is added"]),
            ),
            (
                "first",
                None,
                Some(FILE.into()),
                ask(&["bnt.toml is placed for the first time"]),
            ),
            (
                "gone",
                Some(FILE.into()),
                None,
                ask(&["bnt.toml is removed"]),
            ),
            (
                "broken",
                Some(FILE.into()),
                Some(FILE.replace("schema = 1", "schema = 2")),
                ask(&["bnt.toml after the change cannot be read (line 1: schema is not 1)"]),
            ),
        ];
        for (name, old, new, want) in cases {
            let start: Vec<_> = old.iter().map(|t| (REPO_FILE, Some(t.as_str()))).collect();
            let r = repo(d, name, &[&[("a", Some("a\n"))], &start[..]].concat());
            let change: Vec<_> = match (&old, &new) {
                (None, None) => Vec::new(),
                _ => vec![(REPO_FILE, new.as_deref())],
            };
            let head = commit(&r, &change);
            let got = repofile::own_change(&r, "main", &head).unwrap();
            assert_eq!(got, want, "{name}");
        }
    });
}

/// Only versions that the default branch itself had are used: not one from inside a merged branch
#[test]
fn without_a_readable_version_on_the_branch_the_file_is_unreadable() {
    isolated(
        "without_a_readable_version_on_the_branch_the_file_is_unreadable",
        |d| {
            let r = repo(d, "never", &[("a", Some("a\n"))]);
            commit(&r, &[(REPO_FILE, Some(FILE))]);
            commit(&r, &[(REPO_FILE, Some("schema = \n"))]);
            git(&r, &["checkout", "-q", "main"]);
            git(&r, &["merge", "-q", "--no-ff", "-m", "merge", "change"]);
            let merge = git(&r, &["rev-parse", "HEAD"]);
            match repofile::on_default_branch(&r, "main").unwrap() {
                DefaultFile::Unreadable { commit, .. } => assert_eq!(commit, merge),
                other => panic!("{other:?}"),
            }
        },
    );
}
