//! scripts/spec-changed on a throwaway repository with two models: which models and which lines of spec/expect.txt a
//! change picks (--list), that a run with nothing to check, or on GitHub Actions, exits 0 without quint (the PATH
//! has none), and which quint calls --all makes for every model, on GitHub Actions too.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{Sandbox, git_in, init_repo, path_with_git};

/// Slots: the model's own module (the shared part) and three instances, each a module of its own
const SLOTS: &str = "// Slots: the slots
module Slots {
  const N: int
  val Safety = N > 0
}

// one slot
module SlotsBase {
  import Slots(N = 1).*
}

module SlotsTwo {
  import Slots(N = 2).*
}

// a broken variant
module SlotsNoFlock {
  import Slots(N = 1).*
}
";

/// MailWait: an instance of the model Mail in a file of its own, with no MailWaitBase
const MAIL_WAIT: &str = "module MailLeadWait {
  import Mail(N = 1).* from \"./Mail\"
}
";

const EXPECT: &str = "# the lines
Slots SlotsBase pass
Slots SlotsTwo pass
Slots SlotsNoFlock invariant:AtMostNSlots
Mail MailBase pass
";

struct Repo {
    s: Sandbox,
    path: String,
}

/// What --list printed: the models (spec steps) and the lines of spec/expect.txt (spec-verify), each with its why
#[derive(Debug, PartialEq)]
struct Listed {
    models: Vec<String>,
    lines: Vec<String>,
}

fn listed(models: &[&str], lines: &[&str]) -> Listed {
    Listed {
        models: models.iter().map(|m| m.to_string()).collect(),
        lines: lines.iter().map(|m| m.to_string()).collect(),
    }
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
        r.write("spec/expect.txt", EXPECT);
        r.write("spec/Slots.qnt", SLOTS);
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

    /// Commits a file on main and starts the branch work again from there
    fn commit_on_main(&self, file: &str, text: &str) {
        self.git(&["checkout", "-q", "main"]);
        self.write(file, text);
        self.git(&["add", "."]);
        self.git(&["commit", "-q", "-m", "m"]);
        self.git(&["checkout", "-q", "-B", "work"]);
    }

    /// The calls of quint (its arguments, one line each) that --all makes on GitHub Actions: a fake quint records them
    fn quint_calls_of_all(&self) -> String {
        let bin = self.s.dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = self.s.dir.join("quint.log");
        let quint = bin.join("quint");
        std::fs::write(
            &quint,
            format!("#!/bin/sh\necho \"$*\" >>'{}'\n", log.display()),
        )
        .unwrap();
        let mut perm = std::fs::metadata(&quint).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o755);
        std::fs::set_permissions(&quint, perm).unwrap();
        let path = format!("{}:{}", bin.display(), self.path);
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/spec-changed");
        let o = Command::new("sh")
            .env_clear()
            .env("HOME", &self.s.dir)
            .env("PATH", &path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GITHUB_ACTIONS", "true")
            .env("QUINT_HOME", self.s.dir.join("quint"))
            .current_dir(self.repo())
            .arg(script)
            .arg("--all")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&o.stdout).to_string();
        assert_eq!(
            o.status.code(),
            Some(0),
            "{out}{}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(!out.contains("skipped"), "{out}");
        std::fs::read_to_string(&log).unwrap_or_default()
    }

    /// What --list prints against main
    fn listed(&self) -> Listed {
        let o = self.run(&["--list", "main"], &[]);
        let out = String::from_utf8_lossy(&o.stdout).to_string();
        assert_eq!(
            o.status.code(),
            Some(0),
            "{out}{}",
            String::from_utf8_lossy(&o.stderr)
        );
        let mut l = listed(&[], &[]);
        // the heading above an item: Some(true) the lines, Some(false) the models
        let mut in_lines = None;
        for line in out.lines() {
            let Some(item) = line.strip_prefix("  ") else {
                in_lines = if line.starts_with("Lines of") {
                    Some(true)
                } else if line.starts_with("Models") {
                    Some(false)
                } else {
                    None
                };
                continue;
            };
            match (in_lines, item) {
                (_, "(none)") => {}
                (Some(true), _) => l.lines.push(item.to_string()),
                (Some(false), _) => l.models.push(item.to_string()),
                (None, _) => panic!("an item under no known heading: {item}\n{out}"),
            }
        }
        l
    }
}

/// A mapped code file runs the spec steps of its model and picks no line: the model and its lines did not change
#[test]
fn a_mapped_file_picks_its_model_and_no_line() {
    let r = Repo::new();
    r.commit("src/slot.rs", "fn a() {}\n");
    assert_eq!(r.listed(), listed(&["Slots (src/slot.rs)"], &[]));
}

#[test]
fn a_change_inside_one_instance_picks_its_line_only() {
    let r = Repo::new();
    r.commit(
        "spec/Slots.qnt",
        &SLOTS.replace(
            "module SlotsNoFlock {\n  import Slots(N = 1).*",
            "module SlotsNoFlock {\n  import Slots(N = 3).*",
        ),
    );
    assert_eq!(
        r.listed(),
        listed(
            &["Slots (spec/Slots.qnt)"],
            &["Slots SlotsNoFlock invariant:AtMostNSlots (spec/Slots.qnt: inside SlotsNoFlock)"]
        )
    );
}

/// A change to the model's own module picks the *Base lines; the other lines are left to GitHub
#[test]
fn a_change_to_the_shared_part_picks_the_base_lines() {
    let r = Repo::new();
    // uncommitted
    r.write("spec/Slots.qnt", &SLOTS.replace("N > 0", "N >= 1"));
    assert_eq!(
        r.listed(),
        listed(
            &["Slots (spec/Slots.qnt)"],
            &["Slots SlotsBase pass (shared part of spec/Slots.qnt)"]
        )
    );
}

/// The model Slots with two instances in files of their own, one that sorts before spec/Slots.qnt and one after it
fn slots_in_three_files() -> Repo {
    let r = Repo::new();
    r.commit_on_main("spec/More.qnt", &instance("SlotsThree", "N = 3"));
    r.commit_on_main("spec/SlotsMore.qnt", &instance("SlotsFour", "N = 4"));
    r.commit_on_main("spec/expect.txt", &format!("{EXPECT}{SPLIT_EXPECT}"));
    r
}

const SPLIT_EXPECT: &str = "More SlotsThree pass\nSlotsMore SlotsFour pass\n";

/// An instance of the model Slots in another file
fn instance(name: &str, consts: &str) -> String {
    format!("module {name} {{\n  import Slots({consts}).* from \"./Slots\"\n}}\n")
}

/// A new const changes the import of every instance, also in the other files: only the *Base line is picked, and the
/// new line of spec/expect.txt
#[test]
fn a_new_const_picks_no_instance_of_the_files_that_import_the_model() {
    let r = slots_in_three_files();
    r.write(
        "spec/Slots.qnt",
        &SLOTS
            .replace("  const N: int\n", "  const N: int\n  const K: int\n")
            .replace("(N = 1)", "(N = 1, K = 1)")
            .replace("(N = 2)", "(N = 2, K = 1)"),
    );
    r.write("spec/More.qnt", &instance("SlotsThree", "N = 3, K = 1"));
    r.write(
        "spec/SlotsMore.qnt",
        &format!(
            "{}\n{}",
            instance("SlotsFour", "N = 4, K = 1"),
            instance("SlotsNew", "N = 4, K = 2")
        ),
    );
    r.write(
        "spec/expect.txt",
        &format!("{EXPECT}{SPLIT_EXPECT}SlotsMore SlotsNew pass\n"),
    );
    assert_eq!(
        r.listed().lines,
        [
            "Slots SlotsBase pass (shared part of spec/Slots.qnt)",
            "SlotsMore SlotsNew pass (spec/expect.txt)"
        ]
    );
}

/// With the shared part of its model unchanged, a changed instance in a file that imports the model picks its line
#[test]
fn a_change_inside_an_instance_of_an_importing_file_picks_its_line() {
    let r = slots_in_three_files();
    r.commit("spec/SlotsMore.qnt", &instance("SlotsFour", "N = 5"));
    assert_eq!(
        r.listed(),
        listed(
            &["SlotsMore (spec/SlotsMore.qnt)"],
            &["SlotsMore SlotsFour pass (spec/SlotsMore.qnt: inside SlotsFour)"]
        )
    );
}

#[test]
fn a_changed_expect_line_picks_that_line() {
    let r = Repo::new();
    r.commit(
        "spec/expect.txt",
        &EXPECT.replace("AtMostNSlots", "QueueOrder"),
    );
    assert_eq!(
        r.listed(),
        listed(
            &["Slots (spec/expect.txt)"],
            &["Slots SlotsNoFlock invariant:QueueOrder (spec/expect.txt)"]
        )
    );

    // uncommitted: a line that went has nothing to check
    let r = Repo::new();
    r.write(
        "spec/expect.txt",
        &EXPECT.replace("Mail MailBase pass\n", ""),
    );
    assert_eq!(r.listed(), listed(&["Mail (spec/expect.txt)"], &[]));
}

/// An instance that moves to another file is a change of both files: its line is listed once, with the first why
#[test]
fn an_instance_moved_to_another_file_is_listed_once() {
    let r = Repo::new();
    let two = "module SlotsTwo {\n  import Slots(N = 2).*\n}\n";
    r.write("spec/Slots.qnt", &SLOTS.replace(two, ""));
    r.write("spec/SlotsMore.qnt", two);
    assert_eq!(
        r.listed(),
        listed(
            &["Slots (spec/Slots.qnt)", "SlotsMore (spec/SlotsMore.qnt)"],
            &["Slots SlotsTwo pass (spec/Slots.qnt: inside SlotsTwo)"]
        )
    );
}

/// SlotsTwo moved from spec/Slots.qnt to spec/SlotsMore.qnt, with `import` as its import and `result` in expect.txt
fn slots_two_moved(import: &str, result: &str) -> Repo {
    let r = Repo::new();
    let two = "module SlotsTwo {\n  import Slots(N = 2).*\n}\n";
    r.write("spec/Slots.qnt", &SLOTS.replace(two, ""));
    r.write(
        "spec/SlotsMore.qnt",
        &format!("module SlotsTwo {{\n  {import}\n}}\n"),
    );
    r.write(
        "spec/expect.txt",
        &EXPECT.replace(
            "Slots SlotsTwo pass",
            &format!("SlotsMore SlotsTwo {result}"),
        ),
    );
    r
}

/// An instance that only moves to another file (its import names the file of the model now) picks no line
#[test]
fn an_instance_that_only_moves_picks_no_line() {
    let l = slots_two_moved("import Slots(N = 2).* from \"./Slots\"", "pass").listed();
    assert_eq!(
        l,
        listed(
            &[
                "Slots (spec/Slots.qnt)",
                "SlotsMore (imports spec/Slots.qnt)"
            ],
            &[]
        )
    );
}

/// An instance whose text or result changes with the move picks its line
#[test]
fn an_instance_changed_with_its_move_picks_its_line() {
    let text = slots_two_moved("import Slots(N = 3).* from \"./Slots\"", "pass").listed();
    assert_eq!(
        text.lines,
        ["SlotsMore SlotsTwo pass (spec/Slots.qnt: inside SlotsTwo)"]
    );
    let result =
        slots_two_moved("import Slots(N = 2).* from \"./Slots\"", "invariant:Safety").listed();
    assert_eq!(
        result.lines,
        ["SlotsMore SlotsTwo invariant:Safety (spec/Slots.qnt: inside SlotsTwo)"]
    );
}

/// A change no model maps to picks nothing, and a run then exits 0 without quint; on GitHub Actions a run checks nothing
/// even when a model is picked
#[test]
fn nothing_picked_or_github_runs_no_quint() {
    let r = Repo::new();
    r.commit("docs/a.md", "b\n");
    assert_eq!(r.listed(), listed(&[], &[]));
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

/// A change to the spec tooling runs the spec steps of every model, with no line picked for spec-verify
#[test]
fn a_tooling_change_checks_every_model() {
    let r = Repo::new();
    r.write("mise.toml", "\n");
    r.commit("spec/Slots.qnt", &SLOTS.replace("N > 0", "N >= 1"));
    assert!(r.listed().lines.is_empty());
    let o = r.run(&["main"], &[]);
    assert_ne!(o.status.code(), Some(0), "quint ran with no quint on PATH");
}

/// --all (mise run spec) runs the spec steps of every model on GitHub Actions too
#[test]
fn all_runs_every_model_on_github() {
    let calls = Repo::new().quint_calls_of_all();
    let typechecks: Vec<&str> = calls
        .lines()
        .filter(|l| l.starts_with("typecheck "))
        .collect();
    assert_eq!(
        typechecks,
        ["typecheck spec/Mail.qnt", "typecheck spec/Slots.qnt"]
    );
}

/// A file with only instances of another file's model has no <file>Base module: quint test and quint run have nothing to
/// run there, so it is only typechecked
#[test]
fn a_file_with_no_base_module_is_only_typechecked() {
    let r = Repo::new();
    r.write("spec/MailWait.qnt", MAIL_WAIT);
    let calls = r.quint_calls_of_all();
    let of = |file: &str| -> Vec<&str> {
        calls
            .lines()
            .filter(|l| l.ends_with(file))
            .map(|l| l.split(' ').next().unwrap())
            .collect()
    };
    assert_eq!(of("spec/MailWait.qnt"), ["typecheck"], "{calls}");
    assert_eq!(
        of("spec/Slots.qnt"),
        ["typecheck", "test", "run"],
        "{calls}"
    );
}

/// A change to a model file also picks the files that import it, whose instances it can break
#[test]
fn a_change_to_an_imported_file_picks_the_files_that_import_it() {
    let r = Repo::new();
    r.commit_on_main("spec/MailWait.qnt", MAIL_WAIT);
    r.commit("spec/Mail.qnt", "module Mail {\n  const N: int\n}\n");
    assert_eq!(
        r.listed().models,
        ["Mail (spec/Mail.qnt)", "MailWait (imports spec/Mail.qnt)"]
    );
}
