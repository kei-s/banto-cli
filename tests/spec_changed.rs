//! scripts/spec-changed on a throwaway repository with two models: which models a change picks (--list), and that a
//! run with nothing to check, or on GitHub Actions, exits 0 without quint (the PATH has none).

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{Sandbox, git_in, init_repo, path_with_git};

struct Repo {
    s: Sandbox,
    path: String,
}

impl Repo {
    /// `repo/` with two models (Slots, mapped to src/slot.rs, and Mail) committed on main, and the branch work
    fn new() -> Repo {
        let r = Repo {
            s: Sandbox::new(),
            path: path_with_git(),
        };
        init_repo(&r.s.dir, &r.path, &r.repo(), "main");
        r.write("spec/map.txt", "# the map\nsrc/slot.rs spec/Slots.qnt\n");
        r.write(
            "spec/expect.txt",
            "Slots SlotsBase pass\nMail MailBase pass\n",
        );
        r.write("spec/Slots.qnt", "module Slots {}\n");
        r.write("spec/Mail.qnt", "module Mail {}\n");
        r.write("src/slot.rs", "\n");
        r.write("docs/a.md", "a\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-q", "-m", "base"]);
        r.git(&["checkout", "-q", "-b", "work"]);
        r
    }

    fn repo(&self) -> PathBuf {
        self.s.dir.join("repo")
    }

    fn write(&self, file: &str, text: &str) {
        let p = self.repo().join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(&self.s.dir, &self.path, &self.repo(), args)
    }

    fn commit(&self, file: &str, text: &str) {
        self.write(file, text);
        self.git(&["commit", "-q", "-am", "c"]);
    }

    /// scripts/spec-changed of this source tree with `args`, run in the repository with `env` added
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/spec-changed");
        let mut c = Command::new("sh");
        c.env_clear()
            .env("HOME", &self.s.dir)
            .env("PATH", &self.path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(self.repo())
            .arg(script)
            .args(args);
        for (k, v) in env {
            c.env(k, v);
        }
        c.output().unwrap()
    }

    /// The models --list picks against main, each with the file that picked it
    fn picked(&self) -> Vec<String> {
        let o = self.run(&["--list", "main"], &[]);
        let out = String::from_utf8_lossy(&o.stdout).to_string();
        assert_eq!(
            o.status.code(),
            Some(0),
            "{out}{}",
            String::from_utf8_lossy(&o.stderr)
        );
        out.lines()
            .filter(|l| l.starts_with("  "))
            .map(|l| l.trim().to_string())
            .filter(|l| l != "(none)")
            .collect()
    }
}

#[test]
fn a_mapped_file_picks_its_model_only() {
    let r = Repo::new();
    r.commit("src/slot.rs", "fn a() {}\n");
    assert_eq!(r.picked(), ["Slots (src/slot.rs)"]);
}

#[test]
fn a_changed_model_or_expect_line_picks_that_model() {
    let r = Repo::new();
    r.commit("spec/Mail.qnt", "module Mail { }\n");
    assert_eq!(r.picked(), ["Mail (spec/Mail.qnt)"]);

    let r = Repo::new();
    // uncommitted: the old line of Slots goes
    r.write("spec/expect.txt", "Mail MailBase pass\n");
    assert_eq!(r.picked(), ["Slots (spec/expect.txt)"]);
}

/// A change no model maps to picks nothing, and a run then exits 0 without quint; on GitHub Actions a run checks nothing
/// even when a model is picked
#[test]
fn nothing_picked_or_github_runs_no_quint() {
    let r = Repo::new();
    r.commit("docs/a.md", "b\n");
    assert!(r.picked().is_empty());
    let o = r.run(&["main"], &[]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );

    r.commit("src/slot.rs", "fn a() {}\n");
    let o = r.run(&["main"], &[("GITHUB_ACTIONS", "true")]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let o = r.run(&["main"], &[]);
    assert_ne!(o.status.code(), Some(0), "quint ran with no quint on PATH");
}

/// A change to the spec tooling runs the spec steps of every model, with no model picked for spec-verify
#[test]
fn a_tooling_change_checks_every_model() {
    let r = Repo::new();
    r.write("mise.toml", "\n");
    assert!(r.picked().is_empty());
    let o = r.run(&["main"], &[]);
    assert_ne!(o.status.code(), Some(0), "quint ran with no quint on PATH");
}
