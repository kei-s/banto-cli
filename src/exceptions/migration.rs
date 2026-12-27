//! Statements that throw away the data of a database, on lines that a change adds to code.

use std::collections::HashMap;

use super::{Hit, Kind};

/// A verb and the objects that make it a loss of data. An ordinary DELETE is what programs do all day.
const LOSSES: [(&str, &[&str]); 2] = [
    ("DROP", &["TABLE", "COLUMN", "DATABASE"]),
    ("TRUNCATE", &["TABLE"]),
];

/// Folders and file names of documents and tests.
fn is_code(path: &str) -> bool {
    let mut parts: Vec<&str> = path.split('/').collect();
    let name = parts.pop().unwrap_or_default();
    let not_code = parts
        .iter()
        .any(|d| matches!(*d, "docs" | "doc" | "test" | "tests" | "testdata" | "spec"))
        || path.contains("_test.")
        || path.contains(".test.")
        || name.ends_with(".md");
    !not_code
}

pub(super) fn hits(path: &str, old: Option<&str>, new: Option<&str>) -> Option<Hit> {
    let new = new.filter(|_| is_code(path))?;
    // the lines that were there before, each with how often
    let mut before: HashMap<&str, usize> = HashMap::new();
    for l in old.unwrap_or_default().lines() {
        if loss(l).is_some() {
            *before.entry(l).or_default() += 1;
        }
    }
    new.lines().find_map(|l| {
        let what = loss(l)?;
        match before.get_mut(l) {
            Some(n) if *n > 0 => {
                *n -= 1;
                None
            }
            _ => Some(Hit::new(Kind::DataLoss, path, &format!("adds {what}"))),
        }
    })
}

fn loss(line: &str) -> Option<String> {
    let line = line.to_ascii_uppercase();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    for (verb, objects) in LOSSES {
        for (at, _) in line.match_indices(verb) {
            let rest = &line[at + verb.len()..];
            let next = rest.trim_start();
            if line[..at].ends_with(word) || next.len() == rest.len() {
                continue;
            }
            let object = objects
                .iter()
                .find(|o| next.strip_prefix(**o).is_some_and(|r| !r.starts_with(word)));
            if let Some(object) = object {
                return Some(format!("{verb} {object}"));
            }
        }
    }
    None
}
