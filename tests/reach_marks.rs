//! Every feature of the feature table (`banto_cli::reach`) has at least one test of its behavior with the default
//! config, found by a mark in the `.rs` files of `tests/`.
//!
//! - The mark is the line `// reach-default: <id>` above a test function (above `#[test]` and doc comments is fine).
//! - A feature id without a mark fails (with the files that set the feature's override variables, if any).
//! - A mark whose id is not in the table fails (a typo).
//! - A marked function that sets one of the feature's override variables fails (it is not a default-config test).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use banto_cli::{names, reach};

const MARK: &str = "// reach-default:";

struct Mark {
    file: String,
    line: usize,
    id: String,
    /// The code of the marked function, without line comments.
    body: String,
}

fn test_files() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let me = Path::new(file!()).file_name().unwrap().to_owned();
    let mut v: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .filter(|p| p.file_name() != Some(me.as_os_str()))
        .collect();
    v.sort();
    v
}

fn short(p: &Path) -> String {
    format!("tests/{}", p.file_name().unwrap().to_string_lossy())
}

/// The line without its `//` comment (a `//` inside a string literal is cut too; good enough for override names).
fn code_of(line: &str) -> &str {
    line.split("//").next().unwrap_or("")
}

fn marks_in(p: &Path, text: &str) -> Vec<Mark> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let Some(id) = l.trim_start().strip_prefix(MARK) else {
            continue;
        };
        // skip attributes, comments and further marks down to the fn line, then take the body up to the closing `}`
        let mut j = i + 1;
        while j < lines.len() {
            let t = lines[j].trim_start();
            if t.starts_with("fn ") || t.starts_with("pub fn ") {
                break;
            }
            assert!(
                t.starts_with("#[") || t.starts_with("//") || t.is_empty(),
                "{}:{}: the mark is not above a test function: {}",
                short(p),
                i + 1,
                lines[j]
            );
            j += 1;
        }
        assert!(
            j < lines.len(),
            "{}:{}: no function under the mark",
            short(p),
            i + 1
        );
        let mut body = String::new();
        for l in &lines[j..] {
            body.push_str(code_of(l));
            body.push('\n');
            if *l == "}" {
                break;
            }
        }
        out.push(Mark {
            file: short(p),
            line: i + 1,
            id: id.trim().to_string(),
            body,
        });
    }
    out
}

/// Whether `text` names the override variable with suffix `suffix`, in any form (`names::X`, `"BANTO_X"`,
/// `env_var("X")`).
fn uses_env(text: &str, suffix: &str) -> bool {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices(suffix).any(|(at, _)| {
        let before = &text[..at];
        let after = text[at + suffix.len()..].chars().next();
        let head_ok = before.chars().next_back().is_none_or(|c| !ident(c))
            || before.ends_with(names::ENV_PREFIX);
        head_ok && after.is_none_or(|c| !ident(c))
    })
}

#[test]
fn every_feature_has_a_default_config_test() {
    let files: Vec<(PathBuf, String)> = test_files()
        .into_iter()
        .map(|p| {
            let t = std::fs::read_to_string(&p).unwrap();
            (p, t)
        })
        .collect();
    let marks: Vec<Mark> = files.iter().flat_map(|(p, t)| marks_in(p, t)).collect();
    let mut bad = Vec::new();
    for m in &marks {
        match reach::find(&m.id) {
            None => bad.push(format!(
                "{}:{}: the mark's id {} is not in the table (src/reach.rs)",
                m.file, m.line, m.id
            )),
            Some(f) => {
                for env in f.env.iter().filter(|e| uses_env(&m.body, e)) {
                    bad.push(format!(
                        "{}:{}: the test of mark {} sets the override variable {} (not a default-config test; move the mark to a test that does not)",
                        m.file,
                        m.line,
                        m.id,
                        names::env_var(env)
                    ));
                }
            }
        }
    }
    for f in reach::features() {
        if marks.iter().any(|m| m.id == f.id) {
            continue;
        }
        let users: Vec<String> = files
            .iter()
            .filter(|(_, t)| f.env.iter().any(|e| uses_env(t, e)))
            .map(|(p, _)| short(p))
            .collect();
        let used = if users.is_empty() {
            String::new()
        } else {
            let vars: Vec<String> = f.env.iter().map(|e| names::env_var(e)).collect();
            format!(
                ". Files that test it with {}: {}",
                vars.join(", "),
                users.join(", ")
            )
        };
        bad.push(format!(
            "feature {} (id {}) has no default-config test{used}. Fix: write a test of the behavior through the command line without the override variables and without \"{}\" in config.toml, and put `{MARK} {}` above the function (docs/contributing/testing.md)",
            f.label(),
            f.id,
            f.need,
            f.id
        ));
    }
    assert!(bad.is_empty(), "test marks:\n{}", bad.join("\n"));
}
