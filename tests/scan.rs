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

use common::{Sandbox, git_cmd, git_in, init_repo, make_executable, path_with_git};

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

/// A GitHub noreply address, which the scan lets through
fn noreply_email() -> String {
    format!("1+test{}users.noreply.github.com", "@")
}

/// The address GitHub commits as when it merges a pull request on the web or by the API
fn github_committer() -> String {
    format!("noreply{}github.com", "@")
}

struct Scan {
    s: Sandbox,
    path: String,
}

impl Scan {
    /// The repository `repo/` with no commit and a GitHub noreply address as user.email, and the fakes of gitleaks and
    /// trufflehog in `bin/`
    fn empty() -> Scan {
        let s = Sandbox::new();
        let bin = s.dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for tool in ["gitleaks", "trufflehog"] {
            std::fs::write(bin.join(tool), "#!/bin/sh\nexit 0\n").unwrap();
            make_executable(&bin.join(tool));
        }
        let path = format!("{}:{}", bin.display(), path_with_git());
        let sc = Scan { s, path };
        init_repo(&sc.s.dir, &sc.path, &sc.repo(), "main");
        sc.git(&["config", "user.email", &noreply_email()]);
        sc
    }

    /// [`Scan::empty`] with the files of [`hits`] in one commit, whose author, committer and user.email are
    /// [`personal_email`]
    fn new() -> Scan {
        let sc = Scan::empty();
        sc.git(&["config", "user.email", &personal_email()]);
        for (file, text, _, _) in hits() {
            std::fs::write(sc.repo().join(file), text).unwrap();
        }
        sc.git(&["add", "."]);
        sc.git(&["commit", "-q", "-m", "one"]);
        sc
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(&self.s.dir, &self.path, &self.repo(), args)
    }

    /// An empty commit with the author and committer emails given; returns its short SHA
    fn commit(&self, author: &str, committer: &str) -> String {
        let o = git_cmd(&self.s.dir, &self.path)
            .arg("-C")
            .arg(self.repo())
            .args(["commit", "-q", "--allow-empty", "-m", "c"])
            .env("GIT_AUTHOR_EMAIL", author)
            .env("GIT_COMMITTER_EMAIL", committer)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        self.short_sha()
    }

    fn repo(&self) -> PathBuf {
        self.s.dir.join("repo")
    }

    fn short_sha(&self) -> String {
        self.git(&["rev-parse", "--short", "HEAD"])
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

/// The author of a commit whose committer is GitHub is not checked; the same author with another committer fails the
/// scan, named by that commit's SHA
#[test]
fn scan_skips_only_the_author_of_a_commit_github_made() {
    let sc = Scan::empty();
    let by_github = sc.commit(&personal_email(), &github_committer());
    let o = sc.run(&[]);
    assert_eq!(o.status.code(), Some(0), "{}", output_text(&o));

    let by_hand = sc.commit(&personal_email(), &noreply_email());
    let o = sc.run(&[]);
    let out = output_text(&o);
    assert_eq!(o.status.code(), Some(1), "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert!(
        lines.contains(&format!("{by_hand} author").as_str()),
        "{out}"
    );
    assert!(!out.contains(&format!("{by_github} author")), "{out}");
}

/// The whole email is matched: an address with a space that ends in a GitHub noreply address fails the scan in every
/// field
#[test]
fn scan_matches_the_whole_email() {
    let sc = Scan::empty();
    let spaced = format!("{} {}", personal_email(), noreply_email());
    let sha = sc.commit(&spaced, &spaced);
    sc.git(&["config", "user.email", &spaced]);
    let o = sc.run(&[]);
    let out = output_text(&o);
    assert_eq!(o.status.code(), Some(1), "{out}");
    let lines: Vec<&str> = out.lines().collect();
    for place in [
        format!("{sha} author"),
        format!("{sha} committer"),
        "user.email".to_string(),
    ] {
        assert!(lines.contains(&place.as_str()), "no {place} in: {out}");
    }
}
