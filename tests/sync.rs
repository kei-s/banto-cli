//! `bnt sync` (merges origin/<base> into the integration branch, runs VERIFY again and pushes without force) and
//! rerere in the worktrees.
//!
//! git is a real throwaway repository with a bare origin (under the Sandbox). The git that bnt runs goes through a
//! wrapper first on PATH (it writes its arguments to `git-calls.log` and calls the real git). gh is a fake
//! (`BANTO_GH_BIN`), hc is the fake hc of tests/common. The VERIFY shell is `/bin/bash` (`BANTO_SHELL`).

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[path = "common/repo.rs"]
mod repo;

use std::path::PathBuf;
use std::process::Command;

use banto_cli::names;
use common::*;
use repo::*;

impl Repo {
    /// The repo sandbox with an idle banto, the git wrapper `gitwrap/git` that bnt runs (it writes its arguments to
    /// `git-calls.log` and calls the real git) and a fake gh that also writes its calls to `all-calls.log` (cache
    /// sync-repo).
    fn new() -> Repo {
        Repo::cached("sync-repo", |s| {
            s.set_status(BANTO_TERM, "idle");
            std::fs::write(
                s.dir.join("fake-gh"),
                FAKE_GH.replace(
                    "echo \"$*\" >> \"$D/gh-calls.log\"",
                    "echo \"$*\" >> \"$D/gh-calls.log\"\necho \"gh $*\" >> \"$D/all-calls.log\"",
                ),
            )
            .unwrap();
            // a wrapper that records the arguments of the git that bnt runs
            let wrap = s.dir.join("gitwrap");
            std::fs::create_dir_all(&wrap).unwrap();
            std::fs::write(
                wrap.join("git"),
                // the Sandbox is the parent of the wrapper's folder (gitwrap/); no path is written into it, as in FAKE_HC
                format!(
                    "#!/bin/sh\nD=${{0%/*}}/..\necho \"$*\" >> \"$D/git-calls.log\"\necho \"git $*\" >> \"$D/all-calls.log\"\nexec '{}' \"$@\"\n",
                    git_dir().join("git").display()
                ),
            )
            .unwrap();
            make_executable(&wrap.join("git"));
        })
    }

    fn origin(&self) -> PathBuf {
        self.s.dir.join("origin.git")
    }

    fn path_wrapped(&self) -> String {
        format!(
            "{}:{}:/usr/bin:/bin",
            self.s.dir.join("gitwrap").display(),
            git_dir().display()
        )
    }

    fn merged_task(&self, task: &str, file: &str, text: &str) -> String {
        let h = self.task(task, file, text);
        self.verified(task, 0, &h);
        self.bnt(&["merge", task]).ok();
        h
    }

    /// The approval is later than every earlier record, and what comes after it is later than the approval
    /// (the approved head is decided by the time of the answer)
    fn approve(&self, kind: &str) -> i64 {
        let at = self.s.after_last_record();
        let id = {
            let db = self.s.db();
            db.execute(
                "INSERT INTO messages(job, kind, sender, recipient, body, approve, created_at) VALUES (?1, 'answer', 'banto', 'lead', 'go on', ?2, ?3)",
                rusqlite::params![JOB, kind, at],
            )
            .unwrap();
            db.last_insert_rowid()
        };
        clock_past(at);
        id
    }

    /// Makes the PR (with the approval)
    fn pr_create(&self) {
        let body = self.s.dir.join("pr-body.md");
        std::fs::write(&body, "## Summary\ntest\n").unwrap();
        self.approve("pr");
        self.bnt(&[
            "pr",
            "create",
            "--title",
            "title",
            "--file",
            &body.display().to_string(),
        ])
        .ok();
    }

    /// Moves the base (main of origin) on with another history
    fn advance_base(&self, file: &str, text: &str) -> String {
        let repo = self.repo();
        std::fs::write(repo.join(file), text).unwrap();
        self.git(&repo, &["add", "."]);
        self.git(&repo, &["commit", "-q", "-m", &format!("base: {file}")]);
        self.git(&repo, &["push", "-q", "origin", "main"]);
        self.git(&repo, &["rev-parse", "HEAD"])
    }

    fn lead(&self) -> Command {
        let mut c = self.s.lead();
        c.env("PATH", self.path_wrapped())
            .env(names::env_var("HC_BIN"), self.s.dir.join("hc"))
            .env(names::env_var("GH_BIN"), self.s.dir.join("fake-gh"))
            .env(names::env_var("SHELL"), "/bin/bash")
            .env(names::env_var("ENABLE_RETRY_MS"), "1");
        c
    }

    fn bnt(&self, args: &[&str]) -> Out {
        run(self.lead().args(args), None)
    }

    fn int_head(&self) -> String {
        self.git(&self.int_wt(), &["rev-parse", "HEAD"])
    }

    fn remote_int(&self) -> Option<String> {
        let o = git_cmd(&self.s.dir, &path_with_git())
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                "refs/heads/banto/demo-x",
            ])
            .current_dir(self.origin())
            .output()
            .unwrap();
        o.status
            .success()
            .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
    }

    fn git_calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.s.dir.join("git-calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The git and gh calls in the order they were made (`git …` and `gh …`)
    fn all_calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.s.dir.join("all-calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn clear_calls(&self) {
        let _ = std::fs::remove_file(self.s.dir.join("all-calls.log"));
        let _ = std::fs::remove_file(self.s.dir.join("git-calls.log"));
        let _ = std::fs::remove_file(self.s.dir.join("gh-calls.log"));
    }

    /// The data of the events with ev='pr' (in seq order)
    fn pr_events(&self) -> Vec<serde_json::Value> {
        let db = self.s.db();
        let mut st = db
            .prepare("SELECT data FROM events WHERE job=?1 AND ev='pr' ORDER BY seq")
            .unwrap();
        st.query_map([JOB], |x| x.get::<_, String>(0))
            .unwrap()
            .map(|d| serde_json::from_str(&d.unwrap()).unwrap())
            .collect()
    }

    /// The heads where the integration verify passed (verify-done with rc=0)
    fn int_verified_heads(&self) -> Vec<String> {
        let db = self.s.db();
        let mut st = db
            .prepare(
                "SELECT json_extract(data, '$.head') FROM events WHERE job=?1 AND ev='note'
                   AND json_extract(data, '$.op')='verify-done' AND json_extract(data, '$.task')='_integration'
                   AND json_extract(data, '$.rc')=0 ORDER BY seq",
            )
            .unwrap();
        st.query_map([JOB], |x| x.get::<_, Option<String>>(0))
            .unwrap()
            .filter_map(|x| x.unwrap())
            .collect()
    }
}

fn no_force(calls: &[String]) {
    for c in calls {
        let words: Vec<&str> = c.split_whitespace().collect();
        assert!(
            !words
                .iter()
                .any(|w| *w == "-f" || w.starts_with("--force") || *w == "rebase"),
            "force or rebase was called: {c}"
        );
        assert!(
            !words.iter().any(|w| w.starts_with('+')),
            "a + refspec: {c}"
        );
    }
}

// ---------------------------------------------------------------- merging in and pushing

#[test]
fn sync_merges_base_verifies_and_pushes_without_force() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.pr_create();
    let before = r.int_head();
    assert_eq!(r.remote_int().as_deref(), Some(before.as_str()));
    let base = r.advance_base("b.txt", "base\n");
    r.clear_calls();

    let o = r.bnt(&["sync"]);
    o.ok();
    let head = r.int_head();
    assert_ne!(head, before);
    // a merge commit (two parents: the integration before and origin/main)
    let parents = r.git(&r.int_wt(), &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert_eq!(
        parents.split_whitespace().collect::<Vec<_>>(),
        [head.as_str(), before.as_str(), base.as_str()],
        "{parents}"
    );
    assert!(r.int_wt().join("b.txt").is_file());
    // VERIFY ran on the new head
    assert!(
        r.int_verified_heads().contains(&head),
        "{:?}\n{}",
        r.int_verified_heads(),
        o.stdout
    );
    // a plain push
    assert_eq!(r.remote_int().as_deref(), Some(head.as_str()));
    let calls = r.git_calls();
    assert!(calls.iter().any(|c| c.starts_with("push ")), "{calls:?}");
    assert!(calls.iter().any(|c| c.starts_with("fetch ")), "{calls:?}");
    no_force(&calls);
    no_force(&r.gh_calls());
    assert!(o.stdout.contains("Pushed"), "{}", o.stdout);
    // the same EV_PR as pr create
    let ev = r.pr_events();
    let last = ev.last().unwrap();
    assert_eq!(last["head"], head.as_str(), "{ev:?}");
    assert_eq!(last["url"], "https://github.com/o/r/pull/7");
    assert_eq!(last["created"], false);
    assert_eq!(ev.len(), 2, "{ev:?}");
}

// ---------------------------------------------------------------- conflicts

#[test]
fn sync_conflict_aborts_and_worker_resolves_then_merge() {
    let r = Repo::new();
    r.merged_task("t1", "a.txt", "one\n");
    r.pr_create();
    let before = r.int_head();
    r.advance_base("a.txt", "base\n");
    r.clear_calls();

    let o = r.bnt(&["sync"]);
    o.fails(13);
    assert!(o.stderr.contains("a.txt"), "{}", o.stderr);
    assert!(o.stderr.contains("git merge origin/main"), "{}", o.stderr);
    assert!(
        o.stderr.contains(&format!("{} merge", names::BIN)),
        "{}",
        o.stderr
    );
    assert!(o.stderr.contains("aborted and restored"), "{}", o.stderr);
    // the integration worktree is as before the merge
    assert_eq!(r.int_head(), before);
    assert!(!r.git_ok(&r.int_wt(), &["rev-parse", "-q", "--verify", "MERGE_HEAD"]));
    assert_eq!(r.git(&r.int_wt(), &["status", "--porcelain"]), "");
    assert_eq!(r.remote_int().as_deref(), Some(before.as_str()));
    assert!(!r.git_calls().iter().any(|c| c.starts_with("push ")));
    no_force(&r.git_calls());

    // the worker merges origin/main in its task worktree and resolves it
    let wt = r.wt("t1");
    assert!(!r.git_ok(&wt, &["merge", "origin/main"]));
    std::fs::write(wt.join("a.txt"), "one\nbase\n").unwrap();
    r.git(&wt, &["add", "a.txt"]);
    r.git(&wt, &["commit", "-q", "--no-edit"]);
    let h2 = r.git(&wt, &["rev-parse", "HEAD"]);
    r.verified("t1", 0, &h2);
    r.bnt(&["merge", "t1"]).ok();
    let merged = r.int_head();
    assert!(r.git_ok(
        &r.int_wt(),
        &["merge-base", "--is-ancestor", "origin/main", "HEAD"]
    ));

    // no longer behind; a head past the last push runs VERIFY and is pushed
    r.clear_calls();
    let o = r.bnt(&["sync"]);
    o.ok();
    assert_eq!(r.int_head(), merged, "does not merge in again");
    assert_eq!(r.remote_int().as_deref(), Some(merged.as_str()));
    assert!(r.int_verified_heads().contains(&merged));
    no_force(&r.git_calls());
    assert_eq!(r.pr_events().last().unwrap()["head"], merged.as_str());
}

// ---------------------------------------------------------------- sync under auto-merge

impl Repo {
    /// Enables auto-merge on the approved PR (bnt automerge enable) and returns the approved head
    fn automerge_on(&self) -> String {
        let head = self.approved_pr();
        self.bnt(&["automerge", "enable"]).ok();
        assert_eq!(self.pr_head().as_deref(), Some(head.as_str()));
        head
    }

    /// Auto-merge is on without an approval: the config does not ask, and the verify passed at the head
    fn unasked_automerge_on(&self) {
        let head = self.approved_pr();
        self.s
            .write_config("schema = 1\n[ask]\nremove = [\"main-merge\"]\n");
        let db = self.s.db();
        db.execute(
            "UPDATE messages SET superseded=1 WHERE job=?1 AND approve='merge'",
            [JOB],
        )
        .unwrap();
        for op in ["verify-start", "verify-done"] {
            db.execute(
                "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'lead', 'note',
                   json_object('op', ?3, 'task', '_integration', 'run', last_insert_rowid(), 'rc', 0, 'head', ?4))",
                rusqlite::params![banto_cli::timefmt::now_ms(), JOB, op, head],
            )
            .unwrap();
        }
        self.bnt(&["automerge", "enable"]).ok();
        assert_eq!(self.pr_head(), Some(head));
    }

    fn pr_head(&self) -> Option<String> {
        self.s
            .db()
            .query_row("SELECT pr_head FROM jobs WHERE name=?1", [JOB], |x| {
                x.get(0)
            })
            .unwrap()
    }

    /// The first place in all_calls that matches pred
    fn call_at(&self, what: &str, pred: impl Fn(&str) -> bool) -> usize {
        let calls = self.all_calls();
        calls
            .iter()
            .position(|c| pred(c))
            .unwrap_or_else(|| panic!("{what} was not called: {calls:?}"))
    }
}

/// Behind under auto-merge: merge in → VERIFY → disable → push → check the carry-over → enable (the new head, the current
/// method)
#[test]
fn sync_under_automerge_merges_disables_pushes_and_reenables() {
    let r = Repo::new();
    let approved = r.automerge_on();
    let b1 = r.advance_base("b.txt", "base\n");
    r.clear_calls();
    let o = r.bnt(&["sync"]);
    o.ok();
    let head = r.int_head();
    assert_ne!(head, approved);
    assert!(r.int_verified_heads().contains(&head));
    assert_eq!(r.remote_int().as_deref(), Some(head.as_str()));
    no_force(&r.git_calls());
    // disable before the push, enable after it
    let disable = r.call_at("disable", |c| c == "gh pr merge 7 --disable-auto");
    let push = r.call_at("push", |c| c.starts_with("git push "));
    let enable = r.call_at("enable", |c| {
        c == format!("gh pr merge 7 --auto --match-head-commit {head} --squash")
    });
    assert!(disable < push && push < enable, "{:?}", r.all_calls());
    let verify_done = r.int_verified_heads();
    assert!(verify_done.contains(&head), "{verify_done:?}");
    assert_eq!(r.pr_head().as_deref(), Some(head.as_str()));
    let ev = r.last_automerge();
    assert_eq!(ev["op"], "carry", "{ev}");
    assert_eq!(ev["from"], approved.as_str(), "{ev}");
    assert_eq!(ev["head"], head.as_str(), "{ev}");
    assert_eq!(ev["method"], "squash", "{ev}");
    assert_eq!(ev["carried"]["from"], approved.as_str(), "{ev}");
    assert_eq!(ev["carried"]["to"], head.as_str(), "{ev}");
    // the carry-over line (the lead tells it in an info) and a "Next:" that does not ask final again
    assert!(
        o.stdout
            .contains(&format!("{} → {}", s10(&approved), s10(&head))),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.contains(&format!("{} base: b.txt", &b1[..7])),
        "{}",
        o.stdout
    );
    let next = o.stdout.lines().last().unwrap_or("");
    assert!(next.starts_with(names::NEXT_MARK), "{}", o.stdout);
    assert!(!next.contains("again"), "{}", o.stdout);
    assert!(!next.contains("automerge enable"), "{}", o.stdout);
}

/// gh pr merge --auto fails after a sync but GitHub turned auto-merge on at the pushed head: sync fails, and the ledger
/// has auto-merge on at that head (not cleared as for a plain failure)
#[test]
fn sync_enable_error_with_auto_on_records_it() {
    let r = Repo::new();
    let approved = r.automerge_on();
    r.advance_base("b.txt", "base\n");
    r.gh_file("merge-fail-after-on", "");
    let o = r.bnt(&["sync"]);
    o.fails(13);
    assert!(o.stderr.contains("merge failed"), "{}", o.stderr);
    let head = r.int_head();
    assert_ne!(head, approved);
    assert_eq!(r.pr_head().as_deref(), Some(head.as_str()));
    let ev = r.last_automerge();
    assert_eq!(ev["op"], "carry", "{ev}");
    assert_eq!(ev["head"], head.as_str(), "{ev}");
}

impl Repo {
    /// Under auto-merge and behind the base; the next enables fail once for each of `errors`. Returns the approval
    fn behind_with_enable_errors(&self, errors: &[&str]) -> i64 {
        self.automerge_on();
        self.advance_base("b.txt", "base\n");
        self.gh_file("merge-auto-fail", &format!("{}\n", errors.join("\n")));
        self.clear_calls();
        self.s
            .db()
            .query_row(
                "SELECT max(id) FROM messages WHERE job=?1 AND approve='merge'",
                [JOB],
                |x| x.get(0),
            )
            .unwrap()
    }

    /// Runs sync, and `c` while its first (failing) enable is under way
    fn sync_with(&self, c: &mut Command) -> Out {
        self.during_enable(self.lead().args(["sync"]), || {
            run(c, None).ok();
        })
    }
}

/// GitHub has not caught up with the push yet: sync tries again, and auto-merge is on at the pushed head
#[test]
fn sync_tries_again_when_github_has_not_caught_up() {
    let r = Repo::new();
    r.automerge_on();
    for (file, text) in [("b.txt", HEAD_MISMATCH), ("c.txt", BASE_MODIFIED)] {
        r.advance_base(file, "base\n");
        r.gh_file("merge-auto-fail", &format!("{text}\n"));
        r.clear_calls();
        r.bnt(&["sync"]).ok();
        let head = r.int_head();
        assert_eq!(r.enables(&head), 2, "{text}");
        assert_eq!(r.pr_head().as_deref(), Some(head.as_str()), "{text}");
        let ev = r.last_automerge();
        assert_eq!(ev["op"], "carry", "{ev}");
        assert_eq!(ev["retries"], 1, "{ev}");
    }
}

/// GitHub never catches up: sync stops after the fixed number of calls, with auto-merge off and the last error
#[test]
fn sync_gives_up_after_the_last_retry() {
    let r = Repo::new();
    r.behind_with_enable_errors(&[
        BASE_MODIFIED,
        BASE_MODIFIED,
        BASE_MODIFIED,
        HEAD_MISMATCH,
        HEAD_MISMATCH,
    ]);
    let o = r.bnt(&["sync"]);
    o.fails(13);
    assert_eq!(r.enables(&r.int_head()), 4);
    assert!(o.stderr.contains("4 tries"), "{}", o.stderr);
    assert!(o.stderr.contains("expected head oid"), "{}", o.stderr);
    assert_eq!(r.pr_head(), None);
    assert_eq!(r.last_automerge()["why"], "enable-failed");
}

/// Any other error of gh is not tried again
#[test]
fn sync_does_not_try_again_on_another_enable_error() {
    let r = Repo::new();
    r.behind_with_enable_errors(&["HTTP 502: Bad Gateway (https://api.github.com/graphql)"]);
    r.bnt(&["sync"]).fails(13);
    assert_eq!(r.enables(&r.int_head()), 1);
    assert_eq!(r.pr_head(), None);
    assert_eq!(r.last_automerge()["why"], "enable-failed");
}

/// The banto withdraws the merge approval while sync waits to try again: sync does not turn auto-merge on
#[test]
fn sync_does_not_try_again_after_the_approval_is_withdrawn() {
    let r = Repo::new();
    let merge = r.behind_with_enable_errors(&[HEAD_MISMATCH]);
    let mut c = r.banto();
    c.env(names::env_var("GH_BIN"), r.s.dir.join("fake-gh"))
        .args(["withdraw", &merge.to_string()]);
    let o = r.sync_with(&mut c);
    o.ok();
    assert_eq!(r.enables(&r.int_head()), 1);
    assert_eq!(r.pr_head(), None);
    assert!(o.stdout.contains("withdrawn"), "{}", o.stdout);
}

/// The banto withdraws the merge approval while sync turns auto-merge on again: it is off at the end
#[test]
fn withdrawing_while_sync_turns_auto_merge_on_again_leaves_it_off() {
    let r = Repo::new();
    r.gh_file("merge-auto-on", "");
    let merge = r.behind_with_enable_errors(&[]);
    r.gh_file("merge-auto-fail", "");
    let o = r.during_enable(r.lead().args(["sync"]), || {
        r.withdraw(merge).ok();
    });
    o.ok();
    assert!(!r.github_auto(), "{:?}", r.gh_calls());
    assert_eq!(r.pr_head(), None);
    assert!(o.stdout.contains("withdrawn"), "{}", o.stdout);
}

/// The turning on again of sync fails while GitHub shows auto-merge on at another head: a withdrawal turns it off
#[test]
fn a_failed_sync_keeps_the_trace_of_an_auto_merge_at_another_head() {
    let r = Repo::new();
    let merge = r.behind_with_enable_errors(&["HTTP 502"]);
    let o = r.during_enable(r.lead().args(["sync"]), || {
        r.gh_file(
            "pr.json",
            &format!(
                r#"{{"url":"https://github.com/o/r/pull/7","number":7,"state":"OPEN","autoMergeRequest":{{"enabledAt":"2026-11-16T00:00:00Z"}},"headRefOid":"{}"}}"#,
                "d".repeat(40)
            ),
        );
    });
    o.fails(13);
    assert!(r.github_auto());
    r.withdraw(merge).ok();
    assert!(!r.github_auto(), "{:?}", r.gh_calls());
}

/// Auto-merge turned off by hand while sync waits to try again stays off, though the approval stands
#[test]
fn sync_does_not_try_again_after_auto_merge_is_turned_off() {
    let r = Repo::new();
    r.behind_with_enable_errors(&[HEAD_MISMATCH]);
    let mut c = r.lead();
    c.args(["automerge", "disable"]);
    let o = r.sync_with(&mut c);
    o.fails(5);
    assert_eq!(r.enables(&r.int_head()), 1);
    assert_eq!(r.pr_head(), None);
    assert!(o.stderr.contains("turned off"), "{}", o.stderr);
}

/// When merging is not on the always-ask list, a sync under auto-merge still writes the head of the merge approval
/// (the head pushed before it) as `from` of its carry events, also on the second sync, when the PR head has moved on
#[test]
fn sync_without_merge_ask_writes_the_approved_head_as_from() {
    let r = Repo::new();
    let approved = r.automerge_on();
    r.s.write_config("schema = 1\n[ask]\nremove = [\"main-merge\"]\n");
    for (n, file) in [(1, "b.txt"), (2, "c.txt")] {
        r.advance_base(file, "base\n");
        r.bnt(&["sync"]).ok();
        let ev = r.last_automerge();
        assert_eq!(ev["op"], "carry", "sync {n}: {ev}");
        assert_eq!(ev["from"], approved.as_str(), "sync {n}: {ev}");
        // turning it on again went on without the approval: a go at the pushed head
        let (seq, head): (i64, String) =
            r.s.db()
                .query_row(
                    "SELECT seq, json_extract(data, '$.head') FROM events WHERE job=?1 AND ev='go' ORDER BY seq DESC LIMIT 1",
                    [JOB],
                    |x| Ok((x.get(0)?, x.get(1)?)),
                )
                .unwrap();
        assert_eq!(ev["go"], seq, "sync {n}: {ev}");
        assert_eq!(ev["head"], head.as_str(), "sync {n}: {ev}");
    }
}

/// The take-in brings an [[ask]] that the change hits. Without the ask of the config and without an approval, sync fails
/// (exit 5) and names it. A delegated approval, which would carry, does not pass either. Auto-merge stays off
#[test]
fn sync_does_not_reenable_a_head_that_hits_an_exception() {
    for delegated in [false, true] {
        let r = Repo::new();
        r.merged_task("t1", "t1.txt", "x\n");
        r.pr_create();
        r.gh_ready();
        r.pr_json(&r.int_head());
        if delegated {
            r.delegate_config();
            let q = r.final_merge();
            r.answer_delegated(q);
            r.bnt(&["inbox"]).ok();
        } else {
            r.s.write_config("schema = 1\n[ask]\nremove = [\"main-merge\"]\n");
            r.bnt(&["verify", "--integration"]).ok();
        }
        r.bnt(&["automerge", "enable"]).ok();
        r.advance_base(
            "bnt.toml",
            "schema = 1\n[[ask]]\nname = \"text files\"\nwhy = \"a trial\"\npaths = [\"*.txt\"]\n",
        );
        r.clear_calls();
        let o = r.bnt(&["sync"]);
        let (told, op) = if delegated {
            o.ok();
            (&o.stdout, "refuse")
        } else {
            o.fails(5);
            (&o.stderr, "disable")
        };
        assert!(told.contains("text files"), "{told}");
        assert_eq!(r.enables(&r.int_head()), 0);
        assert_eq!(r.pr_head(), None);
        let ev = r.last_automerge();
        assert_eq!(ev["op"], op, "{ev}");
    }
}

/// A reader of the JSON version is behind when sync wants to turn auto-merge on again: the head is pushed, auto-merge
/// stays off (the ledger says why), and the approval stays valid, so automerge enable carries it once the reader is updated
#[test]
fn sync_leaves_auto_merge_off_while_a_reader_is_behind() {
    let r = Repo::new();
    let reader = r.dir().join("reader");
    let set_reader = |v: &str| {
        std::fs::create_dir_all(&reader).unwrap();
        std::fs::write(
            reader.join("version.go"),
            format!("const JSONVersion = {v}\n"),
        )
        .unwrap();
    };
    set_reader("3");
    r.s.write_config(&format!(
        "schema = 1\n\n[projects.demo]\ncontract_readers = [\n  {{ name = \"screen\", repo = \"{}\", file = \"version.go\", pattern = \"const JSONVersion = {{v}}\" }},\n]\n",
        reader.display()
    ));
    r.s.db()
        .execute("UPDATE jobs SET project='demo' WHERE name=?1", [JOB])
        .unwrap();
    let repo = r.repo();
    r.git(&repo, &["checkout", "-q", INT]);
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("src/jsonout.rs"),
        "pub const JSON_VERSION: i64 = 3;\n",
    )
    .unwrap();
    r.git(&repo, &["add", "."]);
    r.git(&repo, &["commit", "-q", "-m", "json 3"]);
    r.git(&repo, &["checkout", "-q", "main"]);
    r.automerge_on();
    set_reader("2");
    r.advance_base("b.txt", "base\n");
    r.clear_calls();
    let o = r.bnt(&["sync"]);
    o.fails(16);
    assert!(o.stderr.contains("reads 2, not 3"), "{}", o.stderr);
    let head = r.int_head();
    assert_eq!(r.remote_int().as_deref(), Some(head.as_str()));
    assert_eq!(r.enables(&head), 0);
    assert_eq!(r.pr_head(), None);
    let ev = r.last_automerge();
    assert_eq!(ev["op"], "disable", "{ev}");
    assert_eq!(ev["why"], "readers", "{ev}");
    set_reader("3");
    r.pr_json(&head);
    r.bnt(&["automerge", "enable"]).ok();
    assert_eq!(r.enables(&head), 1);
    assert_eq!(r.pr_head().as_deref(), Some(head.as_str()));
}

/// A conflict is exit 13 with no disable and no push (pr_head and auto-merge stay). A head the worker resolved cannot be
/// carried over, so after disable → push it does not enable, clears pr_head and asks final again
#[test]
fn sync_under_automerge_conflict_then_resolved_head_is_not_carried() {
    let r = Repo::new();
    r.merged_task("t1", "a.txt", "one\n");
    r.pr_create();
    r.gh_ready();
    let approved = r.int_head();
    r.pr_json(&approved);
    r.approve("merge");
    r.bnt(&["automerge", "enable"]).ok();
    assert_eq!(r.pr_head().as_deref(), Some(approved.as_str()));
    r.advance_base("a.txt", "base\n");
    r.clear_calls();

    let o = r.bnt(&["sync"]);
    o.fails(13);
    assert_eq!(r.int_head(), approved);
    assert_eq!(r.remote_int().as_deref(), Some(approved.as_str()));
    assert!(!r.git_calls().iter().any(|c| c.starts_with("push ")));
    assert!(
        !r.gh_calls().iter().any(|c| c.starts_with("pr merge")),
        "{:?}",
        r.gh_calls()
    );
    assert_eq!(r.pr_head().as_deref(), Some(approved.as_str()));

    // resolved in the worker's task worktree and taken into the integration
    let wt = r.wt("t1");
    assert!(!r.git_ok(&wt, &["merge", "origin/main"]));
    std::fs::write(wt.join("a.txt"), "one\nbase\n").unwrap();
    r.git(&wt, &["add", "a.txt"]);
    r.git(&wt, &["commit", "-q", "--no-edit"]);
    let h2 = r.git(&wt, &["rev-parse", "HEAD"]);
    r.verified("t1", 0, &h2);
    r.bnt(&["merge", "t1"]).ok();
    let merged = r.int_head();
    r.clear_calls();

    let o = r.bnt(&["sync"]);
    o.ok();
    assert_eq!(r.remote_int().as_deref(), Some(merged.as_str()));
    let disable = r.call_at("disable", |c| c == "gh pr merge 7 --disable-auto");
    let push = r.call_at("push", |c| c.starts_with("git push "));
    assert!(disable < push, "{:?}", r.all_calls());
    assert!(
        !r.gh_calls().iter().any(|c| c.contains("--auto ")),
        "{:?}",
        r.gh_calls()
    );
    assert_eq!(r.pr_head(), None);
    let ev = r.last_automerge();
    assert_eq!(ev["op"], "refuse", "{ev}");
    assert!(
        ev["carry"].as_str().unwrap_or("").contains("is not in"),
        "{ev}"
    );
    let next = o.stdout.lines().last().unwrap_or("");
    assert!(
        next.contains("final") && next.contains("again"),
        "{}",
        o.stdout
    );
}

/// When VERIFY fails in a sync under auto-merge, there is no disable and no push
#[test]
fn sync_under_automerge_verify_failure_keeps_automerge() {
    let r = Repo::new();
    let approved = r.automerge_on();
    r.s.db()
        .execute("UPDATE tasks SET verify='false' WHERE job=?1", [JOB])
        .unwrap();
    r.advance_base("b.txt", "base\n");
    r.clear_calls();
    r.bnt(&["sync"]).fails(5);
    assert!(!r.git_calls().iter().any(|c| c.starts_with("push ")));
    assert!(
        !r.gh_calls().iter().any(|c| c.starts_with("pr merge")),
        "{:?}",
        r.gh_calls()
    );
    assert_eq!(r.pr_head().as_deref(), Some(approved.as_str()));
}

// ---------------------------------------------------------------- approving and auto-merging on the head of a sync

#[test]
fn sync_then_final_approval_enables_automerge_on_synced_head() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.pr_create();
    r.gh_ready();
    let first = r.int_head();
    r.advance_base("b.txt", "base\n");
    r.bnt(&["sync"]).ok();
    let synced = r.int_head();
    assert_ne!(synced, first);
    // the head of the PR on GitHub is the pushed head
    r.pr_json(&synced);
    r.s.after_last_record();
    r.bnt(&["inbox"]).ok();
    let f = run(
        r.lead().args(["post", "final"]),
        Some(&asking_body("merge", true)),
    );
    f.ok();
    let fid = f.message_id();
    r.s.after_last_record();
    // the lead's terminal (fake hc) is running
    r.s.set_status(LEAD_TERM, "idle");
    r.s.approve_button(JOB);
    let mut fc = r.s.banto();
    r.s.with_hc(&mut fc);
    fc.env(names::env_var("GH_BIN"), r.dir().join("fake-gh"));
    let a = run(
        fc.args([
            "post",
            "answer",
            &fid.to_string(),
            "--choice",
            "1=1",
            "--approve",
            "merge",
            "--no-wait",
        ]),
        Some("merge it"),
    );
    a.ok();
    let o = r.bnt(&["automerge", "enable"]);
    o.ok();
    assert!(
        r.gh_calls().contains(&format!(
            "pr merge 7 --auto --match-head-commit {synced} --squash"
        )),
        "{:?}",
        r.gh_calls()
    );
}

// ---------------------------------------------------------------- nothing to do when not behind

#[test]
fn sync_up_to_date_does_nothing_with_or_without_automerge() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.pr_create();
    let head = r.int_head();
    let evs = r.pr_events().len();
    r.clear_calls();
    let o = r.bnt(&["sync"]);
    o.ok();
    assert!(o.stdout.contains("Up to date"), "{}", o.stdout);
    assert_eq!(r.int_head(), head);
    let calls = r.git_calls();
    assert!(
        !calls
            .iter()
            .any(|c| c.starts_with("merge ") || c.starts_with("push ")),
        "{calls:?}"
    );
    assert_eq!(r.pr_events().len(), evs);
    assert!(r.int_verified_heads().is_empty());
    // under auto-merge too, nothing happens when not behind (no disable, no push)
    r.gh_ready();
    r.pr_json(&head);
    r.approve("merge");
    r.bnt(&["automerge", "enable"]).ok();
    assert_eq!(r.pr_head().as_deref(), Some(head.as_str()));
    let evs = r.pr_events().len();
    r.clear_calls();
    let o = r.bnt(&["sync"]);
    o.ok();
    assert!(o.stdout.contains("Up to date"), "{}", o.stdout);
    assert_eq!(r.int_head(), head);
    assert!(
        !r.git_calls()
            .iter()
            .any(|c| c.starts_with("merge ") || c.starts_with("push ")),
        "{:?}",
        r.git_calls()
    );
    assert!(r.gh_calls().is_empty(), "{:?}", r.gh_calls());
    assert_eq!(r.pr_events().len(), evs);
    assert_eq!(r.pr_head().as_deref(), Some(head.as_str()));
}

/// Without a PR only the merge and VERIFY run (no push: a push needs the approval of pr create)
#[test]
fn sync_without_pr_merges_and_verifies_but_does_not_push() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.advance_base("b.txt", "base\n");
    r.clear_calls();
    let o = r.bnt(&["sync"]);
    o.ok();
    let head = r.int_head();
    assert!(r.int_verified_heads().contains(&head));
    assert!(!r.git_calls().iter().any(|c| c.starts_with("push ")));
    assert_eq!(r.remote_int(), None);
    assert!(
        o.stdout.contains(&format!("{} pr create", names::BIN)),
        "{}",
        o.stdout
    );
    assert!(r.pr_events().is_empty());
}

/// The integration VERIFY that sync runs gets the time limit of `[limits] verify_timeout_s`
#[test]
fn sync_verify_uses_configured_timeout() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.advance_base("b.txt", "base\n");
    r.s.write_config("[limits]\nverify_timeout_s = 77\n");
    r.bnt(&["sync"]).ok();
    let limits: Vec<i64> = {
        let db = r.s.db();
        let mut st = db
            .prepare(
                "SELECT json_extract(data, '$.timeout_s') FROM events WHERE job=?1 AND ev='note'
                   AND json_extract(data, '$.op')='verify-start' AND json_extract(data, '$.task')='_integration'
                 ORDER BY seq",
            )
            .unwrap();
        st.query_map([JOB], |x| x.get(0))
            .unwrap()
            .map(|x| x.unwrap())
            .collect()
    };
    assert_eq!(limits, vec![77]);
}

/// Sets the project's verify_full and a VERIFY of the task that writes its phase and base to `jobs/<job>/wt/calls.log`
fn verify_full_setup(r: &Repo) {
    let project: String =
        r.s.db()
            .query_row("SELECT project FROM jobs WHERE name=?1", [JOB], |x| {
                x.get(0)
            })
            .unwrap();
    r.s.write_config(&format!(
        "schema = 1\n[projects.{project}]\nverify_full = 'echo full >> ../calls.log'\n"
    ));
    r.s.db()
        .execute(
            "UPDATE tasks SET verify='echo \"$BANTO_VERIFY_SCOPE $BANTO_VERIFY_BASE\" >> ../calls.log' WHERE job=?1",
            [JOB],
        )
        .unwrap();
}

fn calls_log(r: &Repo) -> String {
    std::fs::read_to_string(r.wt("calls.log")).unwrap_or_default()
}

/// If the integration verify passed on the head before the merge, sync does not run verify_full: only the task's VERIFY
/// runs, with phase sync and the head before the merge as the base
#[test]
fn sync_after_passed_integration_verify_skips_verify_full() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    verify_full_setup(&r);
    r.bnt(&["verify", "--integration"]).ok();
    let before = r.int_head();
    assert_eq!(calls_log(&r), "full\nintegration origin/main\n");
    r.advance_base("b.txt", "base\n");
    r.bnt(&["sync"]).ok();
    assert_eq!(
        calls_log(&r),
        format!("full\nintegration origin/main\nsync {before}\n")
    );
}

/// A sync before the integration verify passed runs the same as the integration verify (verify_full included)
#[test]
fn sync_before_integration_verify_runs_verify_full() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    verify_full_setup(&r);
    r.advance_base("b.txt", "base\n");
    r.bnt(&["sync"]).ok();
    assert_eq!(calls_log(&r), "full\nintegration origin/main\n");
}

/// sync takes `[check] run` of origin's default branch in place of verify_full, and refuses a change whose own
/// `bnt.toml` is broken before it runs anything
#[test]
fn sync_runs_the_check_of_the_default_branch_and_refuses_a_broken_repo_file() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    verify_full_setup(&r);
    r.advance_base(
        names::REPO_FILE,
        "schema = 1\n[check]\nrun = 'echo check >> ../calls.log'\n",
    );
    r.bnt(&["sync"]).ok();
    assert_eq!(calls_log(&r), "check\nintegration origin/main\n");

    r.merged_task("t2", names::REPO_FILE, "schema = 1\nchecks = 1\n");
    r.advance_base("b.txt", "base\n");
    let o = r.bnt(&["sync"]);
    o.fails(5);
    assert!(
        o.stderr.contains("line 2: unknown key checks"),
        "{}",
        o.stderr
    );
    assert_eq!(calls_log(&r), "check\nintegration origin/main\n");
}

/// When VERIFY fails there is no push (the merge commit stays on the integration)
#[test]
fn sync_verify_failure_does_not_push() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.pr_create();
    let before = r.int_head();
    r.s.db()
        .execute("UPDATE tasks SET verify='false' WHERE job=?1", [JOB])
        .unwrap();
    r.advance_base("b.txt", "base\n");
    let o = r.bnt(&["sync"]);
    o.fails(5);
    assert!(o.stderr.contains("Not pushed"), "{}", o.stderr);
    assert_ne!(r.int_head(), before);
    assert_eq!(r.remote_int().as_deref(), Some(before.as_str()));
}

/// When the VERIFY slots are full, the integration VERIFY after the merge does not run: exit 16 and no push. Once a slot
/// is free, sync again goes on to VERIFY and the push
#[test]
fn sync_refuses_verify_when_slots_are_full_and_does_not_push() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.pr_create();
    let before = r.int_head();
    r.advance_base("b.txt", "base\n");
    // one slot (the default has no limit)
    r.s.write_config("[limits]\nverify_slots = 1\n");
    let p = banto_cli::slot::slot_path(&r.s.root(), 1);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let slot = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(p)
        .unwrap();
    slot.lock().unwrap();
    let o = r.bnt(&["sync"]);
    o.fails(16);
    let out = format!("{}{}", o.stdout, o.stderr);
    assert!(out.contains("VERIFY slots"), "{out}");
    assert!(out.contains("wait --integration"), "{out}");
    let merged = r.int_head();
    assert_ne!(merged, before);
    assert!(!r.int_verified_heads().contains(&merged));
    assert_eq!(r.remote_int().as_deref(), Some(before.as_str()));
    drop(slot);
    r.bnt(&["sync"]).ok();
    assert_eq!(r.int_head(), merged);
    assert!(r.int_verified_heads().contains(&merged));
    assert_eq!(r.remote_int().as_deref(), Some(merged.as_str()));
}

#[test]
fn sync_only_by_lead_and_takes_no_args() {
    let r = Repo::new();
    r.bnt(&["sync", "x"]).fails(2);
    let o = run(r.s.banto().arg("sync"), None);
    assert_ne!(o.code, 0);
}

// ---------------------------------------------------------------- (h) rerere

#[test]
fn worktrees_have_rerere_enabled() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    for wt in [r.int_wt(), r.wt("t1")] {
        assert_eq!(
            r.git(&wt, &["config", "--get", "rerere.enabled"]),
            "true",
            "{}",
            wt.display()
        );
    }
    // an explicit false is not changed
    r.git(&r.repo(), &["config", "rerere.enabled", "false"]);
    r.merged_task("t2", "t2.txt", "y\n");
    assert_eq!(
        r.git(&r.int_wt(), &["config", "--get", "rerere.enabled"]),
        "false"
    );
}

// ---------------------------------------------------------------- the steps (next)

/// next shows sync before final. The banto's next does not list other jobs under auto-merge
#[test]
fn next_decisions_to_sync_before_final() {
    let r = Repo::new();
    // the lead's next with everything merged and a PR: sync before final
    r.merged_task("t1", "t1.txt", "x\n");
    r.pr_create();
    r.bnt(&["inbox"]).ok();
    let n = r.bnt(&["next"]);
    n.ok();
    let last = n.stdout.lines().last().unwrap_or("");
    assert!(
        last.contains(&format!("{} sync", names::BIN)) && last.contains("post final"),
        "{}",
        n.stdout
    );

    // the banto's next: no "merge queue" line even with a job under auto-merge in the same repo
    let f = run(
        r.lead().args(["post", "final"]),
        Some(&decisions_body(1, true)),
    );
    f.ok();
    let other = "20261116-other-y";
    r.s.seed_job(other, "active");
    r.s.db()
        .execute(
            "UPDATE jobs SET kind='repo', repo=?2, branch='bnt/other-y', base='main',
               pr_url='https://github.com/o/r/pull/8', pr_head='abcdef1234' WHERE name=?1",
            rusqlite::params![other, r.repo().display().to_string()],
        )
        .unwrap();
    let o = run(r.s.banto().arg("next"), None);
    o.ok();
    assert!(!o.stdout.contains(other), "{}", o.stdout);
}

/// Without a PR too, a sync after a merge whose VERIFY failed does not pass as "up to date"; it runs VERIFY again
#[test]
fn sync_without_pr_reruns_failed_verify() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.s.db()
        .execute("UPDATE tasks SET verify='false' WHERE job=?1", [JOB])
        .unwrap();
    r.advance_base("b.txt", "base\n");
    r.bnt(&["sync"]).fails(5);
    let merged = r.int_head();
    // the same again: VERIFY runs again and fails
    let o = r.bnt(&["sync"]);
    o.fails(5);
    assert!(!o.stdout.contains("Up to date"), "{}", o.stdout);
    assert_eq!(r.int_head(), merged, "does not merge in again");
    // once fixed it passes, and nothing happens on the passed HEAD
    r.s.db()
        .execute("UPDATE tasks SET verify='true' WHERE job=?1", [JOB])
        .unwrap();
    r.bnt(&["sync"]).ok();
    assert!(r.int_verified_heads().contains(&merged));
    let o = r.bnt(&["sync"]);
    o.ok();
    assert!(o.stdout.contains("Up to date"), "{}", o.stdout);
    assert!(!r.git_calls().iter().any(|c| c.starts_with("push ")));
}

/// Even when the verify child is slow (load) between writing verify-done and letting the lock go, the sync right after
/// a failed sync does not say "running" (exit 16): it runs VERIFY again and exits 5 (wait_done waits for the lock)
#[test]
fn sync_right_after_failed_verify_is_not_blocked_by_the_lock() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.s.db()
        .execute("UPDATE tasks SET verify='false' WHERE job=?1", [JOB])
        .unwrap();
    r.advance_base("b.txt", "base\n");
    let held = |args: &[&str]| {
        run(
            r.lead()
                .env(names::env_var("DEV"), "1")
                .env(names::env_var("DEV_VERIFY_HOLD_MS"), "1500")
                .args(args),
            None,
        )
    };
    held(&["sync"]).fails(5);
    let o = r.bnt(&["sync"]);
    o.fails(5);
    assert!(!o.stderr.contains("is running"), "{}", o.stderr);
}

// ---------------------------------------------------------------- carrying the approval over (a head changed only by the merge of sync)

impl Repo {
    /// Takes t1 into the integration, makes the PR and gives the merge approval on that head. Returns the approved head
    fn approved_pr(&self) -> String {
        self.merged_task("t1", "t1.txt", "x\n");
        self.pr_create();
        self.gh_ready();
        let head = self.int_head();
        self.pr_json(&head);
        self.approve("merge");
        head
    }

    /// Syncs and makes the head of the PR on GitHub that head
    fn synced(&self) -> String {
        self.bnt(&["sync"]).ok();
        let h = self.int_head();
        self.pr_json(&h);
        h
    }

    /// The data of the last event with ev='automerge'
    fn last_automerge(&self) -> serde_json::Value {
        let d: String = self
            .s
            .db()
            .query_row(
                "SELECT data FROM events WHERE job=?1 AND ev='automerge' ORDER BY seq DESC LIMIT 1",
                [JOB],
                |x| x.get(0),
            )
            .unwrap();
        serde_json::from_str(&d).unwrap()
    }

    fn enabled_with(&self, head: &str) -> bool {
        self.gh_calls()
            .iter()
            .any(|c| c.starts_with(&format!("pr merge 7 --auto --match-head-commit {head}")))
    }

    /// Did not carry over and pointed to asking again (exit 5, not enabled)
    fn refused(&self, head: &str, why: &str) {
        let o = self.bnt(&["automerge", "enable"]);
        o.fails(5);
        assert!(o.stderr.contains("ask the banto again"), "{}", o.stderr);
        assert!(o.stderr.contains(why), "{}", o.stderr);
        assert!(!self.enabled_with(head), "{:?}", self.gh_calls());
        let ev = self.last_automerge();
        assert_eq!(ev["op"], "refuse", "{ev}");
        assert!(ev["carry"].as_str().unwrap_or("").contains(why), "{ev}");
    }
}

/// The short SHA in bnt's output (10 characters)
fn s10(h: &str) -> &str {
    &h[..10]
}

/// Approval → sync (merge only, VERIFY passed) → enable turns auto-merge on without asking again and shows what was merged
/// in
#[test]
fn carry_approval_over_sync_only_merge() {
    let r = Repo::new();
    let approved = r.approved_pr();
    let b1 = r.advance_base("b.txt", "base\n");
    let head = r.synced();
    assert_ne!(head, approved);

    let o = r.bnt(&["automerge", "enable"]);
    o.ok();
    assert!(r.enabled_with(&head), "{:?}", r.gh_calls());
    assert!(
        o.stdout
            .contains(&format!("{} → {}", s10(&approved), s10(&head))),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.contains(&format!("{} base: b.txt", &b1[..7])),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("post info"), "{}", o.stdout);
    let ev = r.last_automerge();
    assert_eq!(ev["op"], "enable", "{ev}");
    let c = &ev["carried"];
    assert_eq!(c["from"], approved.as_str(), "{ev}");
    assert_eq!(c["to"], head.as_str(), "{ev}");
    assert_eq!(c["commits"], 1, "{ev}");
    assert!(
        c["list"][0].as_str().unwrap().contains("base: b.txt"),
        "{ev}"
    );
    // the ev=pr of sync keeps what was merged in
    let last = r.pr_events().last().cloned().unwrap();
    assert_eq!(last["via"], "sync", "{last}");
    assert_eq!(last["from"], approved.as_str(), "{last}");
    assert_eq!(last["base"], b1.as_str(), "{last}");
}

/// Two syncs in a row (both merges only) carry over too; both merged commits are shown
#[test]
fn carry_approval_over_two_syncs() {
    let r = Repo::new();
    let approved = r.approved_pr();
    r.advance_base("b.txt", "base\n");
    r.synced();
    r.advance_base("c.txt", "base2\n");
    let head = r.synced();
    let o = r.bnt(&["automerge", "enable"]);
    o.ok();
    assert!(r.enabled_with(&head), "{:?}", r.gh_calls());
    assert!(
        o.stdout
            .contains(&format!("{} → {}", s10(&approved), s10(&head))),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("base: b.txt"), "{}", o.stdout);
    assert!(o.stdout.contains("base: c.txt"), "{}", o.stdout);
    let c = &r.last_automerge()["carried"];
    assert_eq!(c["commits"], 2, "{c}");
    assert_eq!(c["steps"].as_array().unwrap().len(), 2, "{c}");
}

/// A sync before the approval does not matter: the chain starts at the head at approval (the head of that sync)
#[test]
fn carry_starts_from_head_at_approval() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.pr_create();
    r.gh_ready();
    r.advance_base("b.txt", "base\n");
    let s1 = r.synced();
    r.approve("merge");
    r.advance_base("c.txt", "base2\n");
    let head = r.synced();
    let o = r.bnt(&["automerge", "enable"]);
    o.ok();
    assert!(
        o.stdout.contains(&format!("{} → {}", s10(&s1), s10(&head))),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("base: c.txt"), "{}", o.stdout);
    assert!(!o.stdout.contains("base: b.txt"), "{}", o.stdout);
    assert_eq!(r.last_automerge()["carried"]["commits"], 1);
}

/// A head changed by merging a worker's task after sync is not carried over
#[test]
fn carry_refuses_task_merged_after_sync() {
    let r = Repo::new();
    r.approved_pr();
    r.advance_base("b.txt", "base\n");
    r.synced();
    r.merged_task("t2", "t2.txt", "y\n");
    let head = r.synced();
    r.refused(&head, "is not in");
}

impl Repo {
    /// t1 adds mine at the end of a.txt and is approved → the base adds base at the end and sync conflicts → the worker
    /// resolves a.txt to `resolved` in t1's worktree, takes it into the integration and syncs. Returns the approved head
    /// and the head of the sync
    fn resolved_by_worker(&self, resolved: &str) -> (String, String) {
        self.resolved_by_worker_with(resolved, false)
    }

    /// Gives the approval of [`Repo::resolved_by_worker`]; with `delegated`, by delegation (answers the final message
    /// with `--via delegated`)
    fn resolved_by_worker_with(&self, resolved: &str, delegated: bool) -> (String, String) {
        self.merged_task("t1", "a.txt", "1\nmine\n");
        self.pr_create();
        self.gh_ready();
        let approved = self.int_head();
        self.pr_json(&approved);
        if delegated {
            self.delegate_config();
            let q = self.final_merge();
            // there is no lead terminal, so the delivery fails (the message and the approval are recorded); the lead
            // reads it
            self.answer_delegated(q);
            self.bnt(&["inbox"]).ok();
        } else {
            self.approve("merge");
        }
        self.advance_base("a.txt", "1\nbase\n");
        self.bnt(&["sync"]).fails(13);
        let wt = self.wt("t1");
        assert!(!self.git_ok(&wt, &["merge", "origin/main"]));
        std::fs::write(wt.join("a.txt"), resolved).unwrap();
        self.git(&wt, &["add", "a.txt"]);
        self.git(&wt, &["commit", "-q", "--no-edit"]);
        let h2 = self.git(&wt, &["rev-parse", "HEAD"]);
        self.verified("t1", 0, &h2);
        self.bnt(&["merge", "t1"]).ok();
        let head = self.synced();
        (approved, head)
    }
}

impl Repo {
    /// Writes one delegation (merge of this repo, until far in the future)
    fn delegate_config(&self) {
        self.s.write_config(&format!(
            "[[delegate]]\nname = \"docs\"\napprove = [\"merge\"]\nrepos = [\"{}\"]\nuntil = 2099-12-31\nwhy = \"test\"\n",
            self.repo().display()
        ));
    }

    /// The lead posts a final with a decision that needs the approval merge
    fn final_merge(&self) -> i64 {
        let body = "Background\n\n## Decision 1: Merge\n- Decide: whether to merge\n- Options: merge / do not merge\n- Recommend: merge\n- Why: done\n- If not chosen: merge\n- Approval: merge\n\n## Work\n- changed a thing\n\n## Checks\n- ran the tests\n\n## History\ntests passed\n";
        self.bnt(&["inbox"]).ok();
        let o = run(self.lead().args(["post", "final"]), Some(body));
        assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
        o.message_id()
    }

    /// The lead's question that asks for the merge approval (its ID)
    fn ask_merge(&self, background: &str) -> i64 {
        let body = format!("{background}\n\n{}", asking_body("merge", false));
        run(self.lead().args(["post", "question"]), Some(&body)).message_id()
    }

    fn banto(&self) -> Command {
        let mut c = self.s.banto();
        c.env("PATH", path_with_git())
            .env(names::env_var("HC_BIN"), self.s.dir.join("hc"));
        c
    }

    fn answer_delegated(&self, q: i64) -> Out {
        run(
            self.banto().args([
                "post",
                "answer",
                &q.to_string(),
                "--approve",
                "merge",
                "--via",
                "delegated",
                "--no-wait",
            ]),
            Some("go on"),
        )
    }

    /// The delegation lines of the banto's inbox
    fn inbox_offers(&self) -> Vec<String> {
        let o = run(self.banto().arg("inbox"), None);
        o.ok();
        o.stdout
            .lines()
            .filter(|l| l.starts_with(names::DELEGATE_MARK))
            .map(str::to_string)
            .collect()
    }
}

/// A question posted before the PR, and then a sync that only took the base in: the answer is refused, as it is when a
/// sync moves the PR head that a question showed
#[test]
fn merge_answer_is_refused_after_a_sync_that_only_took_the_base_in() {
    let r = Repo::new();
    r.merged_task("t1", "b.txt", "b\n");
    let before_pr = r.ask_merge("before the PR");
    r.pr_create();
    r.pr_json(&r.int_head());
    let with_pr = r.ask_merge("with the PR");
    r.advance_base("c.txt", "base\n");
    r.synced();
    r.s.approve_button(JOB);
    for q in [before_pr, with_pr] {
        run(
            r.banto()
                .args(["post", "answer", &q.to_string(), "--approve", "merge"]),
            Some("merge it"),
        )
        .fails(15);
    }
}

/// A merge given by delegation is carried over by the diff too, as with the button, when the head of a merge with a
/// resolved conflict has the same changed lines in the PR
#[test]
fn carry_delegated_approval_over_resolved_conflict() {
    let r = Repo::new();
    let (approved, head) = r.resolved_by_worker_with("1\nbase\nmine\n", true);
    let ap = r.s.db()
        .query_row(
            "SELECT json_extract(data, '$.via'), json_extract(data, '$.head') FROM events WHERE ev='approve'",
            [],
            |x| Ok((x.get::<_, String>(0)?, x.get::<_, String>(1)?)),
        )
        .unwrap();
    assert_eq!(ap, ("delegated".to_string(), approved.clone()));
    r.bnt(&["automerge", "enable"]).ok();
    assert!(r.enabled_with(&head), "{:?}", r.gh_calls());
    let ev = r.last_automerge();
    assert_eq!(ev["op"], "enable", "{ev}");
    assert_eq!(ev["carried"]["how"], "diff", "{ev}");
    assert_eq!(ev["carried"]["from"], approved.as_str(), "{ev}");
}

/// The delegation ends while enable waits to try again: the approval that carried to the new head by it does not pass
/// any more, and auto-merge is not turned on
#[test]
fn enable_does_not_try_again_after_the_delegation_ended() {
    let r = Repo::new();
    let (_, head) = r.resolved_by_worker_with("1\nbase\nmine\n", true);
    r.clear_calls();
    r.gh_file("merge-auto-fail", &format!("{BASE_MODIFIED}\n"));
    let o = r.during_enable(r.lead().args(["automerge", "enable"]), || {
        r.s.write_config("");
    });
    o.fails(5);
    assert_eq!(r.enables(&head), 1);
    assert_eq!(r.pr_head(), None);
    assert!(o.stderr.contains("delegated approval"), "{}", o.stderr);
}

impl Repo {
    /// Under auto-merge by a delegated approval and behind the base; the next enable fails once because GitHub has not
    /// caught up. Returns the approval
    fn delegated_behind_with_enable_error(&self) -> i64 {
        self.merged_task("t1", "t1.txt", "x\n");
        self.pr_create();
        self.gh_ready();
        self.pr_json(&self.int_head());
        self.delegate_config();
        let q = self.final_merge();
        let approval = self.answer_delegated(q).message_id();
        self.bnt(&["inbox"]).ok();
        self.bnt(&["automerge", "enable"]).ok();
        self.advance_base("b.txt", "base\n");
        self.gh_file("merge-auto-fail", &format!("{HEAD_MISMATCH}\n"));
        self.clear_calls();
        approval
    }
}

/// The delegation ends while sync waits to try again: the approval it carried does not count any more, so auto-merge
/// stays off and next asks for the final again
#[test]
fn sync_does_not_try_again_after_the_delegation_ended() {
    let r = Repo::new();
    let approval = r.delegated_behind_with_enable_error();
    let o = r.during_enable(r.lead().args(["sync"]), || {
        r.s.write_config("");
    });
    o.ok();
    assert_eq!(r.enables(&r.int_head()), 1);
    assert_eq!(r.pr_head(), None);
    let ev = r.last_automerge();
    assert_eq!(ev["op"], "refuse", "{ev}");
    assert_eq!(ev["approve"], approval, "{ev}");
    assert!(o.stdout.contains("auto-merge stays off"), "{}", o.stdout);
    let n = r.bnt(&["next"]);
    n.ok();
    assert!(n.stdout.starts_with("Phase: final-ready"), "{}", n.stdout);
}

/// The delegation still covers the job: sync tries again and turns auto-merge on
#[test]
fn sync_tries_again_while_the_delegation_stands() {
    let r = Repo::new();
    r.delegated_behind_with_enable_error();
    r.bnt(&["sync"]).ok();
    let head = r.int_head();
    assert_eq!(r.enables(&head), 2);
    assert_eq!(r.pr_head().as_deref(), Some(head.as_str()));
}

/// When a merge given by delegation cannot be carried over because the changed lines differ, the final that asks again
/// shows the inbox's delegation line
#[test]
fn delegated_offer_on_reask_after_refused_carry() {
    let r = Repo::new();
    let (_, head) = r.resolved_by_worker_with("1\nbase\nmine2\n", true);
    r.refused(&head, "a.txt");
    r.final_merge();
    assert_eq!(r.inbox_offers().len(), 1, "{:?}", r.inbox_offers());
}

/// A head where the worker kept both sides of a conflict at the end has the same changed lines in the PR (+/- lines from
/// the merge base) as at approval, so it is carried over
#[test]
fn carry_conflict_resolved_with_same_pr_lines() {
    let r = Repo::new();
    let (approved, head) = r.resolved_by_worker("1\nbase\nmine\n");
    let o = r.bnt(&["automerge", "enable"]);
    o.ok();
    assert!(r.enabled_with(&head), "{:?}", r.gh_calls());
    assert!(
        o.stdout
            .contains(&format!("{} → {}", s10(&approved), s10(&head))),
        "{}",
        o.stdout
    );
    let ev = r.last_automerge();
    assert_eq!(ev["op"], "enable", "{ev}");
    let c = &ev["carried"];
    assert_eq!(c["how"], "diff", "{ev}");
    assert_eq!(c["from"], approved.as_str(), "{ev}");
    assert_eq!(c["to"], head.as_str(), "{ev}");
    assert_eq!(c["changed"], 1, "{ev}");
}

/// A head whose resolution changed the content of the PR's added lines or removed a line of main has other changed
/// lines, so it is not carried over (the files that differ are shown)
#[test]
fn carry_refuses_conflict_resolved_with_changed_lines() {
    for resolved in ["1\nbase\nmine2\n", "1\nmine\n"] {
        let r = Repo::new();
        let (_, head) = r.resolved_by_worker(resolved);
        r.refused(&head, "a.txt");
    }
}

/// A head the worker resolved after a sync conflict whose changed lines differ from those at approval (at approval a
/// line changing 1 to one; after the resolution a line adding one before the base line) is not carried over
#[test]
fn carry_refuses_conflict_resolved_by_worker() {
    let r = Repo::new();
    r.merged_task("t1", "a.txt", "one\n");
    r.pr_create();
    r.gh_ready();
    r.pr_json(&r.int_head());
    r.approve("merge");
    r.advance_base("a.txt", "base\n");
    r.bnt(&["sync"]).fails(13);
    let wt = r.wt("t1");
    assert!(!r.git_ok(&wt, &["merge", "origin/main"]));
    std::fs::write(wt.join("a.txt"), "one\nbase\n").unwrap();
    r.git(&wt, &["add", "a.txt"]);
    r.git(&wt, &["commit", "-q", "--no-edit"]);
    let h2 = r.git(&wt, &["rev-parse", "HEAD"]);
    r.verified("t1", 0, &h2);
    r.bnt(&["merge", "t1"]).ok();
    let head = r.synced();
    r.refused(&head, "is not in");
}

/// The ledger's record alone is not trusted: a head whose merge has another change mixed in (the tree differs from
/// merge-tree) is not carried over
#[test]
fn carry_refuses_merge_with_extra_change() {
    let r = Repo::new();
    r.approved_pr();
    r.advance_base("b.txt", "base\n");
    let iwt = r.int_wt();
    r.git(&iwt, &["fetch", "-q", "origin"]);
    r.git(&iwt, &["merge", "--no-ff", "--no-commit", "origin/main"]);
    std::fs::write(iwt.join("evil.txt"), "evil\n").unwrap();
    r.git(&iwt, &["add", "."]);
    r.git(&iwt, &["commit", "-q", "-m", "Merge origin/main"]);
    // sync is up to date, so it runs VERIFY, pushes and records via=sync
    let head = r.synced();
    assert_eq!(r.pr_events().last().unwrap()["via"], "sync");
    r.refused(&head, "changes other than the merge-in");
}

/// A head whose VERIFY failed is not carried over (even if recorded as sync, the integration VERIFY did not pass on it)
#[test]
fn carry_refuses_head_without_passed_verify() {
    let r = Repo::new();
    r.approved_pr();
    r.s.db()
        .execute("UPDATE tasks SET verify='false' WHERE job=?1", [JOB])
        .unwrap();
    r.advance_base("b.txt", "base\n");
    r.bnt(&["sync"]).fails(5);
    let head = r.int_head();
    // pushed by hand, so only the record of sync is false
    r.git(&r.int_wt(), &["push", "-q", "origin", INT]);
    r.s.db()
        .execute(
            "INSERT INTO events(job, actor, ev, data, at) VALUES (?1, 'lead', 'pr', json_object('url', 'https://github.com/o/r/pull/7', 'head', ?2, 'created', json('false'), 'via', 'sync'), ?3)",
            rusqlite::params![JOB, head, banto_cli::timefmt::now_ms()],
        )
        .unwrap();
    r.pr_json(&head);
    r.refused(&head, "VERIFY has not passed");
}

/// A head where the conflict was resolved in the merge commit itself (the first parent is the approved head and the
/// second the base, but merge-tree conflicts) is not carried over
#[test]
fn carry_refuses_conflicted_base_merge_resolved_in_place() {
    let r = Repo::new();
    r.merged_task("t1", "a.txt", "one\n");
    r.pr_create();
    r.gh_ready();
    let approved = r.int_head();
    r.pr_json(&approved);
    r.approve("merge");
    r.advance_base("a.txt", "base\n");
    let iwt = r.int_wt();
    r.git(&iwt, &["fetch", "-q", "origin"]);
    assert!(!r.git_ok(&iwt, &["merge", "--no-ff", "origin/main"]));
    std::fs::write(iwt.join("a.txt"), "one\nbase\n").unwrap();
    r.git(&iwt, &["add", "a.txt"]);
    r.git(&iwt, &["commit", "-q", "--no-edit"]);
    let parents = r.git(&iwt, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert_eq!(parents.split_whitespace().nth(1), Some(approved.as_str()));
    let head = r.synced();
    assert_eq!(r.pr_events().last().unwrap()["via"], "sync");
    r.refused(&head, "conflicts");
}

/// The "Next:" after sync: if approved, to automerge enable (no final asked again first); if not, to final as before
#[test]
fn sync_next_line_decisions_to_enable_when_approved() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.pr_create();
    r.advance_base("b.txt", "base\n");
    let o = r.bnt(&["sync"]);
    o.ok();
    let next = o.stdout.lines().last().unwrap_or("").to_string();
    assert!(next.contains("final"), "{}", o.stdout);
    assert!(next.contains("again"), "{}", o.stdout);

    r.approve("merge");
    r.advance_base("c.txt", "base2\n");
    let o = r.bnt(&["sync"]);
    o.ok();
    let next = o.stdout.lines().last().unwrap_or("").to_string();
    assert!(
        next.starts_with(&format!(
            "{}{} automerge enable",
            names::NEXT_MARK,
            names::BIN
        )),
        "{}",
        o.stdout
    );
    assert!(next.contains("the approval carries over"), "{}", o.stdout);
    assert!(!next.contains("at final, ask the banto"), "{}", o.stdout);
}

// ---------------------------------------------------------------- going on after a sync returned midway

impl Repo {
    /// A sync with a short wait for the integration VERIFY
    fn sync_short(&self) -> Out {
        run(
            self.lead()
                .env(names::env_var("VERIFY_RETURN_MS"), "300")
                .args(["sync"]),
            None,
        )
    }

    /// After the approval, moves the base on and lets sync return before VERIFY does (exit 16; the merge stays on the
    /// integration and is not pushed). Returns the merge commit
    fn sync_returned_midway(&self, approved: &str) -> String {
        self.hold_verify();
        self.advance_base("b.txt", "base\n");
        let o = self.sync_short();
        o.fails(16);
        let m1 = self.int_head();
        assert_ne!(m1, approved);
        assert_ne!(
            self.remote_int().as_deref(),
            Some(m1.as_str()),
            "not pushed"
        );
        assert!(
            !self.pr_events().iter().any(|e| e["head"] == m1.as_str()),
            "{:?}",
            self.pr_events()
        );
        m1
    }

    /// Makes the integration VERIFY wait for the signal ([`Repo::release_verify`]). With a fixed `sleep`, a next sync
    /// slowed by load would find VERIFY already done and never see "running"
    fn hold_verify(&self) {
        self.s
            .db()
            .execute(
                "UPDATE tasks SET verify=?2 WHERE job=?1",
                rusqlite::params![JOB, verify_until(&self.verify_go(), "true")],
            )
            .unwrap();
    }

    fn verify_go(&self) -> PathBuf {
        self.s.dir.join("verify-go")
    }

    /// Ends the VERIFY of [`Repo::hold_verify`]
    fn release_verify(&self) {
        std::fs::write(self.verify_go(), "").unwrap();
    }

    fn wait_integration(&self) {
        self.release_verify();
        self.bnt(&["wait", "--integration", "--timeout", "60"]).ok();
        self.s
            .db()
            .execute("UPDATE tasks SET verify='true' WHERE job=?1", [JOB])
            .unwrap();
    }
}

/// sync returned midway (waiting for VERIFY, no push), the base moved on again and sync ran again: the merges pile up and
/// are pushed, and enable carries the approval over, including the midway merge that was not pushed
#[test]
fn carry_after_sync_returned_midway_and_base_advanced_again() {
    let r = Repo::new();
    let approved = r.approved_pr();
    let m1 = r.sync_returned_midway(&approved);
    // a sync while VERIFY runs does not merge either (it does not change the worktree in use)
    let c1 = r.advance_base("c.txt", "base2\n");
    let o = r.sync_short();
    o.fails(16);
    assert!(o.stderr.contains("is running"), "{}", o.stderr);
    assert_eq!(r.int_head(), m1, "no merge while VERIFY runs");
    r.wait_integration();

    let o = r.bnt(&["sync"]);
    o.ok();
    let head = r.int_head();
    assert_ne!(head, m1);
    let parents = r.git(&r.int_wt(), &["rev-list", "--parents", "-n", "1", &head]);
    assert_eq!(
        parents.split_whitespace().nth(1),
        Some(m1.as_str()),
        "merges on top"
    );
    assert_eq!(r.remote_int().as_deref(), Some(head.as_str()));
    no_force(&r.git_calls());
    r.pr_json(&head);

    let o = r.bnt(&["automerge", "enable"]);
    o.ok();
    assert!(r.enabled_with(&head), "{:?}", r.gh_calls());
    assert!(
        o.stdout
            .contains(&format!("{} → {}", s10(&approved), s10(&head))),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("2 merge-ins"), "{}", o.stdout);
    assert!(o.stdout.contains("base: b.txt"), "{}", o.stdout);
    assert!(
        o.stdout.contains(&format!("{} base: c.txt", &c1[..7])),
        "{}",
        o.stdout
    );
    let c = &r.last_automerge()["carried"];
    assert_eq!(c["from"], approved.as_str(), "{c}");
    assert_eq!(c["to"], head.as_str(), "{c}");
    assert_eq!(c["commits"], 2, "{c}");
    let steps: Vec<&str> = c["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    assert_eq!(steps, vec![m1.as_str(), head.as_str()], "{c}");
}

/// sync returned midway and ran again with no new base: no new merge, the push uses the passed VERIFY, and it is carried
/// over
#[test]
fn carry_after_sync_returned_midway_without_new_base() {
    let r = Repo::new();
    let approved = r.approved_pr();
    let m1 = r.sync_returned_midway(&approved);
    r.wait_integration();
    let o = r.bnt(&["sync"]);
    o.ok();
    assert_eq!(r.int_head(), m1, "does not merge in again");
    assert_eq!(r.remote_int().as_deref(), Some(m1.as_str()));
    r.pr_json(&m1);
    let o = r.bnt(&["automerge", "enable"]);
    o.ok();
    assert!(r.enabled_with(&m1), "{:?}", r.gh_calls());
    assert!(
        o.stdout
            .contains(&format!("{} → {}", s10(&approved), s10(&m1))),
        "{}",
        o.stdout
    );
    assert_eq!(
        r.last_automerge()["carried"]["steps"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

/// A midway step that was not pushed is not carried over when it is not a plain merge, even if only the last step is
/// sync with VERIFY passed: a step with other changes, and the merge of a worker's task (second parent not in the base)
#[test]
fn carry_refuses_unpushed_middle_step_that_is_not_a_plain_merge_in() {
    for (case, want) in [
        ("extra_change", "changes other than the merge-in"),
        ("task_merge", "is not in"),
    ] {
        let r = Repo::new();
        r.approved_pr();
        if case == "extra_change" {
            r.advance_base("b.txt", "base\n");
            let iwt = r.int_wt();
            r.git(&iwt, &["fetch", "-q", "origin"]);
            r.git(&iwt, &["merge", "--no-ff", "--no-commit", "origin/main"]);
            std::fs::write(iwt.join("evil.txt"), "evil\n").unwrap();
            r.git(&iwt, &["add", "."]);
            r.git(&iwt, &["commit", "-q", "-m", "Merge origin/main"]);
            r.advance_base("c.txt", "base2\n");
        } else {
            r.merged_task("t2", "t2.txt", "y\n");
            r.advance_base("b.txt", "base\n");
        }
        let head = r.synced();
        if case == "extra_change" {
            assert_eq!(r.pr_events().last().unwrap()["via"], "sync");
        }
        r.refused(&head, want);
    }
}

/// The last head (the PR's head) needs the push of sync and a passed VERIFY: midway steps that passed are not enough
#[test]
fn carry_requires_verify_on_last_head() {
    let r = Repo::new();
    r.approved_pr();
    r.advance_base("b.txt", "base\n");
    r.synced();
    r.s.db()
        .execute("UPDATE tasks SET verify='false' WHERE job=?1", [JOB])
        .unwrap();
    r.advance_base("c.txt", "base2\n");
    r.bnt(&["sync"]).fails(5);
    let head = r.int_head();
    r.git(&r.int_wt(), &["push", "-q", "origin", INT]);
    r.s.db()
        .execute(
            "INSERT INTO events(job, actor, ev, data, at) VALUES (?1, 'lead', 'pr', json_object('url', 'https://github.com/o/r/pull/7', 'head', ?2, 'created', json('false'), 'via', 'sync'), ?3)",
            rusqlite::params![JOB, head, banto_cli::timefmt::now_ms()],
        )
        .unwrap();
    r.pr_json(&head);
    r.refused(&head, "VERIFY has not passed");
}

// ---------------------------------------------------------------- the wait hint when sync returns

/// The arguments of `<BIN> wait …` in a hint (after `<BIN>`, the words that are wait, options or numbers)
fn wait_hint(out: &str) -> Vec<String> {
    let head = format!("{} wait ", names::BIN);
    let at = out
        .find(&head)
        .unwrap_or_else(|| panic!("no hint {head}: {out}"));
    out[at + names::BIN.len()..]
        .split_whitespace()
        .take_while(|w| {
            *w == "wait" || w.starts_with("--") || w.bytes().all(|b| b.is_ascii_digit())
        })
        .map(|w| w.trim_end_matches([',', ';', '.', ')']).to_string())
        .collect()
}

/// Both hints, when sync could not wait for VERIFY and returned and when it refused because VERIFY runs, are
/// `wait --integration`, and running it as it is waits (not exit 5 "not started")
#[test]
fn sync_returned_hint_is_wait_integration_and_waits() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.hold_verify();
    r.advance_base("b.txt", "base\n");
    let want = format!("{} wait --integration", names::BIN);
    // the first time: merges in, starts VERIFY and returns before it ends. The second: refuses because it runs
    let mut last = String::new();
    for _ in 0..2 {
        let o = r.sync_short();
        o.fails(16);
        assert!(o.stderr.contains(&want), "{}", o.stderr);
        assert!(
            !o.stderr.contains("wait --verify --integration"),
            "{}",
            o.stderr
        );
        last = o.stderr;
    }
    let mut args = wait_hint(&last);
    assert_eq!(
        args,
        ["wait", "--integration", "--timeout", "1800"],
        "{last}"
    );
    // a shorter limit, so that a fault does not hang the test
    args[3] = "60".to_string();
    r.release_verify();
    let o = run(r.lead().args(&args), None);
    o.ok();
    assert!(
        o.stdout.contains("Got: VERIFY passed (integration)"),
        "{}",
        o.stdout
    );
}

/// The user says to ask about everything while sync turns auto-merge on again at the pushed head: without an approval of
/// the user it goes off again, and with one it stays on, whether or not the config asks
#[test]
fn go_off_while_sync_turns_auto_merge_on_again() {
    for (approved, asked) in [(false, false), (true, true), (true, false)] {
        let r = Repo::new();
        if approved {
            r.automerge_on();
        } else {
            r.unasked_automerge_on();
        }
        if !asked {
            r.s.write_config("schema = 1\n[ask]\nremove = [\"main-merge\"]\n");
        }
        r.advance_base("b.txt", "base\n");
        r.clear_calls();
        let o = r.during_enable(r.lead().args(["sync"]), || {
            let mut c = r.s.banto();
            c.env("PATH", path_with_git())
                .env(names::env_var("GH_BIN"), r.s.dir.join("fake-gh"))
                .args(["go", "off"]);
            run(&mut c, None).ok();
        });
        o.ok();
        let head = r.int_head();
        assert_eq!(r.enables(&head), 1);
        if approved {
            assert_eq!(r.pr_head(), Some(head));
        } else {
            assert_eq!(r.pr_head(), None);
            assert!(o.stdout.contains("turned off again"), "{}", o.stdout);
            let ev = r.last_automerge();
            assert_eq!(ev["why"], "ask-all", "{ev}");
            let last = r
                .gh_calls()
                .into_iter()
                .rfind(|c| c.starts_with("pr merge"));
            assert_eq!(last.as_deref(), Some("pr merge 7 --disable-auto"));
        }
    }
}

/// go off could not turn auto-merge off, and sync does it before its push: finish hold waits for the question
#[test]
fn finish_hold_after_sync_turned_off_what_go_off_left_on() {
    let r = Repo::new();
    r.automerge_on();
    r.s.write_config("schema = 1\n[ask]\nremove = [\"main-merge\"]\n");
    r.s.db()
        .execute(
            "UPDATE messages SET superseded=1 WHERE job=?1 AND approve='merge'",
            [JOB],
        )
        .unwrap();
    let fail = r.s.dir.join("gh/merge-fail");
    r.gh_file("merge-fail", "");
    let mut c = r.s.banto();
    c.env("PATH", path_with_git())
        .env(names::env_var("GH_BIN"), r.s.dir.join("fake-gh"))
        .args(["go", "off"]);
    run(&mut c, None).fails(13);
    std::fs::remove_file(fail).unwrap();
    r.advance_base("b.txt", "base\n");
    run(r.lead().args(["sync"]), None).ok();
    assert_eq!(r.pr_head(), None);
    run(r.lead().args(["inbox"]), None).ok();
    let o = run(
        r.lead().args(["finish", "hold", "--result", "success"]),
        None,
    );
    o.fails(5);
    assert!(o.stderr.contains("post question"), "{}", o.stderr);
}

/// The same, but GitHub merged the PR before sync could turn auto-merge off again: the next digest of the banto has it
#[test]
fn digest_lists_a_sync_that_go_off_came_too_late_for() {
    let r = Repo::new();
    r.unasked_automerge_on();
    r.advance_base("b.txt", "base\n");
    let o = r.during_enable(r.lead().args(["sync"]), || {
        let mut c = r.s.banto();
        c.env("PATH", path_with_git())
            .env(names::env_var("GH_BIN"), r.s.dir.join("fake-gh"))
            .args(["go", "off"]);
        run(&mut c, None).ok();
        r.gh_file(
            "pr.json",
            &format!(
                r#"{{"url":"https://github.com/o/r/pull/7","number":7,"state":"MERGED","headRefOid":"{}","mergeCommit":{{"oid":"{}"}}}}"#,
                r.int_head(),
                "c".repeat(40)
            ),
        );
    });
    assert!(
        o.stdout.contains("MERGED") || o.stderr.contains("MERGED"),
        "{}\n{}",
        o.stdout,
        o.stderr
    );
    run(r.lead().arg("next"), None).ok();
    let prompt = serde_json::json!({"session_id": BANTO_SID, "hook_event_name": "UserPromptSubmit", "prompt": "good morning"});
    let o = run(
        r.s.banto().args(["hook", "user-prompt"]),
        Some(&prompt.to_string()),
    );
    let v: serde_json::Value = serde_json::from_str(o.stdout.trim()).unwrap();
    let text = v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        text.lines()
            .any(|l| l.starts_with("1. ") && l.ends_with("https://github.com/o/r/pull/7")),
        "{text}"
    );
}

/// Sync turned the auto-merge without an approval off, and the approval that is needed now does not carry to the pushed
/// head. The user merged the PR by hand after the job closed: the digest of the banto does not list it
#[test]
fn digest_leaves_out_a_merge_by_hand_after_sync_refused() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.pr_create();
    r.gh_ready();
    r.pr_json(&r.int_head());
    r.s.write_config("schema = 1\n[ask]\nremove = [\"main-merge\"]\n");
    r.bnt(&["verify", "--integration"]).ok();
    r.bnt(&["automerge", "enable"]).ok();
    assert!(r.last_automerge()["go"].is_i64());

    r.s.write_config("");
    r.approve("merge");
    r.merged_task("t2", "t2.txt", "y\n");
    r.bnt(&["sync"]).ok();
    let ev = r.last_automerge();
    assert_eq!((&ev["op"], &ev["via"]), (&"refuse".into(), &"sync".into()));

    let head = r.int_head();
    r.bnt(&["inbox"]).ok();
    run(
        r.lead().args(["finish", "done", "--result", "abort"]),
        Some("close\n"),
    )
    .ok();
    r.gh_file(
        "pr.json",
        &format!(
            r#"{{"url":"https://github.com/o/r/pull/7","number":7,"state":"MERGED","headRefOid":"{head}","mergeCommit":{{"oid":"{}"}}}}"#,
            "c".repeat(40)
        ),
    );
    r.bnt(&["hook", names::HOOK_HELD_PR]).ok();
    let prompt = serde_json::json!({"session_id": BANTO_SID, "hook_event_name": "UserPromptSubmit", "prompt": "good morning"});
    let o = run(
        r.s.banto().args(["hook", "user-prompt"]),
        Some(&prompt.to_string()),
    );
    o.ok();
    assert_eq!(o.stdout, "");
}

/// A question that came while auto-merge was on holds the turning on again without an approval: sync pushes, leaves
/// auto-merge off and names the question. After the answer it goes on
#[test]
fn sync_leaves_auto_merge_off_while_a_question_is_open() {
    let r = Repo::new();
    r.merged_task("t1", "t1.txt", "x\n");
    r.pr_create();
    r.gh_ready();
    r.pr_json(&r.int_head());
    r.s.write_config("schema = 1\n[ask]\nremove = [\"main-merge\", \"other-decisions\"]\n");
    r.bnt(&["verify", "--integration"]).ok();
    r.bnt(&["automerge", "enable"]).ok();
    let q = run(
        r.lead().args(["post", "question", "--why", "banto"]),
        Some(&decisions_body(1, false)),
    )
    .message_id();
    r.advance_base("b.txt", "base\n");
    r.clear_calls();
    let o = r.bnt(&["sync"]);
    o.fails(5);
    assert!(o.stderr.contains(&format!("question {q}")), "{}", o.stderr);
    let head = r.int_head();
    assert_eq!(r.remote_int().as_deref(), Some(head.as_str()));
    assert_eq!((r.enables(&head), r.pr_head()), (0, None));

    run(
        r.s.banto()
            .env("PATH", path_with_git())
            .args(["post", "answer", &q.to_string()]),
        Some("go ahead"),
    )
    .ok();
    r.pr_json(&head);
    r.bnt(&["automerge", "enable"]).ok();
    assert_eq!(r.enables(&head), 1);
}
