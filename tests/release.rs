//! scripts/install.sh (which builds a commit and runs `bnt self install` of it; here the binary is given with --bin)
//! and bnt-rollback.
//! Always with a throwaway HOME and a throwaway git repository; the real ~/.claude and ~/.local are never touched.
//! Children start from Command::env_clear() and get only HOME, PATH, TMPDIR and the git names.
//! The binary to install is the real bnt (CARGO_BIN_EXE_bnt, so the smoke test passes) or a sh that wraps it and fails
//! only some commands.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[path = "common/install.rs"]
mod install;

use std::cell::RefCell;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use banto_cli::agent::claude::{
    PLUGIN_DIR_REL, PLUGIN_HOOKS_JSON, SETTINGS_JSON_REL as CLAUDE_SETTINGS_JSON_REL,
};
use banto_cli::names::{
    BIN, BIN_LINK_REL, CONFIG_DIR, CONFIG_FILE, DB_FILE, DOCS_DIR_REL, INSTALL_APPROVED_ENV,
    INSTALL_FIRST_ENV, INSTALL_JOB_ENV, OLD_PLACE_REL, RELEASES_REL, ROLLBACK_REL, STATE_ROOT_REL,
    STATS_BIN, XDG_CONFIG_DEFAULT_REL, env_var,
};

const SQLITE3: &str = "/usr/bin/sqlite3";
const REAL_BNT: &str = env!("CARGO_BIN_EXE_bnt");

/// Where earlier versions put their source install script (relative to `$HOME`, next to the symlink); an install
/// removes it
fn retired_install_rel() -> String {
    let dir = Path::new(BIN_LINK_REL).parent().unwrap();
    format!("{}/{BIN}-install", dir.display())
}

/// The throwaway root ([`install::InstallRoot`]), with home/ and repo/ in it
struct Sandbox {
    b: install::InstallRoot,
    /// The install approval (job, message ID). With a ledger, it goes in BANTO_INSTALL_APPROVED and BANTO_INSTALL_JOB
    /// (install.sh cannot pass approval arguments); without one, BANTO_INSTALL_FIRST=1 ([`Sandbox::cmd`])
    approval: RefCell<Option<(String, i64)>>,
}

impl std::ops::Deref for Sandbox {
    type Target = install::InstallRoot;
    fn deref(&self) -> &install::InstallRoot {
        &self.b
    }
}

fn src_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The placed plugin's hooks.json (relative to `$HOME`)
fn plugin_hooks_rel() -> PathBuf {
    Path::new(PLUGIN_DIR_REL).join(PLUGIN_HOOKS_JSON)
}

/// The guides and the plugin hooks.json under HOME `home` (in hooks.json, `abs`, the absolute HOME, goes back to @HOME@)
fn shipped_in(home: &Path, abs: &str) -> Vec<Vec<u8>> {
    let mut v: Vec<Vec<u8>> = common::doc_files()
        .into_iter()
        .map(|f| fs::read(home.join(DOCS_DIR_REL).join(f)).unwrap())
        .collect();
    let hooks = fs::read_to_string(home.join(plugin_hooks_rel())).unwrap();
    v.push(hooks.replace(abs, "@HOME@").into_bytes());
    v
}

/// The guides and hooks.json right after v1..vn were installed (the same shape as [`Sandbox::shipped`])
fn template_shipped(n: usize) -> Vec<Vec<u8>> {
    let tpl = installed_template(n);
    shipped_in(
        &tpl.join("home"),
        &fs::read_to_string(tpl.join("home-path")).unwrap(),
    )
}

/// The template of [`Sandbox::installed`]: home/ and repo/ after installing v1..vn, the original HOME path in home-path,
/// and the versions in vers. vn copies the template of vn-1 and installs once. Made again on every test run
fn installed_template(n: usize) -> common::Template {
    common::template(
        &format!("release-installed-{n}"),
        common::run_key(),
        |dst| {
            let (sb, mut vers) = if n == 1 {
                (Sandbox::new(), Vec::new())
            } else {
                Sandbox::installed(n - 1)
            };
            let v = sb.commit_docs(&format!("tpl{n}"));
            sb.ok(sb.install(&[]));
            assert_eq!(sb.current(), v);
            vers.push(v);
            common::copy_tree(&sb.home(), &dst.join("home"));
            common::copy_tree(&sb.repo(), &dst.join("repo"));
            if n > 1 {
                link_same_bins(&installed_template(n - 1), dst);
            }
            fs::write(dst.join("home-path"), sb.home().display().to_string()).unwrap();
            fs::write(dst.join("vers"), vers.join("\n")).unwrap();
        },
    )
}

/// In template `dst`, replace each releases/<version>/bnt that is the same (size, mtime, content) as that version in the
/// template before, `prev`, with a hardlink to it. Otherwise each template keeps its own copy of about 16 MB per version
/// in the test temp folder after the run. Templates are not written to, and the `cp -Rp` that copies them does not keep
/// hardlinks, so the copies of a test are separate files. The mtime of the version folder is put back
fn link_same_bins(prev: &Path, dst: &Path) {
    for e in fs::read_dir(dst.join("home").join(RELEASES_REL)).unwrap() {
        let dir = e.unwrap().path();
        let p = dir.join(BIN);
        let q = prev
            .join("home")
            .join(RELEASES_REL)
            .join(dir.file_name().unwrap())
            .join(BIN);
        let (Ok(pm), Ok(qm)) = (fs::symlink_metadata(&p), fs::symlink_metadata(&q)) else {
            continue;
        };
        if !pm.is_file()
            || !qm.is_file()
            || pm.len() != qm.len()
            || pm.modified().unwrap() != qm.modified().unwrap()
            || fs::read(&p).unwrap() != fs::read(&q).unwrap()
        {
            continue;
        }
        let dir_mtime = fs::metadata(&dir).unwrap().modified().unwrap();
        fs::remove_file(&p).unwrap();
        fs::hard_link(&q, &p).unwrap();
        fs::File::open(&dir)
            .unwrap()
            .set_modified(dir_mtime)
            .unwrap();
    }
}

/// What [`Sandbox::snapshot`] reads: (path, content) of each file a switch can change
type Snapshot = Vec<(String, Vec<u8>)>;

/// One line of history (not the # header)
#[derive(Debug, Clone)]
struct Hist {
    kind: String,
    ver: String,
    prev: String,
    result: String,
    sha: String,
    note: String,
    /// The job in column 8 (install lines only; None for a 7-column line)
    job: Option<String>,
}

impl Sandbox {
    /// Only the root, tmp/ and the fakes (no home/ or repo/)
    fn empty() -> Self {
        Sandbox {
            b: install::InstallRoot::new("release"),
            approval: RefCell::new(None),
        }
    }

    fn new() -> Self {
        let sb = Sandbox::empty();
        fs::create_dir_all(sb.home()).unwrap();
        fs::create_dir_all(sb.repo().join("scripts")).unwrap();
        fs::create_dir_all(sb.repo().join("tests/common")).unwrap();
        for f in ["install.sh", "bnt-rollback"] {
            fs::copy(
                src_dir().join("scripts").join(f),
                sb.repo().join("scripts").join(f),
            )
            .unwrap();
        }
        // The smoke test uses the fake hc of the SHA being installed
        fs::copy(
            src_dir().join("tests/common/fake-hc.sh"),
            sb.repo().join("tests/common/fake-hc.sh"),
        )
        .unwrap();
        fs::create_dir_all(sb.repo().join("share/docs")).unwrap();
        for f in common::doc_files() {
            fs::copy(
                src_dir().join("share/docs").join(f),
                sb.repo().join("share/docs").join(f),
            )
            .unwrap();
        }
        common::copy_tree(
            &src_dir().join("share/plugin"),
            &sb.repo().join("share/plugin"),
        );
        // the sdk-host sources of the bundle (package.json, bin/, src/, launcher/)
        fs::create_dir_all(sb.repo().join("sdk-host")).unwrap();
        fs::copy(
            src_dir().join("sdk-host/package.json"),
            sb.repo().join("sdk-host/package.json"),
        )
        .unwrap();
        for d in ["bin", "src", "launcher"] {
            common::copy_tree(
                &src_dir().join("sdk-host").join(d),
                &sb.repo().join("sdk-host").join(d),
            );
        }
        sb.ok(sb.git(&["init", "-q"]));
        sb.ok(sb.git(&["add", "-A"]));
        sb.ok(sb.git(&["commit", "-q", "-m", "init"]));
        sb
    }

    /// A Sandbox with the state (home/, repo/) after making v1..vn with `commit_docs` and installing each with
    /// install.sh, and the short hashes of the versions (oldest first). The state comes from a real install once per run
    /// and is reused ([`installed_template`]). Only for setting up a test; tests of the install itself run a real one
    fn installed(n: usize) -> (Sandbox, Vec<String>) {
        let tpl = installed_template(n);
        let sb = Sandbox::empty();
        common::copy_tree(&tpl.join("home"), &sb.home());
        common::copy_tree(&tpl.join("repo"), &sb.repo());
        // Replace the absolute HOME of the copied template with this root's (the symlink and the plugin hooks.json)
        let old = fs::read_to_string(tpl.join("home-path")).unwrap();
        let target = fs::read_link(sb.link()).unwrap();
        let rest = target.strip_prefix(&old).unwrap();
        fs::remove_file(sb.link()).unwrap();
        std::os::unix::fs::symlink(sb.home().join(rest), sb.link()).unwrap();
        let stats = sb.link().with_file_name(STATS_BIN);
        if let Ok(t) = fs::read_link(&stats) {
            fs::remove_file(&stats).unwrap();
            let rest = t.strip_prefix(&old).unwrap();
            std::os::unix::fs::symlink(sb.home().join(rest), &stats).unwrap();
        }
        let mut hooks = vec![sb.home().join(plugin_hooks_rel())];
        for e in fs::read_dir(sb.rel()).unwrap() {
            let p = e.unwrap().path().join("plugin").join(PLUGIN_HOOKS_JSON);
            if p.is_file() {
                hooks.push(p);
            }
        }
        let new = sb.home().display().to_string();
        for p in hooks {
            let mtime = fs::metadata(&p).unwrap().modified().unwrap();
            let t = fs::read_to_string(&p).unwrap();
            assert!(t.contains(&old), "{}", p.display());
            fs::write(&p, t.replace(&old, &new)).unwrap();
            // Pruning goes by the mtime of releases/; rewriting the content keeps it
            fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(mtime)
                .unwrap();
        }
        let vers = fs::read_to_string(tpl.join("vers"))
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        (sb, vers)
    }

    fn repo(&self) -> PathBuf {
        self.root.join("repo")
    }

    fn cmd(&self, prog: &str) -> Command {
        let mut c = self.cmd_with_path(prog, &std::env::var("PATH").unwrap_or_default());
        c.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .current_dir(self.repo());
        // The names come only from the variables above, never guessed (as in the other tests)
        common::no_ident_guess(&mut c);
        // The approval gate: first install without a ledger, otherwise the approval from grant_install
        if !self.state().join(DB_FILE).exists() {
            c.env(env_var(INSTALL_FIRST_ENV), "1");
        } else if let Some((job, id)) = self.approval.borrow().as_ref() {
            c.env(env_var(INSTALL_APPROVED_ENV), id.to_string())
                .env(env_var(INSTALL_JOB_ENV), job);
        }
        c
    }

    /// A cmd with no approval inputs at all (the gate tests pass them as arguments)
    fn bare_cmd(&self, prog: &str) -> Command {
        let mut c = self.cmd(prog);
        for k in [INSTALL_APPROVED_ENV, INSTALL_JOB_ENV, INSTALL_FIRST_ENV] {
            c.env_remove(env_var(k));
        }
        c
    }

    /// Point job `job` in ledger `db` at this repo (its base the current branch) with its PR merged as the current HEAD, add the
    /// banto's answer (approve) and return the message ID. Later commits on the branch contain the merged head
    fn answer(&self, db: &Path, job: &str, approve: Option<&str>) -> i64 {
        let base = self.ok(self.git(&["rev-parse", "--abbrev-ref", "HEAD"]));
        let c = rusqlite::Connection::open(db).unwrap();
        c.execute(
            "UPDATE jobs SET kind='repo', repo=?1, base=?2 WHERE name=?3",
            rusqlite::params![self.repo().display().to_string(), base.trim(), job],
        )
        .unwrap();
        drop(c);
        let head = self.ok(self.git(&["rev-parse", "HEAD"]));
        pr_merged(db, job, head.trim(), head.trim());
        install::add_answer(db, job, approve)
    }

    /// Put the install approval (--approve merge,install) of job `job` in ledger `db` and pass it to later installs
    fn grant_install(&self, db: &Path, job: &str) -> i64 {
        let id = self.answer(db, job, Some("merge,install"));
        *self.approval.borrow_mut() = Some((job.to_string(), id));
        id
    }

    fn git(&self, args: &[&str]) -> Output {
        self.cmd("git")
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, out: Output) -> String {
        assert!(
            out.status.success(),
            "status {:?}\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn head_short(&self) -> String {
        self.ok(self.git(&["rev-parse", "--short", "HEAD"]))
            .trim()
            .to_string()
    }

    /// Add an empty commit and return its short hash. The message changes every time (empty commits with the same parent
    /// in the same second are the same content, so a commit meant for another branch would get the same SHA)
    fn commit(&self) -> String {
        static N: AtomicUsize = AtomicUsize::new(0);
        let msg = format!("next {}", N.fetch_add(1, Ordering::Relaxed));
        self.ok(self.git(&["commit", "-q", "--allow-empty", "-m", &msg]));
        self.head_short()
    }

    /// Commit a change to the guide (worker.md) and the plugin hooks.json for each version
    fn commit_docs(&self, tag: &str) -> String {
        let worker = self.repo().join("share/docs/worker.md");
        let mut t = fs::read_to_string(&worker).unwrap();
        t.push_str(&format!("\n<!-- version {tag} -->\n"));
        fs::write(&worker, t).unwrap();
        let hooks = self.repo().join("share/plugin").join(PLUGIN_HOOKS_JSON);
        let mut v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&hooks).unwrap()).unwrap();
        v["x-test-version"] = serde_json::Value::String(tag.to_string());
        fs::write(&hooks, serde_json::to_string_pretty(&v).unwrap()).unwrap();
        self.ok(self.git(&["add", "-A"]));
        self.ok(self.git(&["commit", "-q", "-m", tag]));
        self.head_short()
    }

    /// install.sh (the real bnt passed with --bin)
    fn install(&self, extra: &[&str]) -> Output {
        self.install_bin(Path::new(REAL_BNT), extra)
    }

    fn install_bin(&self, bin: &Path, extra: &[&str]) -> Output {
        self.cmd("sh")
            .arg(self.repo().join("scripts/install.sh"))
            .arg("--bin")
            .arg(self.placed(bin))
            .args(extra)
            .output()
            .unwrap()
    }

    /// install.sh <SHA> --bin <bin> (the one in the repository's scripts/)
    fn bnt_install(&self, sha: &str, bin: &Path) -> Output {
        self.cmd("sh")
            .arg(self.repo().join("scripts/install.sh"))
            .arg(sha)
            .arg("--bin")
            .arg(self.placed(bin))
            .output()
            .unwrap()
    }

    /// `bin` in a folder of its own with the real bnt-stats next to it (install.sh takes bnt-stats from next to the
    /// binary). The real bnt is used where it is
    fn placed(&self, bin: &Path) -> PathBuf {
        if bin == Path::new(REAL_BNT) {
            return bin.to_path_buf();
        }
        let dir = self.root.join("bins").join(bin.file_name().unwrap());
        fs::create_dir_all(&dir).unwrap();
        fs::copy(bin, dir.join(BIN)).unwrap();
        common::make_executable(&dir.join(BIN));
        let stats = dir.join(STATS_BIN);
        if fs::symlink_metadata(&stats).is_err() {
            std::os::unix::fs::symlink(Path::new(REAL_BNT).with_file_name(STATS_BIN), &stats)
                .unwrap();
        }
        dir.join(BIN)
    }

    fn rollback(&self, args: &[&str]) -> Output {
        self.rollback_env(args, &[])
    }

    fn rollback_env(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        let mut c = self.cmd("sh");
        c.arg(self.home().join(ROLLBACK_REL)).args(args);
        for (k, v) in envs {
            c.env(k, v);
        }
        c.output().unwrap()
    }

    /// A sh that wraps the real bnt and exits 1 only when the arguments are `fail_on` (the whole list, space separated; `version` does not fail `version --json`)
    fn failing_bin(&self, fail_on: &str) -> PathBuf {
        let p = self.root.join(format!("bnt-fails-{fail_on}"));
        fs::write(
            &p,
            format!("#!/bin/sh\n[ \"$*\" = '{fail_on}' ] && exit 1\nexec '{REAL_BNT}' \"$@\"\n"),
        )
        .unwrap();
        common::make_executable(&p);
        p
    }

    fn history(&self) -> Vec<Hist> {
        self.history_rows()
            .into_iter()
            .map(|f| {
                // install lines have 8 columns (lines that tests write have 7); rollback and seed lines have 7
                assert!(
                    f.len() == 7 || (f.len() == 8 && f[1] == "install"),
                    "wrong number of columns in history: {f:?}"
                );
                Hist {
                    kind: f[1].clone(),
                    ver: f[2].clone(),
                    prev: f[3].clone(),
                    result: f[4].clone(),
                    sha: f[5].clone(),
                    note: f[6].clone(),
                    job: f.get(7).cloned(),
                }
            })
            .collect()
    }

    fn releases(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(self.rel())
            .unwrap()
            .map(|e| e.unwrap())
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    /// What a switch can change, as it is now ([`install::InstallRoot::snapshot_with`], and the retired install script)
    fn snapshot(&self) -> Snapshot {
        self.snapshot_with(&[self.home().join(retired_install_rel())])
    }

    /// The guides and hooks.json in place now (the HOME in hooks.json goes back to @HOME@; compare with [`template_shipped`])
    fn shipped(&self) -> Vec<Vec<u8>> {
        shipped_in(&self.home(), &self.home().display().to_string())
    }
}

#[test]
fn install_twice_then_rollback_and_reinstall() {
    let (sb, v) = Sandbox::installed(1);
    let h1 = v[0].clone();
    assert_eq!(sb.current(), h1);
    assert!(sb.home().join(ROLLBACK_REL).is_file());
    assert!(!sb.home().join(retired_install_rel()).exists());
    // Nothing to go back to after the first install (refuses and keeps the symlink)
    assert!(!sb.rollback(&[]).status.success());
    assert_eq!(sb.current(), h1);

    let h2 = sb.commit();
    sb.ok(sb.install(&[]));
    assert_eq!(sb.current(), h2);

    // Installing the same version again does not make it its own rollback target
    sb.ok(sb.install(&[]));
    assert_eq!(sb.current(), h2);
    let out = sb.ok(sb.rollback(&[]));
    assert_eq!(sb.current(), h1);
    assert!(out.contains(&h1) && out.contains("version"), "{out}");

    // At h1, install h2 again: the version before is h1, and rolling back goes to h1
    sb.ok(sb.git(&["checkout", "-q", &h2]));
    sb.ok(sb.install(&[]));
    assert_eq!(sb.current(), h2);
    assert_eq!(sb.history().last().unwrap().prev, h1);
    sb.ok(sb.rollback(&[]));
    assert_eq!(sb.current(), h1);

    // Roll back to a chosen hash
    sb.ok(sb.rollback(&[&h2]));
    assert_eq!(sb.current(), h2);

    // A version that does not exist is refused, and the symlink stays
    let out = sb.rollback(&["0000000"]);
    assert!(!out.status.success());
    assert_eq!(sb.current(), h2);
}

/// A version that passes is switched to, and history gets one line (time, SHA, the version before, the smoke test result)
#[test]
fn passing_install_appends_one_history_line() {
    let (sb, v) = Sandbox::installed(1);
    let h1 = v[0].clone();
    let h2 = sb.commit();
    let full = sb.ok(sb.git(&["rev-parse", "HEAD"])).trim().to_string();
    let before = sb.history().len();
    sb.ok(sb.bnt_install(&full, Path::new(REAL_BNT)));
    assert_eq!(sb.current(), h2);
    let h = sb.history();
    assert_eq!(h.len(), before + 1, "{h:?}");
    let last = h.last().unwrap();
    assert_eq!(
        (
            last.kind.as_str(),
            last.ver.as_str(),
            last.prev.as_str(),
            last.result.as_str(),
            last.sha.as_str()
        ),
        ("install", h2.as_str(), h1.as_str(), "ok", full.as_str())
    );
    // bnt next reads the same line: this commit is installed, and it is the current version
    let text = fs::read_to_string(sb.rel().join("history")).unwrap();
    let ok = banto_cli::guide::install_history(&text, &full).and_then(|h| h.ok);
    assert_eq!(ok.map(|(_, ver)| ver), Some(h2.clone()), "{text}");
    let cur = banto_cli::guide::current_version(&text).unwrap();
    assert_eq!(
        (cur.ver.as_str(), cur.sha.as_deref()),
        (h2.as_str(), Some(full.as_str()))
    );
    // The time (first column) is ISO 8601
    let text = fs::read_to_string(sb.rel().join("history")).unwrap();
    let date = text.lines().last().unwrap().split('\t').next().unwrap();
    assert!(
        date.len() >= 19 && date.as_bytes()[4] == b'-' && date.as_bytes()[10] == b'T',
        "{date}"
    );
    // Each version keeps its bnt, guides and hooks.json
    for f in common::doc_files() {
        assert!(sb.rel().join(&h2).join("docs").join(f).is_file(), "{f}");
    }
    assert!(
        sb.rel()
            .join(&h2)
            .join("plugin")
            .join(PLUGIN_HOOKS_JSON)
            .is_file()
    );
    // No throwaway worktree or staging is left
    let wts = sb.ok(sb.git(&["worktree", "list"]));
    assert_eq!(wts.lines().count(), 1, "{wts}");
    assert!(
        fs::read_dir(sb.root.join("tmp")).unwrap().next().is_none(),
        "tmp was left"
    );
    assert!(
        !fs::read_dir(sb.rel()).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with('.')),
        "staging was left"
    );
}

/// A version that fails the smoke test switches nothing and writes ng-smoke to history
#[test]
fn smoke_failure_switches_nothing_and_records_ng() {
    let (sb, v) = Sandbox::installed(1);
    let a = v[0].clone();
    let before = sb.snapshot();
    let b = sb.commit_docs("B");
    let bad = sb.failing_bin("status");
    let out = sb.install_bin(&bad, &[]);
    assert!(
        !out.status.success(),
        "installed a version that fails the smoke test"
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("smoke test failed"), "{err}");
    assert_eq!(sb.snapshot(), before, "a failed version switched something");
    assert_eq!(sb.current(), a);
    assert!(
        !sb.rel().join(&b).exists(),
        "put a failed version in releases"
    );
    let last = sb.history().last().unwrap().clone();
    assert_eq!(
        (
            last.kind.as_str(),
            last.ver.as_str(),
            last.prev.as_str(),
            last.result.as_str()
        ),
        ("install", b.as_str(), a.as_str(), "ng-smoke")
    );
    // A failed version is not a rollback target (there is none, so it refuses)
    assert!(!sb.rollback(&[]).status.success());
    assert_eq!(sb.current(), a);
    // The real bnt whose slot fails through the login shell: exit 1, nothing switched, the agent's plugins not touched
    let c = sb.commit();
    let zsh = sb.root.join("nodes/zsh");
    fs::write(&zsh, "#!/bin/sh\nexit 1\n").unwrap();
    common::make_executable(&zsh);
    let calls = claude_calls(&sb);
    let out = sb
        .cmd("sh")
        .env("SHELL", &zsh)
        .arg(sb.repo().join("scripts/install.sh"))
        .args(["--bin", REAL_BNT])
        .output()
        .unwrap();
    let (code, err) = code_and_err(&out);
    assert_eq!(code, Some(1), "{err}");
    assert_eq!(sb.snapshot(), before);
    assert_eq!(claude_calls(&sb), calls);
    assert!(
        !sb.rel().join(&c).exists(),
        "put a failed version in releases"
    );
    let last = sb.history().last().unwrap().clone();
    assert_eq!(
        (last.ver.as_str(), last.result.as_str()),
        (c.as_str(), "ng-smoke")
    );
    // The same on a first install (no symlink, no guides)
    let sb2 = Sandbox::new();
    sb2.commit();
    assert!(!sb2.install_bin(&bad, &[]).status.success());
    assert!(fs::symlink_metadata(sb2.link()).is_err());
    for f in common::doc_files() {
        assert!(!sb2.docs().join(f).exists(), "{f}");
    }
    assert_eq!(sb2.history().last().unwrap().result, "ng-smoke");
}

/// A rollback to a version whose bnt has no `self install --repo` (from before scripts/install.sh installed with it)
/// warns that scripts/install.sh cannot install that version, and still goes back (exit 0). A rollback to a version that
/// has it does not warn
#[test]
fn rollback_to_a_version_before_install_sh_warns() {
    let (sb, v) = Sandbox::installed(2);
    let (h1, h2) = (v[0].clone(), v[1].clone());
    let out = sb.rollback(&[]);
    let (code, err) = code_and_err(&out);
    assert_eq!((code, sb.current()), (Some(0), h1.clone()), "{err}");
    assert!(!err.contains("scripts/install.sh"), "{err}");
    sb.ok(sb.rollback(&[&h2]));
    // h1 becomes a version whose bnt answers self install --help without --repo (removed first: the template may share
    // the file through a hard link)
    let bin = sb.rel().join(&h1).join(BIN);
    fs::remove_file(&bin).unwrap();
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\nif [ \"$1 $2 $3\" = 'self install --help' ]; then\n  echo 'Usage: bnt self install (--approved <message ID> --job <job> | --first-install) [--force]'\n  exit 0\nfi\nexec '{REAL_BNT}' \"$@\"\n"
        ),
    )
    .unwrap();
    common::make_executable(&bin);
    let out = sb.rollback(&[&h1]);
    let (code, err) = code_and_err(&out);
    assert_eq!((code, sb.current()), (Some(0), h1.clone()), "{err}");
    assert!(
        err.contains(&h1) && err.contains("scripts/install.sh"),
        "{err}"
    );
}

/// After A, B, C, a rollback with no argument goes to B and again to A (it does not go back and forth). The guides and hooks.json are those of that version
#[test]
fn rollback_walks_back_through_history_with_docs() {
    // After installing A, B and C (their guides and hooks.json differ). What each had right after its install comes from the templates
    let (sb, vers) = Sandbox::installed(3);
    let shipped: std::collections::HashMap<String, Vec<Vec<u8>>> = vers
        .iter()
        .enumerate()
        .map(|(i, h)| (h.clone(), template_shipped(i + 1)))
        .collect();
    let (a, b, c) = (&vers[0], &vers[1], &vers[2]);
    assert_eq!(sb.shipped(), shipped[c]);
    assert_ne!(shipped[a], shipped[b]);
    assert_ne!(shipped[b], shipped[c]);

    let out = sb.ok(sb.rollback(&[]));
    assert!(out.contains(&format!("Current version: {b}")), "{out}");
    assert_eq!(&sb.current(), b);
    assert_eq!(
        sb.shipped(),
        shipped[b],
        "not back to the guides and hooks.json of B"
    );

    sb.ok(sb.rollback(&[]));
    assert_eq!(&sb.current(), a, "went back and forth between A and B");
    assert_eq!(sb.shipped(), shipped[a]);

    // Nothing before A: refuses and changes nothing
    assert!(!sb.rollback(&[]).status.success());
    assert_eq!(&sb.current(), a);

    // --list shows history (three installs and two rollbacks)
    let list = sb.ok(sb.rollback(&["--list"]));
    for h in &vers {
        assert!(list.contains(h.as_str()), "{list}");
    }
    assert_eq!(list.matches("\trollback\t").count(), 2, "{list}");
    assert!(list.contains(&format!("Current version: {a}")), "{list}");

    // Pick C by hash, then with no argument B, then A
    sb.ok(sb.rollback(&[c]));
    assert_eq!(&sb.current(), c);
    assert_eq!(sb.shipped(), shipped[c]);
    sb.ok(sb.rollback(&[]));
    assert_eq!(&sb.current(), b);
    sb.ok(sb.rollback(&[]));
    assert_eq!(&sb.current(), a);

    // A new install starts from that version (D, then C, then B)
    let d = sb.commit_docs("D");
    sb.ok(sb.install(&[]));
    assert_eq!(sb.current(), d);
    sb.ok(sb.rollback(&[]));
    assert_eq!(&sb.current(), c);
    assert_eq!(sb.shipped(), shipped[c]);
}

/// The real ledger is only read: the new version opens a copy, and the content and mtime of the ledger are the same before and after
#[test]
fn ledger_is_only_read_and_copy_is_opened_by_new_version() {
    // A first install without a ledger skips the check
    let (sb, _) = Sandbox::installed(1);
    assert!(sb.history().last().unwrap().note.contains("no ledger"));

    // Make a ledger with the real bnt and two jobs (the WAL is written too)
    let db = sb.state().join(DB_FILE);
    for name in ["20261116-real-a", "20261116-real-b"] {
        let o = Command::new(REAL_BNT)
            .env_clear()
            .env("HOME", sb.home())
            .env(env_var("DEV"), "1")
            .env(env_var("CONFIG"), "none")
            .args(["dev", "seed-job", name])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    assert!(db.is_file());
    sb.grant_install(&db, "20261116-real-a");
    let rows = |db: &Path| -> i64 {
        let c = rusqlite::Connection::open(db).unwrap();
        c.query_row("select count(*) from jobs", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(rows(&db), 2);
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::options()
        .write(true)
        .open(&db)
        .unwrap()
        .set_modified(old)
        .unwrap();
    // The ledger's content and mtime (-wal and -shm are sqlite's work files; macOS sqlite3 leaves them after closing, so they are not compared)
    let ledger = || {
        (
            fs::read(&db).unwrap(),
            fs::metadata(&db).unwrap().modified().unwrap(),
        )
    };
    let before = ledger();
    assert_eq!(before.1, old);

    // A wrapper that writes down the root that status opened and the number of jobs in its ledger (so we know the new version opened the copy)
    let log = sb.root.join("status-roots.log");
    let wrap = sb.root.join("bnt-logs-status");
    fs::write(
        &wrap,
        format!(
            "#!/bin/sh\nif [ \"$1\" = status ]; then\n  n=$({SQLITE3} \"$BANTO_ROOT/banto.db\" 'select count(*) from jobs' 2>/dev/null || echo -)\n  printf '%s\\t%s\\n' \"$BANTO_ROOT\" \"$n\" >>'{}'\nfi\nexec '{REAL_BNT}' \"$@\"\n",
            log.display()
        ),
    )
    .unwrap();
    common::make_executable(&wrap);
    let h2 = sb.commit();
    sb.ok(sb.install_bin(&wrap, &[]));
    assert_eq!(sb.current(), h2);
    let last = sb.history().last().unwrap().clone();
    assert_eq!(last.result, "ok");
    assert!(last.note.contains("ledger, approval"), "{last:?}");
    // The real ledger is only read (the same content and mtime)
    assert!(ledger() == before, "the install changed the real ledger");
    // The copy is outside the real root and had the two jobs (the new version opened it with status)
    let seen = fs::read_to_string(&log).unwrap();
    let real = sb.state().display().to_string();
    assert!(
        seen.lines()
            .any(|l| l.ends_with("\t2") && !l.starts_with(&real)),
        "the copy was not opened: {seen}"
    );
    assert!(!seen.contains(&real), "ran status in the real root: {seen}");

    // A version that cannot open the copy is ng-ledger and does not switch
    let snap = sb.snapshot();
    let h3 = sb.commit();
    let bad = sb.root.join("bnt-fails-copy");
    fs::write(
        &bad,
        format!(
            "#!/bin/sh\nif [ \"$1\" = status ] && [ \"$({SQLITE3} \"$BANTO_ROOT/banto.db\" 'select count(*) from jobs' 2>/dev/null)\" = 2 ]; then exit 1; fi\nexec '{REAL_BNT}' \"$@\"\n"
        ),
    )
    .unwrap();
    common::make_executable(&bad);
    assert!(!sb.install_bin(&bad, &[]).status.success());
    assert_eq!(sb.snapshot(), snap);
    let last = sb.history().last().unwrap().clone();
    assert_eq!(
        (last.ver.as_str(), last.result.as_str()),
        (h3.as_str(), "ng-ledger")
    );
    assert!(
        ledger() == before,
        "the failed install changed the real ledger"
    );
    assert_eq!(rows(&db), 2);
}

/// Pruning keeps the 5 newest, and never removes the recent versions of history (possible rollback targets), even with an old mtime
#[test]
fn prune_keeps_latest_five_and_never_removes_recent_history_versions() {
    // After 6 installs (pruning ran once at the 6th), install a 7th
    let (sb, mut all) = Sandbox::installed(6);
    all.push(sb.commit());
    sb.ok(sb.install(&[]));
    // Pruning keeps the 5 newest
    let left = sb.releases();
    assert_eq!(left.len(), 5, "{left:?}");
    for h in &all[..2] {
        assert!(!left.contains(h), "the old {h} is still there: {left:?}");
    }
    for h in &all[2..] {
        assert!(left.contains(h), "{h} is gone: {left:?}");
    }
    assert_eq!(sb.current(), all[6]);
    let hashes = &all[2..];
    // Make 5 new version folders that are not in history, and make the history versions' mtime old
    for i in 0..5 {
        fs::create_dir_all(sb.rel().join(format!("junk{i}"))).unwrap();
    }
    for h in hashes {
        sb.ok(sb
            .cmd("touch")
            .args(["-t", "200001010000"])
            .arg(sb.rel().join(h))
            .output()
            .unwrap());
    }
    let h6 = sb.commit();
    sb.ok(sb.install(&[]));
    let left = sb.releases();
    // The 5 recent ones (h6, h5, h4, h3, h2) stay; the old h1 goes
    for h in [&h6, &hashes[4], &hashes[3], &hashes[2], &hashes[1]] {
        assert!(left.contains(h), "{h} is gone: {left:?}");
    }
    assert!(!left.contains(&hashes[0]), "{left:?}");
    // Four rollbacks in a row still find their targets
    for h in hashes[1..].iter().rev() {
        sb.ok(sb.rollback(&[]));
        assert_eq!(&sb.current(), h);
    }
}

/// Pruning keeps a version whose path is in the command line of a running process (such as the banto's sdk-host)
#[test]
fn prune_keeps_versions_in_use_by_running_process() {
    let (sb, _) = Sandbox::installed(6);
    // Put two old versions that are not in history, and run a process whose command line has the path of one of them
    for d in ["oldused", "oldfree"] {
        let p = sb.rel().join(d);
        fs::create_dir_all(p.join("sdk-host/src")).unwrap();
        sb.ok(sb
            .cmd("touch")
            .args(["-t", "200001010000"])
            .arg(&p)
            .output()
            .unwrap());
    }
    let main_ts = sb.rel().join("oldused/sdk-host/src/main.ts");
    let _p = common::Bg::spawn(
        Command::new("/usr/bin/perl")
            .env_clear()
            .args(["-e", "sleep 600"])
            .arg(&main_ts),
        "",
    );
    sb.commit();
    sb.ok(sb.install(&[]));
    let left = sb.releases();
    assert!(left.iter().any(|d| d == "oldused"), "{left:?}");
    assert!(!left.iter().any(|d| d == "oldfree"), "{left:?}");
}

#[test]
fn dirty_tree_is_refused_unless_flagged() {
    let sb = Sandbox::new();
    // Add one tracked file, commit, then make it dirty
    fs::write(sb.repo().join("tracked.txt"), "a\n").unwrap();
    sb.ok(sb.git(&["add", "tracked.txt"]));
    let h = sb.commit();
    fs::write(sb.repo().join("tracked.txt"), "b\n").unwrap();

    let out = sb.install(&[]);
    assert!(!out.status.success(), "installed a dirty work tree");
    assert!(fs::symlink_metadata(sb.link()).is_err());

    // --dirty installs the work tree as it is (an uncommitted guide line too)
    let worker = sb.repo().join("share/docs/worker.md");
    let mut t = fs::read_to_string(&worker).unwrap();
    t.push_str("\nan uncommitted line\n");
    fs::write(&worker, &t).unwrap();
    sb.ok(sb.install(&["--dirty"]));
    assert_eq!(sb.current(), format!("{h}-dirty"));
    assert_eq!(fs::read_to_string(sb.docs().join("worker.md")).unwrap(), t);

    // Untracked files alone do not count as dirty
    sb.ok(sb.git(&["checkout", "--", "tracked.txt", "share/docs/worker.md"]));
    fs::write(sb.repo().join("untracked.txt"), "x\n").unwrap();
    sb.ok(sb.install(&[]));
    assert_eq!(sb.current(), h);
    assert_eq!(sb.history().last().unwrap().prev, format!("{h}-dirty"));
    // A rollback goes back to the guides of the dirty version
    sb.ok(sb.rollback(&[]));
    assert_eq!(sb.current(), format!("{h}-dirty"));
    assert_eq!(fs::read_to_string(sb.docs().join("worker.md")).unwrap(), t);
}

/// A first install without a ledger passes the approval gate with --first-install of install.sh (without it, ng-approval and nothing installed)
#[test]
fn install_sh_passes_first_install_to_gate() {
    let sb = Sandbox::new();
    let h = sb.commit();
    let run = |extra: &[&str], envs: &[(&str, &str)]| {
        let mut c = sb.bare_cmd("sh");
        c.arg(sb.repo().join("scripts/install.sh"))
            .args(extra)
            .arg("--bin")
            .arg(REAL_BNT);
        for (k, v) in envs {
            c.env(env_var(k), v);
        }
        c.output().unwrap()
    };
    // Only the approval inputs (no --first-install) fail the gate, since there is no ledger
    let out = run(
        &[],
        &[(INSTALL_APPROVED_ENV, "1"), (INSTALL_JOB_ENV, GATE_A)],
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(fs::symlink_metadata(sb.link()).is_err());
    assert_eq!(sb.history().last().unwrap().result, "ng-approval");

    sb.ok(run(&["--first-install"], &[]));
    assert_eq!(sb.current(), h);
    assert_eq!(sb.history().last().unwrap().result, "ok");
}

/// install.sh with no approval inputs, in a HOME with no ledger and no installed bnt, is a first install, and it ends
/// with exit 0 when PATH has neither bnt nor the folder it was installed to
#[test]
fn install_sh_without_ledger_or_bnt_is_a_first_install() {
    let sb = Sandbox::new();
    let h = sb.commit();
    let out = sb
        .bare_cmd("/bin/sh")
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .arg(sb.repo().join("scripts/install.sh"))
        .args(["--bin", REAL_BNT])
        .output()
        .unwrap();
    sb.ok(out);
    assert_eq!(sb.current(), h);
    assert_eq!(sb.history().last().unwrap().result, "ok");
}

/// An install from a HOME with a ledger or an installed bnt still needs the approval inputs: with none, exit 2 and
/// nothing is switched or written to history
#[test]
fn install_sh_without_approval_stops_when_a_ledger_or_bnt_is_there() {
    // an installed bnt, no ledger
    let (sb, vers) = Sandbox::installed(1);
    assert!(!sb.state().join(DB_FILE).exists());
    let h = sb.commit();
    let hist = sb.history().len();
    let (code, err) = code_and_err(&gate_install(&sb, &h, &[]));
    assert_eq!(code, Some(2), "{err}");
    assert_eq!(sb.current(), vers[0]);
    assert_eq!(sb.history().len(), hist);
    // a ledger, no installed bnt
    let sb = Sandbox::new();
    let h = sb.commit();
    seed_job(&sb, GATE_A);
    let (code, err) = code_and_err(&gate_install(&sb, &h, &[]));
    assert_eq!(code, Some(2), "{err}");
    assert!(fs::symlink_metadata(sb.link()).is_err());
    assert!(!sb.rel().join("history").exists());
}

/// An install with a link but no history adds the linked version as a seed line, and it can be rolled back to
#[test]
fn first_install_seeds_history_with_the_linked_version() {
    let sb = Sandbox::new();
    // An install without history: only releases/<hash>/bnt, its plugin (of the current place) and the symlink
    let d = sb.rel().join("old0001");
    fs::create_dir_all(d.join("plugin/hooks")).unwrap();
    fs::copy(REAL_BNT, d.join(BIN)).unwrap();
    fs::write(
        d.join("plugin/hooks/hooks.json"),
        fs::read_to_string(src_dir().join("share/plugin/hooks/hooks.json"))
            .unwrap()
            .replace("@HOME@", &sb.home().display().to_string()),
    )
    .unwrap();
    fs::create_dir_all(sb.link().parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(d.join(BIN), sb.link()).unwrap();
    let h = sb.commit();
    sb.ok(sb.install(&[]));
    let kinds: Vec<(String, String)> = sb
        .history()
        .iter()
        .map(|x| (x.kind.clone(), x.ver.clone()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("seed".into(), "old0001".into()),
            ("install".into(), h.clone())
        ]
    );
    let before = sb.shipped();
    let out = sb.rollback(&[]);
    sb.ok(out.clone());
    assert_eq!(sb.current(), "old0001");
    // That version saved no guides (only the symlink goes back, and it says so)
    assert!(String::from_utf8_lossy(&out.stderr).contains("only the symlink"));
    assert_eq!(sb.shipped(), before);
}

/// Even with a ledger whose WAL has rows that a crashed watcher did not checkpoint, the copy has the WAL's rows, and the
/// real banto.db and banto.db-wal keep their content and mtime (opening them with sqlite3 would checkpoint on close)
#[test]
fn ledger_with_uncheckpointed_wal_is_copied_whole_and_left_untouched() {
    let (sb, _) = Sandbox::installed(1);

    // Make the ledger in a throwaway place. With a writer's connection open, a third job added by bnt is not
    // checkpointed when bnt closes (not the last connection), so it stays only in the WAL
    let work = sb.root.join("ledger-work");
    fs::create_dir_all(&work).unwrap();
    let seed = |root: &Path, name: &str| {
        let o = Command::new(REAL_BNT)
            .env_clear()
            .env("HOME", sb.home())
            .env(env_var("ROOT"), root)
            .env(env_var("DEV"), "1")
            .env(env_var("CONFIG"), "none")
            .args(["dev", "seed-job", name])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    };
    for name in ["20261116-real-a", "20261116-real-b"] {
        seed(&work, name);
    }
    let wdb = work.join(DB_FILE);
    sb.grant_install(&wdb, "20261116-real-a");
    let holder = rusqlite::Connection::open(&wdb).unwrap();
    holder
        .execute_batch("pragma wal_autocheckpoint=0; select count(*) from jobs;")
        .unwrap();
    seed(&work, "20261116-real-c");
    // What a crashed watcher leaves: only banto.db and banto.db-wal (no -shm) in the real root
    let state = sb.state();
    fs::create_dir_all(&state).unwrap();
    let db = state.join(DB_FILE);
    let wal = state.join(format!("{DB_FILE}-wal"));
    let shm = state.join(format!("{DB_FILE}-shm"));
    fs::copy(&wdb, &db).unwrap();
    fs::copy(work.join(format!("{DB_FILE}-wal")), &wal).unwrap();
    drop(holder);
    assert!(fs::metadata(&wal).unwrap().len() > 0, "the WAL is empty");
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    for f in [&db, &wal] {
        fs::File::options()
            .write(true)
            .open(f)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    let files = || {
        [&db, &wal]
            .iter()
            .map(|f| {
                (
                    fs::read(f).unwrap(),
                    fs::metadata(f).unwrap().modified().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    let before = files();

    // A wrapper that writes down the root that status opened and the number of jobs in its ledger
    let log = sb.root.join("status-roots.log");
    let wrap = sb.root.join("bnt-logs-status");
    fs::write(
        &wrap,
        format!(
            "#!/bin/sh\nif [ \"$1\" = status ]; then\n  n=$({SQLITE3} \"$BANTO_ROOT/banto.db\" 'select count(*) from jobs' 2>/dev/null || echo -)\n  printf '%s\\t%s\\n' \"$BANTO_ROOT\" \"$n\" >>'{}'\nfi\nexec '{REAL_BNT}' \"$@\"\n",
            log.display()
        ),
    )
    .unwrap();
    common::make_executable(&wrap);
    let h2 = sb.commit();
    sb.ok(sb.install_bin(&wrap, &[]));
    assert_eq!(sb.current(), h2);
    assert!(
        sb.history()
            .last()
            .unwrap()
            .note
            .contains("ledger, approval")
    );
    assert!(
        files() == before,
        "the install changed the real banto.db or banto.db-wal"
    );
    assert!(!shm.exists(), "the install made -shm in the real root");
    let seen = fs::read_to_string(&log).unwrap();
    let real = state.display().to_string();
    assert!(
        seen.lines()
            .any(|l| l.ends_with("\t3") && !l.starts_with(&real)),
        "the copy lacks the WAL's rows (the third job): {seen}"
    );
}

fn count(db: &Path) -> i64 {
    let c = rusqlite::Connection::open(db).unwrap();
    c.query_row("select count(*) from t", [], |r| r.get(0))
        .unwrap()
}

/// A process detached from its parent (in place of a watcher), always stopped on drop. As a child of the test it would
/// become a zombie after SIGTERM and kill -0 would keep passing, so sh detaches it
struct Daemon {
    pid: u32,
}

impl Daemon {
    fn spawn(sb: &Sandbox, cmdline: &str) -> Self {
        let out = sb.ok(sb
            .cmd("sh")
            .arg("-c")
            .arg(format!("{cmdline} </dev/null >/dev/null 2>&1 & echo $!"))
            .output()
            .unwrap());
        Daemon {
            pid: out.trim().parse().unwrap(),
        }
    }

    fn alive(&self) -> bool {
        Command::new("kill")
            .env_clear()
            .args(["-0", &self.pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    /// Wait for it to end (true when it ended)
    fn wait_exit(&self, limit: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if !self.alive() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if !self.alive() {
            return;
        }
        let _ = Command::new("kill")
            .env_clear()
            .args(["-KILL", &self.pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// Make a ledger with a writer's connection open, take a backup, then add rows
fn ledger_with_backup(sb: &Sandbox) -> rusqlite::Connection {
    assert!(
        Path::new(SQLITE3).exists(),
        "no {SQLITE3} (bnt-rollback uses it)"
    );
    let state = sb.state();
    fs::create_dir_all(state.join("backup")).unwrap();
    fs::create_dir_all(state.join("locks")).unwrap();
    let db = state.join("banto.db");
    let w = rusqlite::Connection::open(&db).unwrap();
    let mode: String = w
        .query_row("pragma journal_mode=wal", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    w.execute_batch(
        "create table t(id integer primary key, v text);
         insert into t(v) values ('a'),('b'),('c');",
    )
    .unwrap();
    let backup = state.join("backup/bnt-20261116-0000.db");
    w.execute("vacuum into ?1", [backup.to_str().unwrap()])
        .unwrap();
    w.execute_batch("insert into t(v) values ('d'),('e');")
        .unwrap();
    assert_eq!(count(&db), 5);
    w
}

const LOOP: &str = "while :; do sleep 1; done";
const BACKUP: &str = "bnt-20261116-0000.db";

/// A fake watcher whose program name is bnt (a symlink to dash named bnt, so that comm is bnt)
fn fake_bnt(sb: &Sandbox) -> PathBuf {
    let dir = sb.root.join("fakebin");
    let p = dir.join(BIN);
    if !p.exists() {
        fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink("/bin/dash", &p).expect("needs /bin/dash");
    }
    p
}

fn write_watch_lock(sb: &Sandbox, line: &str) {
    fs::write(sb.state().join("locks/watch"), format!("{line}\n")).unwrap();
}

#[test]
fn restore_with_writer_open_and_stops_watcher() {
    let (sb, _) = Sandbox::installed(1);
    let writer = ledger_with_backup(&sb);

    let fake = fake_bnt(&sb);
    let watcher = Daemon::spawn(&sb, &format!("'{}' -c '{LOOP}' watch", fake.display()));
    assert!(watcher.alive());
    // Only the first word of the first line is the pid (words after it are not joined to the number)
    write_watch_lock(&sb, &format!("{} 1763250000", watcher.pid));

    let out = sb.ok(sb.rollback(&["--restore", BACKUP]));
    assert!(out.contains("integrity_check: ok"), "{out}");
    assert!(
        watcher.wait_exit(Duration::from_secs(5)),
        "the watcher did not stop"
    );

    let db = sb.state().join("banto.db");
    assert_eq!(count(&db), 3, "the count is not that of the backup");
    let c = rusqlite::Connection::open(&db).unwrap();
    let ic: String = c
        .query_row("pragma integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ic, "ok");
    drop(writer);
    assert_eq!(count(&db), 3, "the count changed after the writer closed");
}

/// When the pid in locks/watch belongs to a process that is not the watcher (a reused pid), it is not stopped
#[test]
fn restore_does_not_kill_non_watcher() {
    let (sb, _) = Sandbox::installed(1);
    let _writer = ledger_with_backup(&sb);
    let fake = fake_bnt(&sb);
    let banto_path = sb.home().join(BIN_LINK_REL);
    for (i, args) in [
        // only has bnt and watch in its arguments (the program is dash)
        format!("'{}' watch", banto_path.display()),
        // the program is bnt, but not watch
        "events".to_string(),
    ]
    .into_iter()
    .enumerate()
    {
        // The process notes each TERM and ends on USR1. USR1 (sent by the test after the rollback) is the later
        // signal: if the rollback had sent TERM, dash runs that trap first (lower signal number), so the notes
        // would not be just "usr1". No fixed wait
        let mark = sb.root.join(format!("signals-{i}"));
        let ready = sb.root.join(format!("ready-{i}"));
        let script = format!(
            "trap \"echo term >> {m}\" TERM; trap \"echo usr1 >> {m}; exit 0\" USR1; : > {r}; {LOOP}",
            m = mark.display(),
            r = ready.display()
        );
        let exe = if i == 0 {
            "/bin/dash".to_string()
        } else {
            fake.display().to_string()
        };
        let cmdline = format!("'{exe}' -c '{script}' {args}");
        let other = Daemon::spawn(&sb, &cmdline);
        let start = Instant::now();
        while !ready.exists() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "the trap was not set"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        write_watch_lock(&sb, &other.pid.to_string());
        sb.ok(sb.rollback(&["--restore", BACKUP]));
        assert!(
            other.alive(),
            "stopped a process that is not the watcher: {cmdline}"
        );
        assert!(
            Command::new("kill")
                .env_clear()
                .args(["-USR1", &other.pid.to_string()])
                .status()
                .unwrap()
                .success()
        );
        assert!(other.wait_exit(Duration::from_secs(20)), "USR1 ends it");
        assert_eq!(
            fs::read_to_string(&mark).unwrap_or_default(),
            "usr1\n",
            "sent TERM to a process that is not the watcher: {cmdline}"
        );
    }
    assert_eq!(count(&sb.state().join("banto.db")), 3);
}

/// When the watcher does not end on TERM, refuse without .restore
#[test]
fn restore_refuses_when_watcher_ignores_term() {
    let (sb, _) = Sandbox::installed(1);
    let _writer = ledger_with_backup(&sb);
    let fake = fake_bnt(&sb);
    let watcher = Daemon::spawn(
        &sb,
        &format!("'{}' -c 'trap \"\" TERM; {LOOP}' watch", fake.display()),
    );
    write_watch_lock(&sb, &watcher.pid.to_string());

    // Shorten the wait after TERM (the default is 5000 ms)
    let term_wait = env_var("ROLLBACK_TERM_WAIT_MS");
    let start = Instant::now();
    let out = sb.rollback_env(&["--restore", BACKUP], &[(&term_wait, "300")]);
    let took = start.elapsed();
    assert!(!out.status.success(), "restored with the watcher alive");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains(&watcher.pid.to_string()),
        "no pid in the output: {err}"
    );
    assert!(
        err.contains("300 ms"),
        "the time waited is not in the output: {err}"
    );
    assert!(took >= Duration::from_millis(300), "did not wait: {took:?}");
    assert!(watcher.alive());
    assert_eq!(count(&sb.state().join("banto.db")), 5, "the ledger changed");

    // Not a number, or negative: refuses without .restore (no falling back to the default)
    for bad in ["abc", "-1", "1.5"] {
        let out = sb.rollback_env(&["--restore", BACKUP], &[(&term_wait, bad)]);
        assert_eq!(out.status.code(), Some(1), "{bad:?}: {out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(&term_wait), "{bad:?}: {err}");
        assert!(watcher.alive());
        assert_eq!(count(&sb.state().join("banto.db")), 5, "the ledger changed");
    }
}

/// Run /bin/sh with LANG and LC_ALL=ja_JP.UTF-8. macOS /bin/sh is bash 3.2, which reads a non-ASCII character right after
/// `$name` as part of the name and expands it empty. ubuntu's /bin/sh is dash, which does not, so there this only passes
fn ja_sh(sb: &Sandbox, script: &Path, args: &[&OsStr]) -> Output {
    sb.cmd("/bin/sh")
        .env("LANG", "ja_JP.UTF-8")
        .env("LC_ALL", "ja_JP.UTF-8")
        .arg(script)
        .args(args)
        .output()
        .unwrap()
}

/// Under that locale the variables in the messages (install.sh: name, sha; rollback: rel, to, cur, saved, pid) are not empty
#[test]
fn scripts_under_bin_sh_and_ja_locale_keep_variables() {
    let sb = Sandbox::new();
    let install = sb.repo().join("scripts/install.sh");
    let rollback = sb.home().join(ROLLBACK_REL);
    let real = PathBuf::from(REAL_BNT);
    let bin: [&OsStr; 2] = ["--bin".as_ref(), real.as_os_str()];

    let h1 = sb.commit();
    let out = sb.ok(ja_sh(&sb, &install, &bin));
    assert!(
        out.contains(&format!(
            "Installed: {h1} (previous version: none, smoke test OK, no ledger (skipped the copy check), sdk-host)"
        )),
        "{out}"
    );

    // Nothing to go back to: cur and rel in the message
    let out = ja_sh(&sb, &rollback, &[]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    let rel = sb.rel();
    assert!(err.contains(&format!("before the current {h1}")), "{err}");
    assert!(err.contains(&format!("(ls {})", rel.display())), "{err}");

    let h2 = sb.commit();
    let out = sb.ok(ja_sh(&sb, &install, &bin));
    assert!(
        out.contains(&format!("Installed: {h2} (previous version: {h1}, ")),
        "{out}"
    );

    // A version that fails the smoke test (the message with cur)
    let bad = sb.failing_bin("status");
    sb.commit();
    let bad = sb.placed(&bad);
    let out = ja_sh(&sb, &install, &["--bin".as_ref(), bad.as_os_str()]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains(&format!("(current version: {h2})")), "{err}");
    sb.ok(sb.git(&["checkout", "-q", &h2]));

    // to, cur and saved, and the cur of --list
    let out = sb.ok(ja_sh(&sb, &rollback, &[]));
    assert!(
        out.contains(&format!(
            "Current version: {h1} (before: {h2}, guides restored: yes)"
        )),
        "{out}"
    );
    assert_eq!(sb.current(), h1);
    let out = sb.ok(ja_sh(&sb, &rollback, &["--list".as_ref()]));
    assert!(
        out.starts_with(&format!("Current version: {h1}\n")),
        "{out}"
    );

    // pid (the message when a watcher ignores TERM)
    let _writer = ledger_with_backup(&sb);
    let fp = fake_bnt(&sb);
    let watcher = Daemon::spawn(
        &sb,
        &format!("'{}' -c 'trap \"\" TERM; {LOOP}' watch", fp.display()),
    );
    write_watch_lock(&sb, &watcher.pid.to_string());
    let out = sb
        .cmd("/bin/sh")
        .env("LANG", "ja_JP.UTF-8")
        .env("LC_ALL", "ja_JP.UTF-8")
        .env(env_var("ROLLBACK_TERM_WAIT_MS"), "300")
        .arg(&rollback)
        .args(["--restore", BACKUP])
        .output()
        .unwrap();
    assert!(!out.status.success(), "restored with the watcher alive");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains(&format!(
            "the watcher (pid {}) did not end within 300 ms",
            watcher.pid
        )),
        "{err}"
    );
}

#[test]
fn restore_rejects_missing_or_path_like_backup() {
    let (sb, _) = Sandbox::installed(1);
    let _writer = ledger_with_backup(&sb);
    // A name with \ is refused even when it is a good backup (the dot commands of sqlite3 read \)
    let bs = sb.state().join("backup").join("a\\b.db");
    fs::copy(sb.state().join("backup").join(BACKUP), &bs).unwrap();
    for b in ["no-such.db", "../banto.db", "a\\b.db"] {
        let out = sb.rollback(&["--restore", b]);
        assert!(!out.status.success(), "accepted {b}");
    }
    assert_eq!(
        count(&sb.state().join("banto.db")),
        5,
        "the ledger changed although it refused"
    );
}

/// The paths and variable names written in bnt-rollback match names.rs, and install.sh hands over to bnt self install
#[test]
fn script_paths_match_names_rs() {
    let rollback = fs::read_to_string(src_dir().join("scripts/bnt-rollback")).unwrap();
    for line in [
        format!("rel=\"$HOME/{RELEASES_REL}\""),
        format!("link=\"$HOME/{BIN_LINK_REL}\""),
        format!("plugin_dir=\"$HOME/{PLUGIN_DIR_REL}\""),
        format!("docs=\"$HOME/{DOCS_DIR_REL}\""),
        format!("state=\"$HOME/{STATE_ROOT_REL}\""),
        format!("\"$rel/$to/{BIN}\""),
    ] {
        assert!(rollback.contains(&line), "bnt-rollback lacks {line}");
    }
    // The wait of rollback after TERM (default 5000 ms)
    assert!(rollback.contains(&format!("${{{}:-5000}}", env_var("ROLLBACK_TERM_WAIT_MS"))));
    // install.sh hands over to bnt self install of the built bnt, and writes an ng-build line where bnt does
    let sh = fs::read_to_string(src_dir().join("scripts/install.sh")).unwrap();
    assert!(sh.contains("self install --bin"));
    assert!(sh.contains(&format!("rel=\"$HOME/{RELEASES_REL}\"")));
    assert!(sh.contains(&format!(
        "history=\"${{rel}}/{}\"",
        banto_cli::names::RELEASES_HISTORY
    )));
    assert!(sh.contains(&format!("\"$HOME/{BIN_LINK_REL}\"")));
    assert!(sh.contains(&format!("\"$HOME/{STATE_ROOT_REL}/{DB_FILE}\"")));
    assert!(sh.contains(&format!("\"$HOME/{OLD_PLACE_REL}/bin/{BIN}\"")));
    // The script file names
    assert!(ROLLBACK_REL.ends_with("/bnt-rollback"));
    assert!(src_dir().join("scripts/bnt-rollback").is_file());
}

/// install puts the plugin at ~/.local/share/banto/plugin with @HOME@ in hooks.json replaced by the absolute $HOME
#[test]
fn install_places_plugin_hooks_with_absolute_banto_path() {
    let sb = Sandbox::new();
    sb.ok(sb.install(&[]));
    let text = fs::read_to_string(sb.home().join(plugin_hooks_rel())).unwrap();
    assert!(!text.contains("@HOME@"), "{text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let bnt = sb.home().join(BIN_LINK_REL);
    let stop = v["hooks"]["Stop"][0]["hooks"].as_array().unwrap();
    let find = |c: String| stop.iter().find(|h| h["command"] == c.as_str()).cloned();
    assert!(find(format!("{} hook watch", bnt.display())).is_some());
    // stop runs synchronously (not async)
    let measure = find(format!("{} hook stop", bnt.display())).expect("hook stop for Stop");
    assert!(measure.get("async").is_none());
    // The marketplace manifest is placed too
    assert!(
        sb.home()
            .join(PLUGIN_DIR_REL)
            .join(".claude-plugin/marketplace.json")
            .is_file()
    );
    // A second install gives the same content (no tmp or plugin moved aside is left)
    sb.ok(sb.install(&[]));
    assert_eq!(
        fs::read_to_string(sb.home().join(plugin_hooks_rel())).unwrap(),
        text
    );
    let leftovers: Vec<_> = fs::read_dir(sb.home().join(".local/share/banto"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n.contains(".tmp.") || n.contains(".new.") || n.contains(".old.")
        })
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

/// The arguments the fake claude got (one line per call)
fn claude_calls(sb: &Sandbox) -> Vec<String> {
    sb.claude_calls().lines().map(str::to_string).collect()
}

/// install installs the bnt plugin in the user scope and removes only the bnt hooks from settings.json (git-guard
/// stays)
#[test]
fn install_installs_plugin_and_removes_banto_hooks_from_settings() {
    let sb = Sandbox::new();
    let h = sb.home().display().to_string();
    let settings = sb.home().join(CLAUDE_SETTINGS_JSON_REL);
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(
        &settings,
        format!(
            r#"{{"model": "opus", "hooks": {{
  "PreToolUse": [{{"matcher": "Bash", "hooks": [
    {{"type": "command", "command": "{h}/.claude/hooks/git-guard.py"}},
    {{"type": "command", "command": "{h}/.local/share/banto/bin/bnt hook pre-tool"}}]}}],
  "Stop": [{{"hooks": [{{"type": "command", "command": "{h}/.local/share/banto/bin/bnt hook stop", "timeout": 5}}]}}]
}}}}"#
        ),
    )
    .unwrap();
    sb.ok(sb.install(&[]));
    let calls = claude_calls(&sb);
    let root = sb.home().join(PLUGIN_DIR_REL);
    assert_eq!(
        calls[..4],
        [
            "plugin list --json".to_string(),
            format!("plugin marketplace add {} --scope user", root.display()),
            "plugin install banto@banto --scope user".to_string(),
            "plugin list --json".to_string(),
        ],
        "{calls:?}"
    );
    let got: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
    let want: serde_json::Value = serde_json::from_str(&format!(
        r#"{{"model": "opus", "hooks": {{
  "PreToolUse": [{{"matcher": "Bash", "hooks": [
    {{"type": "command", "command": "{h}/.claude/hooks/git-guard.py"}}]}}]
}}}}"#
    ))
    .unwrap();
    assert_eq!(got, want);
}

/// A rollback installs the plugin with the restored bnt and removes the bnt hooks from settings.json (other hooks stay)
#[test]
fn rollback_removes_banto_hooks_from_settings() {
    let (sb, v) = Sandbox::installed(2);
    let h = sb.home().display().to_string();
    let settings = sb.home().join(CLAUDE_SETTINGS_JSON_REL);
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(
        &settings,
        format!(
            r#"{{"hooks": {{
  "PreToolUse": [{{"matcher": "Bash", "hooks": [
    {{"type": "command", "command": "{h}/.claude/hooks/git-guard.py"}},
    {{"type": "command", "command": "{h}/.local/share/banto/bin/bnt hook pre-tool"}}]}}]
}}}}"#
        ),
    )
    .unwrap();
    sb.ok(sb.rollback(&[]));
    assert_eq!(sb.current(), v[0]);
    let got: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
    let want: serde_json::Value = serde_json::from_str(&format!(
        r#"{{"hooks": {{
  "PreToolUse": [{{"matcher": "Bash", "hooks": [
    {{"type": "command", "command": "{h}/.claude/hooks/git-guard.py"}}]}}]
}}}}"#
    ))
    .unwrap();
    assert_eq!(got, want);
}

/// A second install does not install the plugin again, since it is enabled (it runs only claude plugin list --json)
#[test]
fn second_install_does_not_reinstall_plugin() {
    let sb = Sandbox::new();
    sb.ok(sb.install(&[]));
    fs::remove_file(sb.root.join("claude-calls.log")).unwrap();
    sb.commit();
    sb.ok(sb.install(&[]));
    let calls = claude_calls(&sb);
    assert!(!calls.is_empty());
    assert!(calls.iter().all(|c| c == "plugin list --json"), "{calls:?}");
}

/// An install places bnt-stats next to bnt and links bin/bnt-stats to it; going back to a version without it (an
/// older install) removes the link
#[test]
fn install_places_stats_bin_and_rollback_drops_it() {
    let (sb, v) = Sandbox::installed(1);
    let h1 = v[0].clone();
    let stats_link = sb.link().parent().unwrap().join(STATS_BIN);
    assert!(
        fs::read_link(&stats_link)
            .unwrap()
            .ends_with(Path::new(RELEASES_REL).join(&h1).join(STATS_BIN))
    );
    // h1 as an older version without bnt-stats
    fs::remove_file(sb.rel().join(&h1).join(STATS_BIN)).unwrap();
    let h2 = sb.commit();
    sb.ok(sb.install(&[]));
    assert_eq!(sb.current(), h2);
    let placed = sb.rel().join(&h2).join(STATS_BIN);
    assert!(placed.is_file(), "{}", placed.display());
    assert_eq!(fs::read_link(&stats_link).unwrap(), placed);
    sb.ok(sb.rollback(&[&h1]));
    assert_eq!(sb.current(), h1);
    assert!(fs::symlink_metadata(&stats_link).is_err());
}

/// install puts the guides of share/docs in ~/.local/share/banto/; the built-in list and share/docs agree
#[test]
fn install_places_the_built_in_docs() {
    let mut on_disk: Vec<String> = fs::read_dir(src_dir().join("share/docs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    on_disk.sort();
    let mut listed: Vec<String> = common::doc_files()
        .into_iter()
        .map(|s| s.to_string())
        .collect();
    listed.sort();
    assert_eq!(on_disk, listed);
    let sb = Sandbox::new();
    sb.ok(sb.install(&[]));
    for f in common::doc_files() {
        assert_eq!(
            fs::read(sb.home().join(DOCS_DIR_REL).join(f)).unwrap(),
            fs::read(src_dir().join("share/docs").join(f)).unwrap(),
            "{f}"
        );
    }
}

/// The shipped guides have no personal values (a home path, files of a personal setup)
#[test]
fn shipped_docs_have_no_personal_values() {
    for f in common::doc_files() {
        let t = fs::read_to_string(src_dir().join("share/docs").join(f)).unwrap();
        for bad in ["/Users/", "SKILL.md", "dotfiles"] {
            assert!(!t.contains(bad), "{bad} in {f}");
        }
    }
}

/// install changes neither the content nor the mtime of an existing personal config (~/.config/banto/config.toml)
#[test]
fn install_leaves_existing_personal_config_untouched() {
    let sb = Sandbox::new();
    let dir = sb.home().join(XDG_CONFIG_DEFAULT_REL).join(CONFIG_DIR);
    fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join(CONFIG_FILE);
    fs::write(&cfg, "schema = 1\n[ask]\nremove = [\"pr-create\"]\n").unwrap();
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::options()
        .write(true)
        .open(&cfg)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let before = (
        fs::read(&cfg).unwrap(),
        fs::metadata(&cfg).unwrap().modified().unwrap(),
    );
    sb.ok(sb.install(&[]));
    sb.commit();
    sb.ok(sb.install(&[]));
    let after = (
        fs::read(&cfg).unwrap(),
        fs::metadata(&cfg).unwrap().modified().unwrap(),
    );
    assert_eq!(before, after);
    assert_eq!(after.1, old);
    let names: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
}

/// When the number of guides changes between versions, ~/.local/share/banto/*.md is the set of guides of that version.
/// A *.md that no version shipped (the user put it there) is kept
#[test]
fn docs_set_follows_version_and_keeps_user_md() {
    let sb = Sandbox::new();
    let extra = sb.repo().join("share/docs/extra-test.md");
    fs::write(&extra, "a guide only version A ships\n").unwrap();
    let a = sb.commit_docs("A");
    sb.ok(sb.install(&[]));
    assert!(sb.docs().join("extra-test.md").is_file());
    let mine = sb.docs().join("mine.md");
    fs::write(&mine, "the user put this\n").unwrap();

    fs::remove_file(&extra).unwrap();
    let b = sb.commit_docs("B");
    sb.ok(sb.install(&[]));
    assert_eq!(sb.current(), b);
    assert!(
        !sb.docs().join("extra-test.md").exists(),
        "a guide that B does not have was left"
    );
    assert!(mine.is_file(), "removed the user's *.md");

    sb.ok(sb.rollback(&[&a]));
    assert_eq!(sb.current(), a);
    assert_eq!(
        fs::read_to_string(sb.docs().join("extra-test.md")).unwrap(),
        "a guide only version A ships\n"
    );

    sb.ok(sb.rollback(&[&b]));
    assert_eq!(sb.current(), b);
    assert!(
        !sb.docs().join("extra-test.md").exists(),
        "back at B, the guide of A was left"
    );
    for f in common::doc_files() {
        assert!(sb.docs().join(f).is_file(), "{f}");
    }
    assert_eq!(fs::read_to_string(&mine).unwrap(), "the user put this\n");
}

/// install.sh <SHA> --bin <the real bnt> [more arguments], run with /bin/sh and ja_JP.UTF-8
fn bnt_install_ja(sb: &Sandbox, sha: &str, extra: &[&str]) -> Output {
    let mut args: Vec<&OsStr> = vec![sha.as_ref(), "--bin".as_ref(), REAL_BNT.as_ref()];
    args.extend(extra.iter().map(|a| OsStr::new(*a)));
    ja_sh(sb, &sb.repo().join("scripts/install.sh"), &args)
}

fn full_sha(sb: &Sandbox, rev: &str) -> String {
    sb.ok(sb.git(&["rev-parse", rev])).trim().to_string()
}

/// The ancestor gate: a descendant and the same SHA pass; a true ancestor of the current version is refused (exit 3
/// before the build; history and the symlink stay). A diverged SHA warns and passes. --force installs it and notes
/// force. When the current version is unknown it passes
#[test]
fn install_ancestor_gate() {
    let (sb, v) = Sandbox::installed(1);
    let h1 = v[0].clone();
    // A descendant passes (no divergence warning)
    let h2 = sb.commit();
    let out = bnt_install_ja(&sb, &h2, &[]);
    sb.ok(out.clone());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("diverged"));
    assert_eq!(sb.current(), h2);
    // Installing the same SHA again passes
    sb.ok(bnt_install_ja(&sb, &h2, &[]));
    assert_eq!(sb.current(), h2);
    assert!(!sb.history().last().unwrap().note.contains("force"));
    let before = fs::read(sb.rel().join("history")).unwrap();
    let snap = sb.snapshot();

    let out = bnt_install_ja(&sb, &h1, &[]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains(&format!("current version {h2} ({})", full_sha(&sb, &h2))),
        "{err}"
    );
    assert!(
        err.contains(&format!(
            "the commit to install, {h1} ({}),",
            full_sha(&sb, &h1)
        )),
        "{err}"
    );
    assert!(
        err.contains("That overwrites a newer version with an older one")
            && err.contains("use --force"),
        "{err}"
    );
    assert!(
        !err.to_lowercase().contains("smoke test"),
        "did not refuse before the build and the smoke test: {err}"
    );
    assert_eq!(
        fs::read(sb.rel().join("history")).unwrap(),
        before,
        "added to history"
    );
    assert_eq!(sb.snapshot(), snap);
    assert_eq!(sb.current(), h2);

    // A diverged commit (branched from h1; neither ancestor nor descendant of h2) warns and passes
    sb.ok(sb.git(&["checkout", "-q", "-b", "side", &h1]));
    let h3 = sb.commit();
    let out = bnt_install_ja(&sb, &h3, &[]);
    sb.ok(out.clone());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("diverged") && err.contains(&h2), "{err}");
    assert_eq!(sb.current(), h3);

    // --force installs the ancestor too and notes force
    sb.ok(bnt_install_ja(&sb, &h1, &["--force"]));
    assert_eq!(sb.current(), h1);
    let last = sb.history().last().unwrap().clone();
    assert_eq!(
        (last.kind.as_str(), last.result.as_str()),
        ("install", "ok")
    );
    assert!(last.note.contains("force"), "{last:?}");

    // When the current version is unknown (no history, SHA not in the repo, SHA "-") it passes
    // Without history the current version is unknown, so even the ancestor h0 passes
    let h0 = full_sha(&sb, &format!("{h1}~1"));
    fs::remove_file(sb.rel().join("history")).unwrap();
    sb.ok(bnt_install_ja(&sb, &h0, &[]));
    sb.ok(bnt_install_ja(&sb, &h1, &[]));
    assert_eq!(sb.current(), h1);
    // The SHA of the last ok line is not in the repo (judged by h1 of the line before, h0 would be refused)
    let hist = sb.rel().join("history");
    let mut t = fs::read_to_string(&hist).unwrap();
    t.push_str(&format!(
        "2026-11-16T00:00:00+0900\tinstall\tdead000\t{h1}\tok\t{}\telsewhere\n",
        "d".repeat(40)
    ));
    fs::write(&hist, &t).unwrap();
    sb.ok(bnt_install_ja(&sb, &h0, &[]));
    // The SHA is "-" (a seed line is the last)
    t = fs::read_to_string(&hist).unwrap();
    t.push_str("2026-11-16T00:00:00+0900\tseed\told0001\t-\tok\t-\tseeded\n");
    fs::write(&hist, &t).unwrap();
    sb.ok(bnt_install_ja(&sb, &h0, &[]));
}

/// After a rollback, the version rolled back to is the current version for the gate
#[test]
fn install_after_rollback_judges_against_rolled_back_version() {
    let (sb, v) = Sandbox::installed(3);
    let (h1, h2, h3) = (v[0].clone(), v[1].clone(), v[2].clone());
    assert_eq!(sb.current(), h3);
    sb.ok(sb.rollback(&[])); // now h2
    assert_eq!(sb.current(), h2);
    // h1, an ancestor of h2, is refused
    let out = bnt_install_ja(&sb, &h1, &[]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains(&format!("current version {h2}")));
    // h3, a descendant of h2, passes
    sb.ok(bnt_install_ja(&sb, &h3, &[]));
    assert_eq!(sb.current(), h3);
}

/// install.sh --dirty (a work tree with changes) does not run the ancestor gate, even at an ancestor of the current
/// version
#[test]
fn tree_mode_skips_ancestor_check() {
    let (sb, v) = Sandbox::installed(2);
    let h1 = v[0].clone();
    sb.ok(sb.git(&["checkout", "-q", &h1]));
    let worker = sb.repo().join("share/docs/worker.md");
    let mut t = fs::read_to_string(&worker).unwrap();
    t.push_str("\nan uncommitted line\n");
    fs::write(&worker, &t).unwrap();
    let out = sb.ok(sb.install(&["--dirty"]));
    assert!(out.contains(&format!("Installed: {h1}-dirty")), "{out}");
    assert_eq!(sb.current(), format!("{h1}-dirty"));
}

/// A failed build switches nothing, exits 1 and writes an ng-build line for the commit (the line bnt next reads to say
/// the previous install failed)
#[test]
fn build_failure_records_ng_build() {
    let (sb, v) = Sandbox::installed(1);
    let h1 = v[0].clone();
    let h2 = sb.commit();
    let full = full_sha(&sb, "HEAD");
    let fake = sb.root.join("fake-cargo");
    fs::create_dir_all(&fake).unwrap();
    fs::write(
        fake.join("cargo"),
        "#!/bin/sh\necho 'error: could not compile' >&2\nexit 101\n",
    )
    .unwrap();
    common::make_executable(&fake.join("cargo"));
    let snap = sb.snapshot();
    let out = sb
        .cmd("sh")
        .env(
            "PATH",
            format!(
                "{}:{}",
                fake.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .arg(sb.repo().join("scripts/install.sh"))
        .output()
        .unwrap();
    let (code, err) = code_and_err(&out);
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("Wrote ng-build to history"), "{err}");
    assert_eq!(sb.snapshot(), snap);
    assert_eq!(sb.current(), h1);
    let last = sb.history().last().unwrap().clone();
    assert_eq!(
        (
            last.kind.as_str(),
            last.ver.as_str(),
            last.prev.as_str(),
            last.result.as_str(),
            last.sha.as_str(),
            last.job.as_deref()
        ),
        (
            "install",
            h2.as_str(),
            h1.as_str(),
            "ng-build",
            full.as_str(),
            Some("-")
        )
    );
    let text = fs::read_to_string(sb.rel().join("history")).unwrap();
    let h = banto_cli::guide::install_history(&text, &full).unwrap();
    assert_eq!(h.last_ng.map(|(_, r)| r), Some("ng-build".to_string()));
    let wts = sb.ok(sb.git(&["worktree", "list"]));
    assert_eq!(wts.lines().count(), 1, "{wts}");
}

/// A failed build in a HOME without history (no install yet) writes the history with its header and one ng-build line,
/// with no seed line and no previous version, exits 1 and makes no link
#[test]
fn build_failure_without_history_records_ng_build() {
    let sb = Sandbox::new();
    let h = sb.head_short();
    let full = full_sha(&sb, "HEAD");
    let fake = sb.root.join("fake-cargo");
    fs::create_dir_all(&fake).unwrap();
    fs::write(
        fake.join("cargo"),
        "#!/bin/sh\necho 'error: could not compile' >&2\nexit 101\n",
    )
    .unwrap();
    common::make_executable(&fake.join("cargo"));
    assert!(!sb.rel().join("history").exists());
    let out = sb
        .cmd("sh")
        .env(
            "PATH",
            format!(
                "{}:{}",
                fake.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .arg(sb.repo().join("scripts/install.sh"))
        .output()
        .unwrap();
    let (code, err) = code_and_err(&out);
    assert_eq!(code, Some(1), "{err}");
    assert!(fs::symlink_metadata(sb.link()).is_err());
    let text = fs::read_to_string(sb.rel().join("history")).unwrap();
    assert!(text.starts_with('#'), "{text}");
    let rows: Vec<(String, String, String, String, String)> = sb
        .history()
        .into_iter()
        .map(|l| (l.kind, l.ver, l.prev, l.result, l.sha))
        .collect();
    assert_eq!(
        rows,
        vec![(
            "install".to_string(),
            h,
            "-".to_string(),
            "ng-build".to_string(),
            full.clone()
        )]
    );
    let hist = banto_cli::guide::install_history(&text, &full).unwrap();
    assert_eq!(hist.last_ng.map(|(_, r)| r), Some("ng-build".to_string()));
}

/// A commit whose bnt has no `self install --repo` (from before install.sh ran it) is refused after the build with
/// exit 1 and the way back (bnt-rollback); nothing is switched or written
#[test]
fn commit_without_self_install_repo_is_refused() {
    let (sb, v) = Sandbox::installed(1);
    let h1 = v[0].clone();
    sb.commit();
    let old = sb.root.join("bnt-old");
    fs::write(
        &old,
        format!(
            "#!/bin/sh\nif [ \"$1 $2 $3\" = 'self install --help' ]; then\n  echo 'Usage: bnt self install (--approved <message ID> --job <job> | --first-install) [--force]'\n  exit 0\nfi\nexec '{REAL_BNT}' \"$@\"\n"
        ),
    )
    .unwrap();
    common::make_executable(&old);
    let hist = fs::read(sb.rel().join("history")).unwrap();
    let snap = sb.snapshot();
    let out = sb.install_bin(&old, &["--force"]);
    let (code, err) = code_and_err(&out);
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("install.sh cannot install it"), "{err}");
    assert!(err.contains("bnt-rollback"), "{err}");
    assert_eq!(fs::read(sb.rel().join("history")).unwrap(), hist);
    assert_eq!(sb.snapshot(), snap);
    assert_eq!(sb.current(), h1);
}

/// install.sh with a HEAD that is an ancestor of the current version: without --force exit 3 (nothing changes). --force
/// is passed to bnt self install, which installs it and notes force (also together with --dirty and --bin)
#[test]
fn install_sh_refuses_ancestor_head_unless_forced() {
    let (sb, v) = Sandbox::installed(3);
    let (h1, h0, h2) = (v[0].clone(), v[1].clone(), v[2].clone());
    assert_eq!(sb.current(), h2);

    // Without --force, exit 3 (nothing changes)
    sb.ok(sb.git(&["checkout", "-q", &h1]));
    let before = fs::read(sb.rel().join("history")).unwrap();
    let snap = sb.snapshot();
    let out = sb.install(&[]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("That overwrites a newer version with an older one")
            && err.contains("use --force"),
        "{err}"
    );
    assert_eq!(fs::read(sb.rel().join("history")).unwrap(), before);
    assert_eq!(sb.snapshot(), snap);
    assert_eq!(sb.current(), h2);

    sb.ok(sb.git(&["checkout", "-q", &h0]));
    sb.ok(sb.install(&["--force"]));
    assert_eq!(sb.current(), h0);
    let last = sb.history().last().unwrap().clone();
    assert_eq!(
        (last.kind.as_str(), last.result.as_str()),
        ("install", "ok")
    );
    assert!(last.note.contains("force"), "{last:?}");

    // --force reaches bnt self install together with --dirty (a clean tree installs by SHA), and also before --bin
    sb.ok(sb.git(&["checkout", "-q", &h1]));
    let out = sb.ok(sb
        .cmd("sh")
        .arg(sb.repo().join("scripts/install.sh"))
        .args(["--force", "--dirty", "--bin", REAL_BNT])
        .output()
        .unwrap());
    assert!(out.contains(&format!("Installed: {h1}")), "{out}");
    assert_eq!(sb.current(), h1);
    assert!(sb.history().last().unwrap().note.contains("force"));
}

/// The lock between installs (under releases, taken with mkdir)
fn install_lock(sb: &Sandbox) -> PathBuf {
    sb.rel().join(".install.lock")
}

/// bnt_install_ja with extra environment variables
fn bnt_install_ja_env(sb: &Sandbox, sha: &str, extra: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut c = sb.cmd("/bin/sh");
    c.env("LANG", "ja_JP.UTF-8")
        .env("LC_ALL", "ja_JP.UTF-8")
        .arg(sb.repo().join("scripts/install.sh"))
        .arg(sha)
        .args(["--bin", REAL_BNT])
        .args(extra);
    for (k, v) in envs {
        c.env(k, v);
    }
    c.output().unwrap()
}

/// --skip-contained: an ancestor of the current version or the same SHA does nothing and exits 0 with one "Skipped"
/// line. A descendant is installed as usual. Without it an ancestor is exit 3 as usual. With --force it is a usage error (exit 2)
#[test]
fn skip_contained_skips_ancestor_and_same_sha_and_conflicts_with_force() {
    let (sb, v) = Sandbox::installed(2);
    let (h1, h2) = (v[0].clone(), v[1].clone());
    let hist = fs::read(sb.rel().join("history")).unwrap();
    let snap = sb.snapshot();
    let rels = sb.releases();

    // Without --skip-contained an ancestor is exit 3 as usual
    let out = bnt_install_ja(&sb, &h1, &[]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert!(!install_lock(&sb).exists(), "exit 3 left the lock");
    // With --force or --dirty it is a usage error (exit 2)
    for args in [
        ["--skip-contained", "--force"],
        ["--force", "--skip-contained"],
    ] {
        let out = bnt_install_ja(&sb, &h1, &args);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
    }
    let worker = sb.repo().join("share/docs/worker.md");
    let clean = fs::read(&worker).unwrap();
    fs::write(&worker, b"changed\n").unwrap();
    let out = sb.install(&["--dirty", "--skip-contained"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    fs::write(&worker, clean).unwrap();
    assert_eq!(fs::read(sb.rel().join("history")).unwrap(), hist);
    assert_eq!(sb.snapshot(), snap);
    assert_eq!(sb.current(), h2);

    for h in [&h1, &h2] {
        let out = bnt_install_ja(&sb, h, &["--skip-contained"]);
        let stdout = sb.ok(out.clone());
        assert_eq!(
            stdout.lines().collect::<Vec<_>>(),
            vec![format!(
                "Skipped: {h} is contained in the current version {h2}"
            )],
            "{out:?}"
        );
        assert!(
            !String::from_utf8_lossy(&out.stderr)
                .to_lowercase()
                .contains("smoke test"),
            "{out:?}"
        );
        assert_eq!(fs::read(sb.rel().join("history")).unwrap(), hist);
        assert_eq!(sb.snapshot(), snap);
        assert_eq!(sb.releases(), rels);
        assert!(!install_lock(&sb).exists(), "the lock was left");
    }

    // A descendant is installed
    let h3 = sb.commit();
    let out = sb.ok(bnt_install_ja(&sb, &h3, &["--skip-contained"]));
    assert!(out.contains(&format!("Installed: {h3}")), "{out}");
    assert_eq!(sb.current(), h3);
    assert!(!sb.history().last().unwrap().note.contains("force"));
    assert!(!install_lock(&sb).exists(), "the lock was left");
}

/// When another install holds the lock it waits, and when the wait runs out it refuses with exit 14 and the owner's pid
/// (the lock stays). The lock is taken before the ancestor gate (exit 3). When the lock frees up it installs, then removes the lock
#[test]
fn install_waits_for_lock_then_refuses() {
    let (sb, v) = Sandbox::installed(2);
    let (h1, h2) = (v[0].clone(), v[1].clone());
    let hist = fs::read(sb.rel().join("history")).unwrap();
    let snap = sb.snapshot();

    let lock = install_lock(&sb);
    fs::create_dir(&lock).unwrap();
    fs::write(lock.join("pid"), "4242\n").unwrap();
    let wait = env_var("INSTALL_LOCK_WAIT_MS");
    let poll = env_var("INSTALL_LOCK_POLL_MS");
    // Wait 200, retry every 100: it gives up after two retries (two sleep 0.1). No upper bound on the wall clock (load varies)
    for (sha, extra) in [
        (h1.as_str(), &[][..]),
        (h1.as_str(), &["--skip-contained"][..]),
        (h2.as_str(), &[][..]),
    ] {
        let start = Instant::now();
        let out = bnt_install_ja_env(&sb, sha, extra, &[(&wait, "200"), (&poll, "100")]);
        let took = start.elapsed();
        assert_eq!(out.status.code(), Some(14), "{out:?}");
        assert!(took >= Duration::from_millis(200), "did not wait: {took:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        // The time waited is the sum of the retry intervals: 100+100 with 100 (1000 with the default)
        assert!(
            err.contains("Waited 200 ms; refusing"),
            "the retry interval setting did not work: {err}"
        );
        assert!(err.contains("4242"), "{err}");
        assert!(
            lock.join("pid").is_file(),
            "removed the other install's lock"
        );
        assert!(out.stdout.is_empty(), "{out:?}");
    }
    assert_eq!(fs::read(sb.rel().join("history")).unwrap(), hist);
    assert_eq!(sb.snapshot(), snap);

    // A retry interval that is not a number, 0 or negative: refuses without doing anything (no falling back to the default)
    for bad in ["abc", "0", "-5", "0.5", "0100"] {
        let out = bnt_install_ja_env(&sb, &h2, &[], &[(&wait, "200"), (&poll, bad)]);
        assert_eq!(out.status.code(), Some(1), "{bad:?}: {out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(&poll), "{bad:?}: {err}");
        assert!(
            lock.join("pid").is_file(),
            "removed the other install's lock"
        );
    }
    assert_eq!(fs::read(sb.rel().join("history")).unwrap(), hist);
    assert_eq!(sb.snapshot(), snap);

    // On a first install too: exit 14, the other install's lock stays, no symlink and no history
    let sb2 = Sandbox::new();
    let lock2 = install_lock(&sb2);
    fs::create_dir_all(&lock2).unwrap();
    fs::write(lock2.join("pid"), "1\n").unwrap();
    let out = bnt_install_ja_env(&sb2, &sb2.commit(), &[], &[(&wait, "50"), (&poll, "10")]);
    assert_eq!(out.status.code(), Some(14), "{out:?}");
    assert!(lock2.join("pid").is_file());
    assert!(fs::symlink_metadata(sb2.link()).is_err());
    assert!(!sb2.rel().join("history").exists());

    // Once free, it installs
    fs::remove_dir_all(&lock).unwrap();
    let h3 = sb.commit();
    sb.ok(bnt_install_ja_env(
        &sb,
        &h3,
        &[],
        &[(&wait, "200"), (&poll, "100")],
    ));
    assert_eq!(sb.current(), h3);
    assert!(!lock.exists(), "the lock was left");
}

/// A failed install and a stopped install also remove the lock
#[test]
fn install_lock_is_removed_on_failure_and_term() {
    let (sb, v) = Sandbox::installed(1);
    let h1 = v[0].clone();
    let lock = install_lock(&sb);

    // Fails in the smoke test
    let bad = sb.failing_bin("status");
    let h2 = sb.commit();
    let out = sb.bnt_install(&h2, &bad);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(!lock.exists(), "a failed install left the lock");

    // TERM during the smoke test
    let marker = sb.root.join("in-smoke");
    let slow = sb.root.join("bnt-slow");
    fs::write(
        &slow,
        format!(
            "#!/bin/sh\nif [ \"$1\" = status ]; then : >'{}'; sleep 30; fi\nexec '{REAL_BNT}' \"$@\"\n",
            marker.display()
        ),
    )
    .unwrap();
    common::make_executable(&slow);
    let d = Daemon::spawn(
        &sb,
        &format!(
            "sh '{}' {h2} --bin '{}'",
            sb.repo().join("scripts/install.sh").display(),
            sb.placed(&slow).display()
        ),
    );
    let start = Instant::now();
    while !marker.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "did not get to the smoke test"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(lock.is_dir(), "no lock during the install");
    // the lock holds the pid of bnt self install, a child of install.sh
    let owner = fs::read_to_string(lock.join("pid")).unwrap();
    assert_ne!(owner.trim(), d.pid.to_string());
    Command::new("kill")
        .env_clear()
        .args(["-TERM", &d.pid.to_string()])
        .status()
        .unwrap();
    assert!(d.wait_exit(Duration::from_secs(10)), "TERM did not end it");
    assert!(!lock.exists(), "TERM left the lock");
    assert_eq!(sb.current(), h1);
    // install.sh waited for it: no worktree and no throwaway folder is left
    let wts = sb.ok(sb.git(&["worktree", "list"]));
    assert_eq!(wts.lines().count(), 1, "{wts}");
    assert!(
        fs::read_dir(sb.root.join("tmp")).unwrap().next().is_none(),
        "tmp was left"
    );
}

// ---- The guide changes check (scripts/check-guide-decision.sh) ----

const GUIDE_CHECK: &str = "scripts/check-guide-decision.sh";
const GUIDE_HEADING: &str = "### Guide changes";

/// The test repo: share/docs/a.md and an existing decision docs/decisions/old.md on main, origin/main pointed there,
/// then the work branch work
struct GuideRepo {
    sb: common::Sandbox,
    path: String,
}

impl GuideRepo {
    fn new() -> Self {
        let sb = common::Sandbox::new();
        let path = std::env::var("PATH").unwrap_or_default();
        let g = GuideRepo { sb, path };
        common::init_repo(&g.sb.dir, &g.path, &g.repo(), "main");
        g.write("share/docs/a.md", "one\ntwo\nthree\n");
        g.write(
            "docs/decisions/old.md",
            "# An old decision\n\n## Decision\n",
        );
        g.commit("base");
        g.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        g.git(&["checkout", "-q", "-b", "work"]);
        g
    }

    fn repo(&self) -> PathBuf {
        self.sb.dir.join("repo")
    }

    fn write(&self, rel: &str, body: &str) {
        let p = self.repo().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        common::git_in(&self.sb.dir, &self.path, &self.repo(), args)
    }

    fn commit(&self, msg: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", msg]);
    }

    /// Run the script in the repo (env_clear, then HOME, PATH, LANG and the GitHub variables only)
    fn run(&self, event: Option<&str>, base_ref: Option<&str>) -> Output {
        let mut c = Command::new("sh");
        c.arg(src_dir().join(GUIDE_CHECK))
            .current_dir(self.repo())
            .env_clear()
            .env("HOME", &self.sb.dir)
            .env("PATH", &self.path)
            .env("LANG", "ja_JP.UTF-8")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        common::no_ident_guess(&mut c);
        if let Some(e) = event {
            c.env("GITHUB_EVENT_NAME", e);
        }
        if let Some(b) = base_ref {
            c.env("GITHUB_BASE_REF", b);
        }
        c.output().unwrap()
    }

    fn pr(&self) -> Output {
        self.run(Some("pull_request"), Some("main"))
    }
}

fn guide_dump(o: &Output) -> String {
    format!(
        "code {:?}\nstdout:\n{}\nstderr:\n{}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn guide_ok(o: &Output) {
    assert_eq!(o.status.code(), Some(0), "{}", guide_dump(o));
}

fn guide_fails(o: &Output) -> String {
    assert_eq!(o.status.code(), Some(1), "{}", guide_dump(o));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(err.contains("Fix: "), "no fix:\n{err}");
    err
}

#[test]
fn guide_check_fails_on_added_guide_line_without_new_decision_heading() {
    let g = GuideRepo::new();
    g.write("share/docs/a.md", "one\ntwo\nan added line\n\n   \nthree\n");
    g.commit("add guide line");
    let err = guide_fails(&g.pr());
    // The file, line number and text of the added line (lines of only spaces do not count)
    assert!(err.contains("share/docs/a.md:3: an added line"), "{err}");
    assert!(!err.contains("share/docs/a.md:4:"), "{err}");
    assert!(err.contains(GUIDE_HEADING), "{err}");
}

#[test]
fn guide_check_shows_only_first_lines_of_many_additions() {
    let g = GuideRepo::new();
    let body: String = (1..=8).map(|i| format!("added {i}\n")).collect();
    g.write("share/docs/b.md", &body);
    g.commit("new guide");
    let err = guide_fails(&g.pr());
    assert!(err.contains("share/docs/b.md:5: added 5"), "{err}");
    assert!(!err.contains("added 6"), "only the first few:\n{err}");
}

#[test]
fn guide_check_passes_with_heading_in_new_decision() {
    let g = GuideRepo::new();
    g.write("share/docs/a.md", "one\ntwo\nan added line\nthree\n");
    g.write(
        "docs/decisions/new.md",
        &format!(
            "# A new decision\n\n## Decision\n\n{GUIDE_HEADING}\n\n| guide | what was added |\n"
        ),
    );
    g.commit("add guide line with decision");
    let o = g.pr();
    guide_ok(&o);
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("docs/decisions/new.md"),
        "{}",
        guide_dump(&o)
    );
}

#[test]
fn guide_check_passes_on_delete_only() {
    let g = GuideRepo::new();
    g.write("share/docs/a.md", "one\nthree\n");
    g.commit("delete guide line");
    guide_ok(&g.pr());
}

#[test]
fn guide_check_fails_when_heading_only_added_to_existing_decision() {
    let g = GuideRepo::new();
    g.write("share/docs/a.md", "one\ntwo\nan added line\nthree\n");
    g.write(
        "docs/decisions/old.md",
        &format!("# An old decision\n\n## Decision\n\n{GUIDE_HEADING}\n"),
    );
    g.commit("heading in old decision");
    guide_fails(&g.pr());
}

#[test]
fn guide_check_skips_outside_pull_request() {
    let g = GuideRepo::new();
    g.write("share/docs/a.md", "one\ntwo\nan added line\nthree\n");
    g.commit("add guide line");
    // It skips even without the ref (a push to main and a local run do not compare)
    g.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
    for event in [Some("push"), Some(""), None] {
        let o = g.run(event, None);
        guide_ok(&o);
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(out.contains("skipped ("), "{event:?}: {}", guide_dump(&o));
        assert_eq!(out.lines().count(), 1, "{event:?}: {}", guide_dump(&o));
    }
}

#[test]
fn guide_check_fails_without_base_ref() {
    let g = GuideRepo::new();
    g.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
    let err = guide_fails(&g.pr());
    assert!(err.contains("origin/main"), "{err}");
    assert!(err.contains("fetch-depth: 0"), "{err}");
    // It looks at the target of GITHUB_BASE_REF (a missing ref fails)
    let g = GuideRepo::new();
    let err = guide_fails(&g.run(Some("pull_request"), Some("release")));
    assert!(err.contains("origin/release"), "{err}");
}

#[test]
fn guide_check_ignores_additions_on_advanced_base() {
    let g = GuideRepo::new();
    g.write("docs/note.md", "work\n");
    g.commit("work");
    // main moved on and someone else added to share/docs/ (not counted, since it compares from the merge base)
    g.git(&["checkout", "-q", "main"]);
    g.write("share/docs/a.md", "one\ntwo\nsomeone else's line\nthree\n");
    g.commit("other");
    g.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    g.git(&["checkout", "-q", "work"]);
    guide_ok(&g.pr());
}

// ---------------------------------------------------------------- The Don't reasons check (scripts/check-guide-reasons.sh)

const REASON_CHECK: &str = "scripts/check-guide-reasons.sh";
const REASON_BASELINE: &str = "docs/contributing/guide-reasons-baseline.txt";

/// The test root: share/docs/*.md and the baseline file, with the script run in the root (no git)
struct ReasonDir {
    sb: common::Sandbox,
}

impl ReasonDir {
    fn new() -> Self {
        let r = ReasonDir {
            sb: common::Sandbox::new(),
        };
        fs::create_dir_all(r.root().join("share/docs")).unwrap();
        fs::create_dir_all(r.root().join(REASON_BASELINE).parent().unwrap()).unwrap();
        r
    }

    fn root(&self) -> PathBuf {
        self.sb.dir.join("work")
    }

    fn write(&self, rel: &str, body: &str) {
        fs::write(self.root().join(rel), body).unwrap();
    }

    fn baseline(&self, body: &str) {
        self.write(REASON_BASELINE, body);
    }

    /// Run the script in the root (env_clear, then HOME, PATH and LANG only; no GitHub variables, so it always runs)
    fn run_in(dir: &Path, home: &Path) -> Output {
        Command::new("sh")
            .arg(src_dir().join(REASON_CHECK))
            .current_dir(dir)
            .env_clear()
            .env("HOME", home)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("LANG", "ja_JP.UTF-8")
            .output()
            .unwrap()
    }

    fn run(&self) -> Output {
        Self::run_in(&self.root(), &self.sb.dir)
    }
}

/// A guide with lines with and without a reason in its Don't section, and a line without a reason in another section
const REASON_DOC: &str = "\
# Role

## Waiting
- lines of other sections are not checked

## Don't
- Do not poll, because wait takes the messages
- A line with no reason
- A reference is enough (bnt help stuck)
  - An indented line with no reason

## Next section
- not checked either
";

#[test]
fn reason_check_passes_when_count_matches_baseline() {
    let r = ReasonDir::new();
    r.write("share/docs/a.md", REASON_DOC);
    r.write("share/docs/b.md", "# No Don't section\n\n- something\n");
    r.baseline("# bullets without a reason per guide\nshare/docs/a.md 2\n");
    let o = r.run();
    guide_ok(&o);
}

#[test]
fn reason_check_fails_over_baseline_with_file_and_line() {
    let r = ReasonDir::new();
    r.write("share/docs/a.md", REASON_DOC);
    r.baseline("share/docs/a.md 1\n");
    let err = guide_fails(&r.run());
    assert!(
        err.contains("share/docs/a.md:8: - A line with no reason"),
        "{err}"
    );
    assert!(
        err.contains("share/docs/a.md:10:   - An indented line with no reason"),
        "{err}"
    );
    // Lines with a reason and lines of other sections are not listed
    assert!(!err.contains("Do not poll"), "{err}");
    assert!(!err.contains("bnt help stuck"), "{err}");
    assert!(!err.contains("other sections"), "{err}");
    assert!(!err.contains("not checked either"), "{err}");
}

#[test]
fn reason_check_treats_missing_baseline_entry_as_zero() {
    let r = ReasonDir::new();
    r.write("share/docs/a.md", REASON_DOC);
    r.baseline("");
    let err = guide_fails(&r.run());
    assert!(err.contains("share/docs/a.md:8:"), "{err}");
    // Without the baseline file it compares with 0 too
    fs::remove_file(r.root().join(REASON_BASELINE)).unwrap();
    let err = guide_fails(&r.run());
    assert!(err.contains("share/docs/a.md:8:"), "{err}");
}

#[test]
fn reason_check_fails_under_baseline_and_says_lower_it() {
    let r = ReasonDir::new();
    r.write("share/docs/a.md", REASON_DOC);
    // The baseline of a guide that is gone must come down too
    r.baseline("share/docs/a.md 3\nshare/docs/gone.md 1\n");
    let err = guide_fails(&r.run());
    assert!(!err.contains("share/docs/a.md:8:"), "{err}");
    assert!(err.contains("share/docs/a.md 2"), "{err}");
    assert!(err.contains("share/docs/gone.md 0"), "{err}");
    assert!(err.contains(REASON_BASELINE), "{err}");
}

/// The section titles Don'ts and Do not and the reason words, in any case
#[test]
fn reason_check_reads_english_sections_and_reason_words() {
    let r = ReasonDir::new();
    r.write(
        "share/docs/en.md",
        "\
# Role

## Don'ts
- Do not poll, because wait takes the message
- No reason here
- Do not skip it, otherwise the ledger breaks

## Do not touch
- Leave the old root alone so that nothing is lost
- Another line without a reason

## Next
- not checked
",
    );
    r.baseline("");
    let err = guide_fails(&r.run());
    assert!(
        err.contains("share/docs/en.md:5: - No reason here"),
        "{err}"
    );
    assert!(
        err.contains("share/docs/en.md:10: - Another line without a reason"),
        "{err}"
    );
    // Lines with a reason word are not listed
    assert!(!err.contains("Do not poll"), "{err}");
    assert!(!err.contains("Do not skip it"), "{err}");
    assert!(!err.contains("Leave the old root"), "{err}");
    assert!(!err.contains("not checked"), "{err}");
}

/// A reference counts only as the whole words `bnt help`: a line that only names bnt has no reason
#[test]
fn reason_check_needs_the_whole_reference_words() {
    let r = ReasonDir::new();
    r.write(
        "share/docs/a.md",
        "## Don't\n- Run bnt start twice\n- Skip the brief (bnt help brief)\n",
    );
    r.baseline("");
    let err = guide_fails(&r.run());
    assert!(
        err.contains("share/docs/a.md:2: - Run bnt start twice"),
        "{err}"
    );
    assert!(!err.contains("Skip the brief"), "{err}");
}

#[test]
fn reason_check_passes_on_this_repo() {
    let sb = common::Sandbox::new();
    let o = ReasonDir::run_in(&src_dir(), &sb.dir);
    guide_ok(&o);
}

// ---------------------------------------------------------------- the approval gate of install

const GATE_A: &str = "20261118-gate-a";
const GATE_B: &str = "20261118-gate-b";

/// install.sh <SHA> --bin <the real bnt> [arguments] with no approval inputs (/bin/sh, ja_JP.UTF-8)
fn gate_install(sb: &Sandbox, sha: &str, extra: &[&str]) -> Output {
    sb.bare_cmd("/bin/sh")
        .env("LANG", "ja_JP.UTF-8")
        .env("LC_ALL", "ja_JP.UTF-8")
        .arg(sb.repo().join("scripts/install.sh"))
        .arg(sha)
        .args(["--bin", REAL_BNT])
        .args(extra)
        .output()
        .unwrap()
}

/// Record in ledger `db` that auto-merge of job `job` was turned on at `head` (events automerge op=enable), as `bnt
/// automerge enable` writes it: GitHub has not merged it yet
fn automerge_on(db: &Path, job: &str, head: &str) {
    rusqlite::Connection::open(db)
        .unwrap()
        .execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (1, ?1, 'lead', 'automerge', ?2)",
            rusqlite::params![
                job,
                serde_json::json!({"op": "enable", "head": head}).to_string()
            ],
        )
        .unwrap();
}

/// Record in ledger `db` that GitHub merged PR head `head` of job `job` as commit `merge` on the base, as `bnt next`
/// keeps it when it sees the merged PR (events automerge op=merged)
fn pr_merged(db: &Path, job: &str, merge: &str, head: &str) {
    rusqlite::Connection::open(db)
        .unwrap()
        .execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (1, ?1, 'lead', 'automerge', ?2)",
            rusqlite::params![
                job,
                serde_json::json!({"op": "merged", "pr": 7, "merge": merge, "head": head})
                    .to_string()
            ],
        )
        .unwrap();
}

/// Add a job with the real bnt in the default root of the throwaway HOME
fn seed_job(sb: &Sandbox, name: &str) {
    let o = Command::new(REAL_BNT)
        .env_clear()
        .env("HOME", sb.home())
        .env(env_var("DEV"), "1")
        .env(env_var("CONFIG"), "none")
        .args(["dev", "seed-job", name])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

/// The real ledger's banto.db (content, mtime) and banto.db-wal (content, size and mtime if present, else None)
type FileState = Option<(Vec<u8>, u64, std::time::SystemTime)>;
fn ledger_state(sb: &Sandbox) -> Vec<(String, FileState)> {
    [DB_FILE.to_string(), format!("{DB_FILE}-wal")]
        .into_iter()
        .map(|n| {
            let p = sb.state().join(&n);
            let s = fs::metadata(&p)
                .ok()
                .map(|m| (fs::read(&p).unwrap(), m.len(), m.modified().unwrap()));
            (n, s)
        })
        .collect()
}

fn bnt_version() -> String {
    let o = Command::new(REAL_BNT)
        .env_clear()
        .arg("version")
        .output()
        .unwrap();
    String::from_utf8(o.stdout).unwrap().trim().to_string()
}

fn code_and_err(out: &Output) -> (Option<i32>, String) {
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// It needs --approved <message ID> --job <job>. It checks in the ledger copy that the message is an answer that is not
/// withdrawn, has install in approve, and belongs to that job (whose repo is the same git) before switching; otherwise
/// ng-approval and no switch. A first install without a ledger needs only --first-install. The real ledger stays the same
#[test]
fn install_requires_install_answer_of_the_job() {
    let sb = Sandbox::new();
    let h1 = sb.commit();
    // Missing or malformed approval arguments are a usage error (exit 2, nothing written)
    for args in [
        &["--approved", "1"][..],
        &["--job", GATE_A][..],
        &["--approved", "x1", "--job", GATE_A][..],
        &["--approved", "01", "--job", GATE_A][..],
        &["--first-install", "--approved", "1", "--job", GATE_A][..],
    ] {
        let out = gate_install(&sb, &h1, args);
        let (code, err) = code_and_err(&out);
        assert_eq!(code, Some(2), "{args:?}: {err}");
        assert!(
            err.contains("--approved <ID> --job <job>"),
            "{args:?}: {err}"
        );
        assert!(err.contains("--first-install"), "{args:?}: {err}");
        assert!(!sb.rel().join("history").exists(), "{args:?}");
    }
    // No ledger and no --first-install
    let out = gate_install(&sb, &h1, &["--approved", "1", "--job", GATE_A]);
    let (code, err) = code_and_err(&out);
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("--first-install"), "{err}");
    assert!(!sb.link().exists());
    let last = sb.history().last().unwrap().clone();
    assert_eq!(
        (last.ver.as_str(), last.result.as_str()),
        (h1.as_str(), "ng-approval")
    );
    // A first install goes in with --first-install and prints the post-install checks (version, doctor, status --brief)
    let out = sb.ok(gate_install(&sb, &h1, &["--first-install"]));
    assert_eq!(sb.current(), h1);
    let link = sb.link().display().to_string();
    for c in ["version", "doctor", "status --brief"] {
        assert!(
            out.contains(&format!("== check: {link} {c}\n")),
            "{c}: {out}"
        );
    }
    assert!(out.contains(&format!("\n{}\n", bnt_version())), "{out}");

    // The ledger: jobs A and B and various messages
    seed_job(&sb, GATE_A);
    seed_job(&sb, GATE_B);
    seed_job(&sb, "20261118-gate-c");
    let db = sb.state().join(DB_FILE);
    let text = sb.answer(&db, GATE_A, None);
    let merge = sb.answer(&db, GATE_A, Some("merge"));
    let other = sb.answer(&db, GATE_B, Some("install"));
    let ok = sb.answer(&db, GATE_A, Some("merge,install"));
    let (question, withdrawn, elsewhere) = {
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute(
            "INSERT INTO messages(job, kind, sender, recipient, body, approve, created_at)
             VALUES (?1, 'question', 'lead', 'banto', 'may I install?', 'install', 0)",
            [GATE_A],
        )
        .unwrap();
        let q = c.last_insert_rowid();
        drop(c);
        let w = sb.answer(&db, GATE_A, Some("install"));
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute("UPDATE messages SET superseded=1 WHERE id=?1", [w])
            .unwrap();
        drop(c);
        // a job whose repo is another git
        let e = sb.answer(&db, "20261118-gate-c", Some("install"));
        let away = sb.root.join("away");
        sb.ok(sb.git(&["init", "-q", away.to_str().unwrap()]));
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute(
            "UPDATE jobs SET repo=?1 WHERE name='20261118-gate-c'",
            [away.display().to_string()],
        )
        .unwrap();
        (q, w, e)
    };
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::options()
        .write(true)
        .open(&db)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let before = ledger_state(&sb);
    assert_eq!(before[0].1.as_ref().unwrap().2, old);

    let h2 = sb.commit();
    let snap = sb.snapshot();
    let jobs = |id: i64, r: &'static str| (id, r);
    for ((id, job), why) in [
        (
            jobs(9999, GATE_A),
            "message 9999 is not in the ledger".to_string(),
        ),
        (
            jobs(question, GATE_A),
            format!("message {question} is not an answer"),
        ),
        (
            jobs(text, GATE_A),
            format!("message {text} is not install approval"),
        ),
        (
            jobs(merge, GATE_A),
            format!("message {merge} is not install approval (approve=merge"),
        ),
        (
            jobs(other, GATE_A),
            format!("message {other} is an answer for job {GATE_B} (installing {GATE_A})"),
        ),
        (
            jobs(withdrawn, GATE_A),
            format!("message {withdrawn} is withdrawn"),
        ),
        (
            jobs(elsewhere, "20261118-gate-c"),
            "a different git from".to_string(),
        ),
    ] {
        let out = gate_install(&sb, &h2, &["--approved", &id.to_string(), "--job", job]);
        let (code, err) = code_and_err(&out);
        assert_eq!(code, Some(1), "{why}: {err}");
        assert!(err.contains(&why), "{why}: {err}");
        assert_eq!(sb.snapshot(), snap, "{why}: switched");
        assert_eq!(sb.current(), h1);
        let last = sb.history().last().unwrap().clone();
        assert_eq!(
            (last.ver.as_str(), last.result.as_str()),
            (h2.as_str(), "ng-approval"),
            "{why}"
        );
        assert!(
            ledger_state(&sb) == before,
            "{why}: the real ledger changed"
        );
    }
    // A ledger, and only --first-install
    let out = gate_install(&sb, &h2, &["--first-install"]);
    let (code, err) = code_and_err(&out);
    assert_eq!(code, Some(1), "{err}");
    assert!(
        err.contains("--first-install although a ledger exists"),
        "{err}"
    );
    assert_eq!(sb.snapshot(), snap);
    assert_eq!(sb.history().last().unwrap().result, "ng-approval");

    // With the approval it goes in. The checks run the version in the real HOME on the ledger copy (not in the real root)
    let out = sb.ok(gate_install(
        &sb,
        &h2,
        &["--approved", &ok.to_string(), "--job", GATE_A],
    ));
    assert_eq!(sb.current(), h2);
    let last = sb.history().last().unwrap().clone();
    assert_eq!(last.result, "ok");
    assert!(
        last.note.contains(&format!("approval {ok} (job {GATE_A})")),
        "{last:?}"
    );
    assert_eq!(last.job.as_deref(), Some(GATE_A), "{last:?}");
    for c in ["version", "doctor", "status --brief"] {
        assert!(
            out.contains(&format!("== check: {link} {c}\n")),
            "{c}: {out}"
        );
    }
    assert!(out.contains(&format!("\n{}\n", bnt_version())), "{out}");
    assert!(out.contains("Root: "), "{out}");
    assert!(
        !out.contains(&format!("Root: {}", sb.state().display())),
        "the checks opened the real root: {out}"
    );
    assert!(
        ledger_state(&sb) == before,
        "the install changed the real ledger"
    );
}

/// An install approval older than the job's latest merge approval does not count: refused with ng-approval and no
/// switch. An install approval after the merge approval passes
#[test]
fn install_refuses_install_approval_older_than_the_merge_approval() {
    let sb = Sandbox::new();
    let h1 = sb.commit();
    sb.ok(gate_install(&sb, &h1, &["--first-install"]));
    seed_job(&sb, GATE_A);
    let db = sb.state().join(DB_FILE);
    let early = sb.answer(&db, GATE_A, Some("install"));
    let merge = sb.answer(&db, GATE_A, Some("merge"));
    let h2 = sb.commit();
    let snap = sb.snapshot();
    let out = gate_install(
        &sb,
        &h2,
        &["--approved", &early.to_string(), "--job", GATE_A],
    );
    let (code, err) = code_and_err(&out);
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains(&format!("merge approval {merge}")), "{err}");
    assert_eq!(sb.snapshot(), snap, "switched");
    assert_eq!(sb.current(), h1);
    assert_eq!(sb.history().last().unwrap().result, "ng-approval");
    let late = sb.answer(&db, GATE_A, Some("install"));
    sb.ok(gate_install(
        &sb,
        &h2,
        &["--approved", &late.to_string(), "--job", GATE_A],
    ));
    assert_eq!(sb.current(), h2);
}

/// A withdrawn merge approval after the install approval does not count, as in bnt next: the install passes
#[test]
fn self_install_ignores_withdrawn_later_merge_approval() {
    let sb = Sandbox::new();
    let h1 = sb.commit();
    sb.ok(gate_install(&sb, &h1, &["--first-install"]));
    seed_job(&sb, GATE_A);
    let db = sb.state().join(DB_FILE);
    sb.answer(&db, GATE_A, Some("merge"));
    let install = sb.answer(&db, GATE_A, Some("install"));
    let withdrawn = sb.answer(&db, GATE_A, Some("merge"));
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute("UPDATE messages SET superseded=1 WHERE id=?1", [withdrawn])
        .unwrap();
    let h2 = sb.commit();
    sb.ok(gate_install(
        &sb,
        &h2,
        &["--approved", &install.to_string(), "--job", GATE_A],
    ));
    assert_eq!(sb.current(), h2);
}

/// A source install with an install approval installs only the merged head of the approved job (or a commit on its base
/// that contains it): a SHA on another branch that does not contain it is ng-approval (exit 1) with no switch, and the
/// merged head itself passes
#[test]
fn self_install_takes_only_the_merged_head_of_the_job() {
    let sb = Sandbox::new();
    let h1 = sb.commit();
    sb.ok(gate_install(&sb, &h1, &["--first-install"]));
    seed_job(&sb, GATE_A);
    let db = sb.state().join(DB_FILE);
    let install = sb.answer(&db, GATE_A, Some("merge,install"));
    let merged = sb.commit();
    let merged_sha = full_sha(&sb, &merged);
    pr_merged(&db, GATE_A, &merged_sha, &merged_sha);
    sb.ok(sb.git(&["checkout", "-q", "-b", "side", &h1]));
    let unrelated = sb.commit();
    let approved = ["--approved", &install.to_string(), "--job", GATE_A];
    let snap = sb.snapshot();
    let (code, err) = code_and_err(&gate_install(&sb, &unrelated, &approved));
    assert_eq!(code, Some(1), "{err}");
    assert_eq!(sb.snapshot(), snap, "switched");
    assert_eq!(sb.history().last().unwrap().result, "ng-approval");
    sb.ok(gate_install(&sb, &merged, &approved));
    assert_eq!(sb.current(), merged);
}

/// The head auto-merge was turned on at is not merged until GitHub merges it: with only that record, its install is
/// ng-approval (exit 1) with no switch
#[test]
fn self_install_refuses_a_head_that_is_not_merged_yet() {
    let sb = Sandbox::new();
    let h1 = sb.commit();
    sb.ok(gate_install(&sb, &h1, &["--first-install"]));
    seed_job(&sb, GATE_A);
    let db = sb.state().join(DB_FILE);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE jobs SET kind='repo', repo=?1 WHERE name=?2",
            rusqlite::params![sb.repo().display().to_string(), GATE_A],
        )
        .unwrap();
    let install = install::add_answer(&db, GATE_A, Some("merge,install"));
    let pr_head = sb.commit();
    automerge_on(&db, GATE_A, &full_sha(&sb, &pr_head));
    let snap = sb.snapshot();
    let approved = ["--approved", &install.to_string(), "--job", GATE_A];
    let (code, err) = code_and_err(&gate_install(&sb, &pr_head, &approved));
    assert_eq!(code, Some(1), "{err}");
    assert_eq!(sb.snapshot(), snap, "switched");
    assert_eq!(sb.history().last().unwrap().result, "ng-approval");
}

/// After a squash (or rebase) merge, the commit GitHub made on the base does not contain the PR head. When `bnt next`
/// kept it as the PR's merge commit, the install of that commit passes
#[test]
fn self_install_takes_the_squash_commit_of_the_merged_pr() {
    let sb = Sandbox::new();
    let h1 = sb.commit();
    sb.ok(gate_install(&sb, &h1, &["--first-install"]));
    seed_job(&sb, GATE_A);
    let db = sb.state().join(DB_FILE);
    let install = sb.answer(&db, GATE_A, Some("merge,install"));
    let base = sb.ok(sb.git(&["rev-parse", "--abbrev-ref", "HEAD"]));
    sb.ok(sb.git(&["checkout", "-q", "-b", "feature"]));
    let pr_head = full_sha(&sb, &sb.commit());
    automerge_on(&db, GATE_A, &pr_head);
    sb.ok(sb.git(&["checkout", "-q", base.trim()]));
    let squash = sb.commit();
    pr_merged(&db, GATE_A, &full_sha(&sb, &squash), &pr_head);
    let approved = ["--approved", &install.to_string(), "--job", GATE_A];
    sb.ok(gate_install(&sb, &squash, &approved));
    assert_eq!(sb.current(), squash);
}

/// A SHA that is not in the repo is looked up again after git fetch origin (a SHA only on origin installs). Still
/// missing after the fetch: non-zero as before
#[test]
fn install_fetches_origin_when_sha_is_missing() {
    let sb = Sandbox::new();
    sb.commit();
    let origin = sb.root.join("origin.git");
    let other = sb.root.join("other");
    sb.ok(sb.git(&["clone", "-q", "--bare", ".", origin.to_str().unwrap()]));
    sb.ok(sb.git(&["remote", "add", "origin", origin.to_str().unwrap()]));
    sb.ok(sb.git(&[
        "clone",
        "-q",
        origin.to_str().unwrap(),
        other.to_str().unwrap(),
    ]));
    let in_other = |args: &[&str]| {
        sb.ok(sb
            .cmd("git")
            .current_dir(&other)
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap())
    };
    in_other(&["commit", "-q", "--allow-empty", "-m", "only on origin"]);
    in_other(&["push", "-q", "origin", "HEAD:refs/heads/only-origin"]);
    let full = in_other(&["rev-parse", "HEAD"]).trim().to_string();
    let short = in_other(&["rev-parse", "--short", "HEAD"])
        .trim()
        .to_string();
    assert!(
        !sb.git(&["cat-file", "-e", &format!("{full}^{{commit}}")])
            .status
            .success(),
        "setup: not in the repo yet"
    );
    let out = sb.ok(bnt_install_ja(&sb, &full, &[]));
    assert!(out.contains(&format!("Installed: {short}")), "{out}");
    assert_eq!(sb.current(), short);
    assert_eq!(sb.history().last().unwrap().sha, full);

    // A SHA that is nowhere is still missing after the fetch: non-zero (nothing written)
    let hist = fs::read(sb.rel().join("history")).unwrap();
    let out = bnt_install_ja(&sb, "0123456789abcdef0123456789abcdef01234567", &[]);
    let (code, err) = code_and_err(&out);
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("even after git fetch origin"), "{err}");
    assert_eq!(fs::read(sb.rel().join("history")).unwrap(), hist);
    assert_eq!(sb.current(), short);
}

/// The default lock wait is guide::INSTALL_LOCK_WAIT_MS (60 minutes). When the lock frees up during the wait, it installs (no exit 14)
#[test]
fn install_lock_waits_long_and_proceeds_when_freed() {
    let want = banto_cli::guide::INSTALL_LOCK_WAIT_MS;
    assert!(want >= 3_600_000, "{want}");

    let (sb, v) = Sandbox::installed(1);
    let h1 = v[0].clone();
    let lock = install_lock(&sb);
    fs::create_dir(&lock).unwrap();
    fs::write(lock.join("pid"), "4242\n").unwrap();
    let h2 = sb.commit();
    // Start it with the default wait and remove the lock once it shows it is waiting (stderr "waiting until it is free")
    let err_log = sb.root.join("lock-wait.err");
    let mut c = sb.cmd("/bin/sh");
    c.env("LANG", "ja_JP.UTF-8")
        .env(env_var("INSTALL_LOCK_POLL_MS"), "50")
        .arg(sb.repo().join("scripts/install.sh"))
        .arg(&h2)
        .args(["--bin", REAL_BNT]);
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(fs::File::create(&err_log).unwrap());
    let mut bg = common::Bg {
        child: Some(c.spawn().unwrap()),
    };
    let start = Instant::now();
    while !fs::read_to_string(&err_log)
        .unwrap_or_default()
        .contains("waiting until it is free")
    {
        assert!(
            bg.child.as_mut().unwrap().try_wait().unwrap().is_none(),
            "ended without waiting for the lock: {}",
            fs::read_to_string(&err_log).unwrap_or_default()
        );
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "never started waiting"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(sb.current(), h1);
    fs::remove_dir_all(&lock).unwrap();
    let out = bg
        .wait_for(Duration::from_secs(120))
        .expect("did not end after the lock was freed");
    let err = fs::read_to_string(&err_log).unwrap();
    assert_eq!(out.code, 0, "{}\n{err}", out.stdout);
    assert!(!err.contains("refusing"), "{err}");
    assert_eq!(sb.current(), h2);
    assert!(!lock.exists(), "the lock was left");
}

/// When a post-install check is non-zero, the switch stays, with exit 5 and a warning. bnt-rollback prints the version
/// of the version it went back to, and exits 5 when that is non-zero
#[test]
fn post_install_checks_warn_and_rollback_prints_version() {
    let sb = Sandbox::new();
    let h1 = sb.commit();
    let bad = sb.failing_bin("version");
    let out = sb.install_bin(&bad, &[]);
    let (code, err) = code_and_err(&out);
    assert_eq!(code, Some(banto_cli::guide::INSTALL_EXIT_CHECK), "{err}");
    assert!(
        err.contains("Warning: a post-install check exited non-zero: version"),
        "{err}"
    );
    assert_eq!(sb.current(), h1, "undid the switch on a non-zero check");
    assert_eq!(sb.history().last().unwrap().result, "ok");

    let h2 = sb.commit();
    let out = sb.ok(sb.install(&[]));
    assert!(out.contains(&format!("Installed: {h2}")), "{out}");
    let doctor = sb.failing_bin("doctor");
    let h3 = sb.commit();
    let out = sb.install_bin(&doctor, &[]);
    assert_eq!(out.status.code(), Some(5), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("doctor"),
        "{out:?}"
    );
    assert_eq!(sb.current(), h3);

    // Back to h2: prints version, exit 0
    let out = sb.ok(sb.rollback(&[&h2]));
    let link = sb.link().display().to_string();
    assert!(
        out.contains(&format!("== check: {link} version\n{}\n", bnt_version())),
        "{out}"
    );
    assert_eq!(sb.current(), h2);
    // Back to h1, whose version fails: the rollback is done, exit 5
    let out = sb.rollback(&[&h1]);
    let (code, err) = code_and_err(&out);
    assert_eq!(code, Some(5), "{err}");
    assert!(
        err.contains(&format!("version of the restored {h1} exited non-zero")),
        "{err}"
    );
    assert_eq!(sb.current(), h1);
}

// ---------------------------------------------------------------- the major gate of install

/// A sh that wraps the real bnt and shows the schema of `version --json` one major higher ("<major+1>.0"; everything else execs the real one)
fn major_up_bin(sb: &Sandbox) -> PathBuf {
    let p = sb.root.join("bnt-major-up");
    let up = banto_cli::ledger::SCHEMA_MAJOR + 1;
    fs::write(
        &p,
        format!(
            "#!/bin/sh\nif [ \"$1\" = version ] && [ \"$2\" = --json ]; then\n  \
             '{REAL_BNT}' version --json | sed 's/\"schema\":\"[0-9.]*\"/\"schema\":\"{up}.0\"/'\n  exit $?\nfi\n\
             exec '{REAL_BNT}' \"$@\"\n"
        ),
    )
    .unwrap();
    common::make_executable(&p);
    p
}

/// On top of an installed h1, put job A (approved) and the jobs of `others` (name, state) in the ledger, and install h2,
/// a version whose major goes up, with --approved <A's approval> --job A. (h1, h2, the snapshot and the calls of the fake
/// claude before, the result)
fn major_install(
    others: &[(&str, &str)],
) -> (Sandbox, String, String, (Snapshot, Vec<String>), Output) {
    let sb = Sandbox::new();
    let h1 = sb.commit();
    sb.ok(gate_install(&sb, &h1, &["--first-install"]));
    seed_job(&sb, GATE_A);
    let db = sb.state().join(DB_FILE);
    for (name, state) in others {
        seed_job(&sb, name);
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute(
            "UPDATE jobs SET state=?1 WHERE name=?2",
            rusqlite::params![state, name],
        )
        .unwrap();
    }
    let id = sb.grant_install(&db, GATE_A);
    let h2 = sb.commit();
    let bin = major_up_bin(&sb);
    let before = (sb.snapshot(), claude_calls(&sb));
    let out = sb
        .bare_cmd("/bin/sh")
        .env("LANG", "ja_JP.UTF-8")
        .env("LC_ALL", "ja_JP.UTF-8")
        .arg(sb.repo().join("scripts/install.sh"))
        .arg(&h2)
        .arg("--bin")
        .arg(sb.placed(&bin))
        .args(["--approved", &id.to_string(), "--job", GATE_A])
        .output()
        .unwrap();
    (sb, h1, h2, before, out)
}

/// A version that raises the ledger major does not switch while jobs other than --job are not done: ng-major, exit 6
#[test]
fn major_up_is_refused_while_other_jobs_are_open() {
    let (sb, h1, h2, (snap, calls), out) =
        major_install(&[(GATE_B, "held"), ("20261119-gate-done", "done")]);
    let (code, err) = code_and_err(&out);
    assert_eq!(code, Some(6), "{err}");
    assert!(err.contains(GATE_B), "{err}");
    assert!(!err.contains("20261119-gate-done"), "{err}");
    assert_eq!(sb.current(), h1);
    // nothing switched (the symlink, the guides, hooks.json, bnt-rollback) and the agent's plugins were not touched
    assert_eq!(sb.snapshot(), snap);
    assert_eq!(claude_calls(&sb), calls);
    let last = sb.history().last().unwrap().clone();
    assert_eq!(
        (last.ver.as_str(), last.result.as_str()),
        (h2.as_str(), "ng-major")
    );
}

/// When only the --job job is left (the others are done), it passes even though the major goes up
#[test]
fn major_up_passes_when_only_the_job_is_open() {
    let (sb, _h1, h2, _before, out) = major_install(&[("20261119-gate-done", "done")]);
    sb.ok(out);
    assert_eq!(sb.current(), h2);
    assert_eq!(sb.history().last().unwrap().result, "ok");
}

/// The node of sdk-host is the node on PATH even without mise on PATH (npm is next to it). node-path gets its absolute
/// path, and npm installs with no lockfile and without leaving out the peer dependency
#[test]
fn sdk_host_node_falls_back_to_path_without_mise() {
    let sb = Sandbox::new();
    let host = sb.repo().join("sdk-host");
    for d in ["bin", "src", "launcher"] {
        fs::create_dir_all(host.join(d)).unwrap();
    }
    fs::write(host.join("package.json"), "{}\n").unwrap();
    fs::write(host.join("src/x.ts"), "").unwrap();
    fs::write(host.join("launcher/x"), "").unwrap();
    // With no arguments it prints its usage and exits 2 (the same ending as the real entry)
    let entry = host.join("bin/bnt-sdk-host");
    fs::write(
        &entry,
        "#!/bin/sh\necho 'Usage: bnt-sdk-host --term'\nexit 2\n",
    )
    .unwrap();
    common::make_executable(&entry);
    sb.ok(sb.git(&["add", "-A"]));
    sb.ok(sb.git(&["commit", "-q", "-m", "sdk"]));
    let sha = sb.head_short();
    // A fake node (does nothing) and npm (writes its arguments, one per line). Both exit 0. PATH is the fakes and
    // /usr/bin, /bin only (no mise)
    let nodes = sb.root.join("path-nodes");
    fs::create_dir_all(&nodes).unwrap();
    let npm_args = sb.root.join("npm.args");
    fs::write(nodes.join("node"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::write(
        nodes.join("npm"),
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >'{}'\nexit 0\n",
            npm_args.display()
        ),
    )
    .unwrap();
    for f in ["node", "npm"] {
        common::make_executable(&nodes.join(f));
    }
    let out = sb
        .cmd("/bin/sh")
        .env_remove(env_var("NODE_BIN"))
        .env("PATH", format!("{}:/usr/bin:/bin", nodes.display()))
        .arg(sb.repo().join("scripts/install.sh"))
        .arg(&sha)
        .args(["--bin", REAL_BNT])
        .output()
        .unwrap();
    sb.ok(out);
    let got = fs::read_to_string(sb.rel().join(&sha).join("sdk-host/node-path")).unwrap();
    assert_eq!(got.trim(), nodes.join("node").display().to_string());
    // npm installs without a lockfile, and does not leave out the peer dependency (the Agent SDK)
    let args = fs::read_to_string(&npm_args).unwrap();
    assert_eq!(
        args.lines().collect::<Vec<_>>(),
        [
            "install",
            "--omit=dev",
            "--omit=optional",
            "--ignore-scripts",
            "--no-package-lock",
            "--no-audit",
            "--no-fund"
        ]
    );
}

/// The install.sh of a release (scripts/release-render of the template scripts/release-install.sh) next to a fake dist
/// installer: the installer marks that it ran and puts a fake bnt in BANTO_CLI_UNMANAGED_INSTALL that records its
/// arguments, one per line. Both marks are in the throwaway HOME.
struct OneLine {
    b: install::InstallRoot,
}

impl OneLine {
    const INSTALLER_RAN: &str = "installer-ran";
    const BNT_ARGS: &str = "bnt-args";

    fn new() -> OneLine {
        let b = install::InstallRoot::new("one-line");
        fs::create_dir_all(b.home()).unwrap();
        let dist = b.root.join("dist");
        fs::create_dir_all(&dist).unwrap();
        fs::write(
            dist.join("banto-cli-installer.sh"),
            format!(
                "#!/bin/sh\n: >\"$HOME/{ran}\"\nmkdir -p \"$BANTO_CLI_UNMANAGED_INSTALL\"\n\
                 printf '#!/bin/sh\\nprintf \"%%s\\\\n\" \"$@\" >\"$HOME/{args}\"\\n' >\"$BANTO_CLI_UNMANAGED_INSTALL/{BIN}\"\n\
                 chmod 755 \"$BANTO_CLI_UNMANAGED_INSTALL/{BIN}\"\n",
                ran = Self::INSTALLER_RAN,
                args = Self::BNT_ARGS,
            ),
        )
        .unwrap();
        let out = Command::new("/bin/sh")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .arg(src_dir().join("scripts/release-render"))
            .arg(&dist)
            .arg("v9.9.9")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        OneLine { b }
    }

    fn dist(&self) -> PathBuf {
        self.b.root.join("dist")
    }

    /// The rendered install.sh on the stdin of sh, as `curl ... | sh`, with the download base at the dist folder
    fn run(&self) -> Output {
        Command::new("/bin/sh")
            .env_clear()
            .env("HOME", self.b.home())
            .env("PATH", "/usr/bin:/bin")
            .env("TMPDIR", self.b.root.join("tmp"))
            .env(
                env_var("INSTALL_BASE"),
                format!("file://{}", self.dist().display()),
            )
            .stdin(fs::File::open(self.dist().join("install.sh")).unwrap())
            .output()
            .unwrap()
    }

    fn installer_ran(&self) -> bool {
        self.b.home().join(Self::INSTALLER_RAN).exists()
    }

    fn bnt_args(&self) -> Option<String> {
        fs::read_to_string(self.b.home().join(Self::BNT_ARGS)).ok()
    }
}

/// An installer whose bytes differ from the sha256 in install.sh is not run
#[test]
fn one_line_install_refuses_an_installer_with_another_sha256() {
    let o = OneLine::new();
    let installer = o.dist().join("banto-cli-installer.sh");
    let mut bytes = fs::read(&installer).unwrap();
    bytes.extend_from_slice(b"# changed\n");
    fs::write(&installer, bytes).unwrap();
    let out = o.run();
    assert!(!out.status.success());
    assert!(!o.installer_ran());
    assert_eq!(o.bnt_args(), None);
}

/// A HOME with a ledger and no approval variables stops with exit 2 before bnt runs
#[test]
fn one_line_install_with_a_ledger_needs_the_approval() {
    let o = OneLine::new();
    let state = o.b.state();
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join(DB_FILE), "").unwrap();
    let out = o.run();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(o.bnt_args(), None);
}

/// An empty HOME is a first install
#[test]
fn one_line_install_in_an_empty_home_is_a_first_install() {
    let o = OneLine::new();
    let out = o.run();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        o.bnt_args().as_deref(),
        Some("self\ninstall\n--first-install\n")
    );
}
