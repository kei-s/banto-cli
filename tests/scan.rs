//! scripts/scan on a throwaway repository with one hit of each personal-data check and of the commit email check.
//! gitleaks and trufflehog are fakes that find nothing; git, sed and grep are the real ones.
//! The scan's output must name the place of each hit (file:line, the short SHA and the field) and never the value,
//! because the CI logs of a public repository can be read by anyone.
//! The values are put together at run time, so that the scan of this repository does not find them in this file.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{Sandbox, git_in, init_repo, make_executable, path_with_git};

/// The values the scan must find: (file, its text, the place the output names, the value it must not print)
fn hits() -> Vec<(&'static str, String, &'static str, String)> {
    let home = format!("/{}/pat/project", "Users");
    let email = personal_email();
    let owner = concat!("kei", "-s").to_string();
    let token = format!("ghp{}{}", "_", "a1".repeat(12));
    vec![
        ("a.txt", format!("one\n{home}\n"), "a.txt:2", home),
        ("b.txt", format!("write to {email}\n"), "b.txt:1", email),
        ("c.txt", format!("one\ntwo\nby {owner}\n"), "c.txt:3", owner),
        ("d.txt", format!("{token}\n"), "d.txt:1", token),
    ]
}

/// An address that is neither a GitHub noreply address nor one of the example domains the scan lets through
/// (home.arpa is reserved for home networks, RFC 8375, so it is no one's address)
fn personal_email() -> String {
    format!("pat.doe{}mail.home.arpa", "@")
}

struct Scan {
    s: Sandbox,
    path: String,
}

impl Scan {
    /// The repository `repo/` with the files of [`hits`] in one commit, whose author, committer and user.email are
    /// [`personal_email`], and the fakes of gitleaks and trufflehog in `bin/`
    fn new() -> Scan {
        let s = Sandbox::new();
        let bin = s.dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for tool in ["gitleaks", "trufflehog"] {
            std::fs::write(bin.join(tool), "#!/bin/sh\nexit 0\n").unwrap();
            make_executable(&bin.join(tool));
        }
        let path = format!("{}:{}", bin.display(), path_with_git());
        let sc = Scan { s, path };
        let repo = sc.repo();
        init_repo(&sc.s.dir, &sc.path, &repo, "main");
        git_in(
            &sc.s.dir,
            &sc.path,
            &repo,
            &["config", "user.email", &personal_email()],
        );
        for (file, text, _, _) in hits() {
            std::fs::write(repo.join(file), text).unwrap();
        }
        git_in(&sc.s.dir, &sc.path, &repo, &["add", "."]);
        git_in(&sc.s.dir, &sc.path, &repo, &["commit", "-q", "-m", "one"]);
        sc
    }

    fn repo(&self) -> PathBuf {
        self.s.dir.join("repo")
    }

    fn short_sha(&self) -> String {
        git_in(
            &self.s.dir,
            &self.path,
            &self.repo(),
            &["rev-parse", "--short", "HEAD"],
        )
    }

    /// scripts/scan of this source tree, run in the repository with `env` added
    fn run(&self, env: &[(&str, &str)]) -> Output {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/scan");
        let mut c = Command::new("bash");
        c.env_clear()
            .env("HOME", &self.s.dir)
            .env("PATH", &self.path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(self.repo())
            .arg(script);
        for (k, v) in env {
            c.env(k, v);
        }
        c.output().unwrap()
    }
}

fn output_text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// Every check fails the scan and names each place, and no value is in the output: not by default, and not on CI
/// even when the values are asked for
#[test]
fn scan_names_the_places_and_never_the_values() {
    let sc = Scan::new();
    let sha = sc.short_sha();
    for env in [&[][..], &[("BANTO_SCAN_SHOW", "1"), ("CI", "true")][..]] {
        let o = sc.run(env);
        let out = output_text(&o);
        assert_eq!(o.status.code(), Some(1), "{env:?}: {out}");
        let lines: Vec<&str> = out.lines().collect();
        for (_, _, place, value) in hits() {
            assert!(
                !out.contains(&value),
                "{env:?}: the value is printed: {out}"
            );
            assert!(lines.contains(&place), "{env:?}: no {place} in: {out}");
        }
        for field in ["author", "committer"] {
            let place = format!("{sha} {field}");
            assert!(
                lines.contains(&place.as_str()),
                "{env:?}: no {place} in: {out}"
            );
        }
        assert!(lines.contains(&"user.email"), "{env:?}: {out}");
    }
}

/// On the developer's machine (no CI), BANTO_SCAN_SHOW=1 prints the values, with the same exit
#[test]
fn scan_shows_the_values_only_when_asked_off_ci() {
    let sc = Scan::new();
    let o = sc.run(&[("BANTO_SCAN_SHOW", "1")]);
    let out = output_text(&o);
    assert_eq!(o.status.code(), Some(1), "{out}");
    for (_, _, _, value) in hits() {
        assert!(out.contains(&value), "no {value} in: {out}");
    }
}
