//! The options of scripts/test-changed, run in a throwaway repository with a fake `mise` that records its calls:
//! --help and an unknown option start nothing.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use common::{Sandbox, init_repo, path_with_git};

/// The exit code of scripts/test-changed with `args` in an integration verify (which runs everything), and the calls
/// the fake mise got
fn run(args: &[&str]) -> (Option<i32>, Vec<String>) {
    let s = Sandbox::new();
    let git_path = path_with_git();
    let repo = s.dir.join("repo");
    init_repo(&s.dir, &git_path, &repo, "main");

    let bin = s.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = s.dir.join("mise.log");
    let mise = bin.join("mise");
    std::fs::write(
        &mise,
        format!("#!/bin/sh\necho \"$*\" >>'{}'\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&mise, std::fs::Permissions::from_mode(0o755)).unwrap();

    let o = Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/test-changed"))
        .env_clear()
        .env("HOME", &s.dir)
        .env("PATH", format!("{}:{git_path}", bin.display()))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("BANTO_VERIFY_SCOPE", "integration")
        .current_dir(&repo)
        .args(args)
        .output()
        .unwrap();
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    (o.status.code(), calls.lines().map(String::from).collect())
}

#[test]
fn help_and_unknown_options_start_nothing() {
    assert_eq!(run(&["--help"]), (Some(0), vec![]));
    assert_eq!(run(&["-h"]), (Some(0), vec![]));
    assert_eq!(run(&["--bogus"]), (Some(2), vec![]));
    assert_eq!(run(&["main", "--bogus"]), (Some(2), vec![]));
}

/// Without an option the checks start (and the fake mise does record a call)
#[test]
fn no_option_runs_the_checks() {
    assert_eq!(run(&[]), (Some(0), vec!["run ci".to_string()]));
    assert_eq!(run(&["main"]), (Some(0), vec!["run ci".to_string()]));
}
