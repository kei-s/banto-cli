//! The reach check of `post final`: when the integration branch of a job adds a row to the feature table
//! (`names::REACH_TABLE_FILE`) that the current config does not reach, a final without a decision about the setting
//! needed in production is refused. The test repo holds a file that stands for the table; hc is a fake.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use banto_cli::names;
use common::*;

const INT: &str = "banto/demo-x";
const TEST_PATH: &str = "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin";

fn git(dir: &Path, args: &[&str]) -> String {
    let mut a = vec!["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    a.extend_from_slice(args);
    git_in(dir, TEST_PATH, dir, &a)
}

const NAMES_RS: &str = "pub const REACH_VERIFY_SLOTS: &str = \"verify-slots\";\n";

/// A file that stands for the feature table (`rows` are Feature rows).
fn table(rows: &str) -> String {
    format!("use crate::names;\n\npub const FEATURES: &[Feature] = &[\n{rows}];\n")
}

const SLOTS_ROW: &str = "    Feature {\n        id: names::REACH_VERIFY_SLOTS,\n        name: \"VERIFY slots\",\n        flag: false,\n        need: \"[limits] verify_slots = 1 or more\",\n    },\n";

/// The job's repo (kind repo): an empty table on main, and the VERIFY slots row (id verify-slots) on the integration branch.
fn lab() -> Sandbox {
    let s = Sandbox::new();
    s.hc();
    run(s.banto().args(["banto", "register"]), None).ok();
    run(
        s.dev().args(["dev", "seed-job", JOB, "--kind", "repo"]),
        None,
    )
    .ok();
    s.bind(JOB, "lead", None, BIND, Some(SID));
    let repo: PathBuf = s.dir.join("repo");
    init_repo(&repo, TEST_PATH, &repo, "main");
    let table_path = repo.join(names::REACH_TABLE_FILE);
    fs::create_dir_all(table_path.parent().unwrap()).unwrap();
    fs::write(repo.join(names::REACH_NAMES_FILE), NAMES_RS).unwrap();
    fs::write(&table_path, table("")).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    git(&repo, &["checkout", "-q", "-b", INT]);
    fs::write(&table_path, table(SLOTS_ROW)).unwrap();
    git(&repo, &["commit", "-q", "-am", "add VERIFY slots"]);
    git(&repo, &["checkout", "-q", "main"]);
    s.db()
        .execute(
            "UPDATE jobs SET repo=?1, branch=?2, base='main' WHERE name=?3",
            rusqlite::params![repo.display().to_string(), INT, JOB],
        )
        .unwrap();
    s
}

fn post_final(s: &Sandbox, body: &str) -> Out {
    run(s.lead().args(["post", "final"]), Some(body))
}

fn posted(o: &Out) -> bool {
    (o.code == 0 || o.code == 6) && o.stdout.contains(names::POSTED_MARK)
}

/// A final with one decision about the setting for VERIFY slots in production.
fn final_with_slots_decision() -> String {
    "## Decision 1: VERIFY slots setting\n- Decide: whether to put [limits] verify_slots = 1 to use VERIFY slots in production\n- Options: put it / install with it off by default (put it in a later job)\n- Recommend: install with it off by default (put it in a later job)\n- Why: before the trial run\n- If not chosen: install with it off\n- Approval: none\n\n## History\ntests passed\n".to_string()
}

#[test]
fn post_final_refuses_unreachable_added_feature_without_decision_then_passes_with_it() {
    let s = lab();
    let o = post_final(&s, &decisions_body(1, true));
    o.fails(2);
    assert!(o.stderr.contains("VERIFY slots"), "{}", o.stderr);
    assert!(
        o.stderr.contains("[limits] verify_slots = 1 or more"),
        "{}",
        o.stderr
    );
    assert_eq!(s.state(JOB), "active");
    let o = post_final(&s, &final_with_slots_decision());
    assert!(posted(&o), "{}\n{}", o.stdout, o.stderr);
    assert_eq!(s.state(JOB), "awaiting_final");
}

#[test]
fn post_final_passes_without_decision_when_config_reaches_feature() {
    let s = lab();
    s.write_config("schema = 1\n\n[limits]\nverify_slots = 1\n");
    let o = post_final(&s, &decisions_body(1, true));
    assert!(posted(&o), "{}\n{}", o.stdout, o.stderr);
    assert_eq!(s.state(JOB), "awaiting_final");
}
