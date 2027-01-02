//! The repo sandbox of the flow and sync tests: a job of kind repo (integration branch [`INT`] from main) with a bound
//! lead and the banto, a real throwaway repository with a bare origin, the fake hc and the fake gh. It is built once
//! per run and copied for each test ([`cached_sandbox`]). Each test file adds its own fakes with the `wire` argument of
//! [`Repo::cached`] and its own commands in its own `impl Repo` block.

use std::path::{Path, PathBuf};
use std::process::Command;

use banto_cli::names;

use crate::common::*;

pub const THEME: &str = "demo-x";
pub const INT: &str = "banto/demo-x";

/// The fake gh (returns the JSON under `<dir>/gh/`; the arguments of each call go to `gh-calls.log`)
/// - `repo view` → gh/repo-view.json
/// - `api [--method GET] <path>` → gh/api_<path with / as _, no query>.json (HTTP 404 when missing)
/// - `pr view` → gh/pr.json (fails when missing). `pr create` writes gh/pr.json and prints the URL
/// - `pr merge` → fails when gh/merge-fail exists
///   or gh/merge-fail-after-on exists (that one only for --auto, and first writes gh/pr.json with auto-merge on at the --match-head-commit head)
/// - `pr merge --auto` → while gh/merge-auto-hold exists, it writes merge-auto-held and waits first; fails once for each
///   line of gh/merge-auto-fail, with that line as the error
/// - `pr merge --disable-auto` → gh/pr-<n>.json, else gh/pr.json, shows auto-merge off
/// - `pr view` → while gh/view-hold exists, it writes view-held and waits first
/// - `pr list` → gh/pr-list.json (fails when missing)
pub const FAKE_GH: &str = include_str!("fake-gh.sh");

/// What gh says when GitHub has not caught up with a change made just before (the texts of real runs)
pub const HEAD_MISMATCH: &str = "GraphQL: Failed to add PR #7: expected head oid does not match the current head oid (enablePullRequestAutoMerge)";
pub const BASE_MODIFIED: &str =
    "GraphQL: Base branch was modified. Review and try the merge again. (mergePullRequest)";

pub struct Repo {
    pub s: Sandbox,
}

impl Repo {
    /// Copies what [`Repo::build`] makes once per run under the cache name `name`, and fixes the absolute paths that
    /// the copy moves (origin's URL, the job's repo).
    pub fn cached(name: &str, wire: impl FnOnce(&Sandbox)) -> Repo {
        let (s, old) = cached_sandbox(name, || Repo::build(wire).s);
        let r = Repo { s };
        let new = r.dir().display().to_string();
        let cfg = r.repo().join(".git/config");
        let t = std::fs::read_to_string(&cfg).unwrap();
        assert!(t.contains(&old), "{t}");
        std::fs::write(&cfg, t.replace(&old, &new)).unwrap();
        let n =
            r.s.db()
                .execute(
                    "UPDATE jobs SET repo=?2 WHERE name=?1",
                    rusqlite::params![JOB, r.repo().display().to_string()],
                )
                .unwrap();
        assert_eq!(n, 1);
        r
    }

    /// The seeded Sandbox with the fake hc and the fake gh (`fake-gh`, answers under `gh/`), then `wire` (the fakes of
    /// the test file), then the repository `repo` with one commit on main, pushed to the bare `origin.git`, and the
    /// integration branch.
    pub fn build(wire: impl FnOnce(&Sandbox)) -> Repo {
        let s = Sandbox::seeded();
        s.hc();
        std::fs::create_dir_all(s.dir.join("gh")).unwrap();
        std::fs::write(s.dir.join("fake-gh"), FAKE_GH).unwrap();
        make_executable(&s.dir.join("fake-gh"));
        wire(&s);
        let r = Repo { s };
        r.git(
            &r.dir(),
            &["init", "-q", "--bare", "-b", "main", "origin.git"],
        );
        r.git(&r.dir(), &["init", "-q", "-b", "main", "repo"]);
        let repo = r.repo();
        // bnt merge commits need it (CI's ubuntu cannot guess and refuses with empty ident)
        set_git_ident(&r.s.dir, &path_with_git(), &repo);
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        r.git(&repo, &["add", "."]);
        r.git(&repo, &["commit", "-q", "-m", "init"]);
        r.git(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                &r.dir().join("origin.git").display().to_string(),
            ],
        );
        r.git(&repo, &["push", "-q", "origin", "main"]);
        r.git(&repo, &["branch", INT, "main"]);
        r.s.db()
            .execute(
                "UPDATE jobs SET kind='repo', repo=?2, branch=?3, base='main' WHERE name=?1",
                rusqlite::params![JOB, repo.display().to_string(), INT],
            )
            .unwrap();
        r
    }

    pub fn dir(&self) -> PathBuf {
        self.s.dir.clone()
    }

    pub fn repo(&self) -> PathBuf {
        self.s.dir.join("repo")
    }

    pub fn wt(&self, task: &str) -> PathBuf {
        self.s
            .root()
            .join(names::JOBS_DIR)
            .join(JOB)
            .join("wt")
            .join(task)
    }

    pub fn int_wt(&self) -> PathBuf {
        self.wt("_integration")
    }

    /// The test's own git (not the one bnt runs); its stdout, trimmed. Fails the test when git fails.
    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let o = git_cmd(&self.s.dir, &path_with_git())
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    pub fn git_ok(&self, cwd: &Path, args: &[&str]) -> bool {
        git_cmd(&self.s.dir, &path_with_git())
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap()
            .status
            .success()
    }

    /// Makes the task's worktree and branch, writes text to file and commits it. Writes the tasks row (no verify yet,
    /// REVIEW: no) and returns the head.
    pub fn task(&self, task: &str, file: &str, text: &str) -> String {
        let wt = self.wt(task);
        std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
        // the form older versions stored (`banto/<theme>--<task>`): a stored name is used as it is
        let b = format!("banto/{THEME}--{task}");
        self.git(
            &self.repo(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &b,
                &wt.display().to_string(),
                INT,
            ],
        );
        std::fs::write(wt.join(file), text).unwrap();
        self.git(&wt, &["add", "."]);
        self.git(&wt, &["commit", "-q", "-m", &format!("change of {task}")]);
        let head = self.git(&wt, &["rev-parse", "HEAD"]);
        let term = format!("{LEAD_TERM}-{task}");
        self.s
            .db()
            .execute(
                "INSERT INTO tasks(job, task, verify, review, worker, wt, branch) VALUES (?1, ?2, 'true', 0, ?3, ?4, ?5)",
                rusqlite::params![JOB, task, term, wt.display().to_string(), b],
            )
            .unwrap();
        self.s.set_job_term(&term, JOB, "idle");
        head
    }

    /// The verify result of the task in tasks (exit code `rc` on head `head`).
    pub fn verified(&self, task: &str, rc: i64, head: &str) {
        self.s
            .db()
            .execute(
                "UPDATE tasks SET verify_rc=?3, verify_head=?4 WHERE job=?1 AND task=?2",
                rusqlite::params![JOB, task, rc, head],
            )
            .unwrap();
    }

    pub fn gh_calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.s.dir.join("gh-calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// A file the fake gh reads. Written under another name and renamed into place (a waiting bnt's gh never reads half
    /// of it).
    pub fn gh_file(&self, name: &str, body: &str) {
        let dir = self.s.dir.join("gh");
        let tmp = dir.join(format!(".{name}.tmp"));
        std::fs::write(&tmp, body).unwrap();
        std::fs::rename(&tmp, dir.join(name)).unwrap();
    }

    /// The head of the fake gh's PR
    pub fn pr_json(&self, head: &str) {
        self.gh_file(
            "pr.json",
            &format!(r#"{{"url":"https://github.com/o/r/pull/7","number":7,"state":"OPEN","headRefOid":"{head}"}}"#),
        );
    }

    /// gh answers that pass the auto-merge precheck (squash is the only method)
    pub fn gh_ready(&self) {
        self.gh_file("repo-view.json", r#"{"nameWithOwner":"o/r"}"#);
        self.gh_file(
            "api_repos_o_r.json",
            r#"{"allow_auto_merge":true,"allow_merge_commit":false,"allow_squash_merge":true,"allow_rebase_merge":false}"#,
        );
    }

    /// How many times gh was asked to turn auto-merge on at `head` (and never at another head)
    pub fn enables(&self, head: &str) -> usize {
        let calls = self.gh_calls();
        let auto: Vec<_> = calls.iter().filter(|c| c.contains(" --auto ")).collect();
        let want = format!("pr merge 7 --auto --match-head-commit {head} --squash");
        assert!(auto.iter().all(|c| **c == want), "{auto:?}");
        auto.len()
    }

    /// Whether the fake GitHub has auto-merge on (gh/merge-auto-on makes an enable show it)
    pub fn github_auto(&self) -> bool {
        std::fs::read_to_string(self.s.dir.join("gh/pr.json"))
            .unwrap()
            .contains("enabledAt")
    }

    /// The banto's `bnt withdraw` of message `id`, with the fake gh
    pub fn withdraw(&self, id: i64) -> Out {
        let mut c = self.s.banto();
        c.env("PATH", path_with_git())
            .env(names::env_var("GH_BIN"), self.s.dir.join("fake-gh"))
            .args(["withdraw", &id.to_string()]);
        run(&mut c, None)
    }

    /// Runs `bnt`, and `meanwhile` during its first enable (which fails when gh/merge-auto-fail has a line)
    pub fn during_enable(&self, bnt: &mut Command, meanwhile: impl FnOnce()) -> Out {
        let max = std::time::Duration::from_secs(30);
        self.gh_file("merge-auto-hold", "");
        let held = self.s.dir.join("merge-auto-held");
        // the mark of an earlier call
        let _ = std::fs::remove_file(&held);
        let mut bg = Bg::spawn(bnt, "");
        assert!(self.s.wait_until(max, || held.exists()), "no enable");
        meanwhile();
        std::fs::remove_file(self.s.dir.join("gh/merge-auto-hold")).unwrap();
        bg.wait_for(max).expect("bnt ends")
    }
}
