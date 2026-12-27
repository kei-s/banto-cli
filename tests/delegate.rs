//! Approval by delegation (`post answer --approve X --via delegated`): it is refused on a `[[delegate]]` mismatch, on
//! the decision's approval, or on a diff that touches the approval core; an approval that passes leaves its route and
//! the delegation name in events. The repo is a real git under the Sandbox, named banto-cli so the approval core
//! applies.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};

use banto_cli::delegate::{CORE_PATHS, is_core_pattern};
use banto_cli::names;
use common::*;

const INT: &str = "banto/demo-x";

struct D {
    s: Sandbox,
}

impl D {
    /// A job (kind repo, integration branch banto/demo-x) whose integration branch is one commit that adds `files`.
    fn new(files: &[&str]) -> D {
        let s = Sandbox::seeded();
        let d = D { s };
        let repo = d.repo();
        let p = path_with_git();
        init_repo(&d.s.dir, &p, &repo, "main");
        std::fs::write(repo.join("README.md"), "1\n").unwrap();
        git_in(&d.s.dir, &p, &repo, &["add", "."]);
        git_in(&d.s.dir, &p, &repo, &["commit", "-q", "-m", "init"]);
        git_in(&d.s.dir, &p, &repo, &["checkout", "-q", "-b", INT]);
        for f in files {
            let at = repo.join(f);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, "2\n").unwrap();
        }
        git_in(&d.s.dir, &p, &repo, &["add", "."]);
        git_in(&d.s.dir, &p, &repo, &["commit", "-q", "-m", "change"]);
        d.s.db()
            .execute(
                "UPDATE jobs SET kind='repo', repo=?2, branch=?3, base='main' WHERE name=?1",
                rusqlite::params![JOB, repo.display().to_string(), INT],
            )
            .unwrap();
        d
    }

    fn repo(&self) -> PathBuf {
        self.s.dir.join("src/example/banto-cli")
    }

    /// Writes one delegation.
    fn config(&self, repo: &Path, until: &str) {
        self.s.write_config(&format!(
            "[[delegate]]\nname = \"docs\"\napprove = [\"merge\"]\nrepos = [\"{}\"]\nuntil = {until}\nwhy = \"test\"\n",
            repo.display()
        ));
    }

    /// A question whose decision needs the approval `want`.
    fn ask(&self, want: &str) -> i64 {
        let body = format!(
            "Background\n\n## Decision 1: Merge\n- Decide: whether to merge\n- Options: merge / do not\n- Recommend: merge\n- Why: done\n- If not chosen: merge\n- Approval: {want}\n"
        );
        run(
            self.s
                .lead()
                .env("PATH", path_with_git())
                .args(["post", "question"]),
            Some(&body),
        )
        .message_id()
    }

    /// A final whose decision needs the approval `want`.
    fn final_(&self, want: &str) -> i64 {
        let body = format!(
            "Background\n\n## Decision 1: Merge\n- Decide: whether to merge\n- Options: merge / do not\n- Recommend: merge\n- Why: done\n- If not chosen: merge\n- Approval: {want}\n\n## Work\n- changed a thing\n\n## Checks\n- ran the tests\n\n## History\ntests passed\n"
        );
        run(
            self.s
                .lead()
                .env("PATH", path_with_git())
                .args(["post", "final"]),
            Some(&body),
        )
        .message_id()
    }

    /// The delegation lines of the banto's inbox.
    fn inbox_offers(&self) -> Vec<String> {
        let o = run(
            self.s.banto().env("PATH", path_with_git()).arg("inbox"),
            None,
        );
        o.ok();
        o.stdout
            .lines()
            .filter(|l| l.starts_with(names::DELEGATE_MARK))
            .map(str::to_string)
            .collect()
    }

    fn answer(&self, q: i64, kinds: &str) -> Out {
        run(
            self.s.banto().env("PATH", path_with_git()).args([
                "post",
                "answer",
                &q.to_string(),
                "--approve",
                kinds,
                "--via",
                "delegated",
            ]),
            Some("go on"),
        )
    }

    fn approve_events(&self) -> Vec<serde_json::Value> {
        let db = self.s.db();
        let mut st = db
            .prepare("SELECT data FROM events WHERE ev='approve' ORDER BY seq")
            .unwrap();
        st.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|d| serde_json::from_str(&d.unwrap()).unwrap())
            .collect()
    }
}

#[test]
fn delegated_passes_only_inside_config_and_outside_core() {
    // a diff of only README.md and docs/x.md passes; events get via=delegated, the delegation name and the head
    let d = D::new(&["README.md", "docs/x.md"]);
    d.config(&d.repo(), "2099-12-31");
    let q = d.ask("merge");
    d.answer(q, "merge").ok();
    let ev = d.approve_events();
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["via"], "delegated");
    assert_eq!(ev[0]["by"], "docs");
    let head = git_in(&d.s.dir, &path_with_git(), &d.repo(), &["rev-parse", INT]);
    assert_eq!(ev[0]["head"], head.as_str());

    // a kind the decision does not need (install is not in the delegation's approve either, so only that check fails)
    let q = d.ask("install");
    d.answer(q, "merge").fails(15);

    // a repo outside the delegation
    d.config(Path::new("/nowhere/example/other"), "2099-12-31");
    let q = d.ask("merge");
    d.answer(q, "merge").fails(15);

    // until is in the past
    d.config(&d.repo(), "2000-01-01");
    d.answer(q, "merge").fails(15);
    assert_eq!(d.approve_events().len(), 1, "kept a refused approval");
}

/// Without [[delegate]] in the config, a delegated answer is refused and passes no approval.
// reach-default: delegate
#[test]
fn delegated_is_refused_without_delegate_config() {
    let d = D::new(&["README.md"]);
    let q = d.ask("merge");
    d.answer(q, "merge").fails(15);
    assert!(d.approve_events().is_empty());
}

#[test]
fn delegated_refuses_diff_touching_core() {
    let d = D::new(&["README.md", "src/message.rs"]);
    d.config(&d.repo(), "2099-12-31");
    let q = d.ask("merge");
    let o = d.answer(q, "merge");
    o.fails(15);
    assert!(o.stderr.contains("src/message.rs"), "{}", o.stderr);
    assert!(d.approve_events().is_empty());
}

/// The `core` of the element is core on top of the built-in table (how a repo without one, such as the UI app, is
/// guarded).
#[test]
fn delegated_refuses_diff_touching_element_core() {
    let d = D::new(&["README.md", "docs/x.md"]);
    d.s.write_config(&format!(
        "[[delegate]]\nname = \"docs\"\napprove = [\"merge\"]\nrepos = [\"{}\"]\nuntil = 2099-12-31\nwhy = \"test\"\ncore = [\"docs/**\"]\n",
        d.repo().display()
    ));
    let q = d.ask("merge");
    let o = d.answer(q, "merge");
    o.fails(15);
    assert!(o.stderr.contains("docs/x.md"), "{}", o.stderr);
    assert!(!o.stderr.contains("README.md"), "{}", o.stderr);
    assert!(d.approve_events().is_empty());
}

/// A merge that hits an exception is the user's to approve: the delegated answer is refused, also without the ask of the
/// config, and the inbox does not offer it
#[test]
fn delegated_refuses_a_merge_that_hits_an_exception() {
    for more in ["", "[ask]\nremove = [\"main-merge\"]\n"] {
        let d = D::new(&["README.md", "bnt.toml"]);
        d.s.write_config(&format!(
            "{more}[[delegate]]\nname = \"docs\"\napprove = [\"merge\"]\nrepos = [\"{}\"]\nuntil = 2099-12-31\nwhy = \"test\"\n",
            d.repo().display()
        ));
        let body = "Background\n\n## Decision 1: Merge\n- Decide: whether to merge the new bnt.toml\n- Options: merge / do not\n- Recommend: merge\n- Why: done\n- If not chosen: merge\n- Approval: merge\n";
        let q = run(
            d.s.lead()
                .env("PATH", path_with_git())
                .args(["post", "question"]),
            Some(body),
        )
        .message_id();
        assert!(d.inbox_offers().is_empty());
        let o = d.answer(q, "merge");
        o.fails(15);
        assert!(o.stderr.contains("bnt.toml"), "{}", o.stderr);
        assert!(d.approve_events().is_empty());
    }
}

/// A final message inside a delegation shows the delegation line in the inbox (its name and end date).
#[test]
fn inbox_offers_delegate_for_final_inside_range() {
    let d = D::new(&["README.md", "docs/x.md"]);
    d.config(&d.repo(), "2099-12-31");
    d.final_("merge");
    let offers = d.inbox_offers();
    assert_eq!(offers.len(), 1, "{offers:?}");
    assert!(
        offers[0].starts_with("Delegation: docs (until 2099-12-31): "),
        "{offers:?}"
    );
}

/// A diff that touches the approval core shows no delegation line.
#[test]
fn inbox_does_not_offer_delegate_when_diff_touches_core() {
    let d = D::new(&["README.md", "src/message.rs"]);
    d.config(&d.repo(), "2099-12-31");
    d.final_("merge");
    assert!(d.inbox_offers().is_empty());
}

#[test]
fn doctor_names_bad_delegate_element_and_key() {
    let s = Sandbox::new();
    s.write_config(
        "[[delegate]]\nname = \"ok\"\napprove = [\"merge\"]\nrepos = [\"/r\"]\nuntil = 2099-12-31\nwhy = \"w\"\n\n[[delegate]]\nname = \"bad\"\napprove = [\"discard\"]\nrepos = [\"/r\"]\nrequests = [\"2026*\"]\nwhy = \"w\"\n",
    );
    let o = run(s.cmd().args(["doctor"]), None);
    assert_ne!(o.code, 0, "{}", o.stdout);
    let all = format!("{}{}", o.stdout, o.stderr);
    for want in ["bad", "approve", "jobs", "until"] {
        assert!(
            all.lines()
                .any(|l| l.contains("[[delegate]] bad") && l.contains(want)),
            "{want}: {all}"
        );
    }
    assert!(!all.contains("[[delegate]] ok"), "{all}");
}

/// Every `src/` file whose code reads or makes approvals is in the approval core of banto-cli (catches a missing entry).
#[test]
fn core_paths_cover_every_approval_file() {
    const NAMES: &[&str] = &[
        "approval::approval",
        "parse_approve",
        "APPROVALS",
        "asks_id",
        "require_role",
        "refuse_ui_",
        "delegate",
    ];
    let pats = CORE_PATHS
        .iter()
        .find(|(id, _)| *id == "banto-cli")
        .map(|(_, p)| *p)
        .expect("banto-cli has a core");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut stack = vec![root.join("src")];
    let mut miss = Vec::new();
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap();
            let rel = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if NAMES.iter().any(|n| text.contains(n))
                && !pats.iter().any(|c| is_core_pattern(c, &rel))
            {
                miss.push(rel);
            }
        }
    }
    miss.sort();
    assert!(miss.is_empty(), "not in CORE_PATHS: {miss:?}");
}
