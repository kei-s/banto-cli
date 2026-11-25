//! `bnt self install`: the install of a release (the running bnt) into a throwaway HOME, the approval gate on the
//! ledger copy, the major gate, the lock, the smoke test, pruning and bnt-rollback after it.
//! Children start from Command::env_clear() and get only HOME, PATH, TMPDIR and the fakes (claude, node and npm).

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use banto_cli::agent::claude::{PLUGIN_DIR_REL, PLUGIN_HOOKS_JSON, SETTINGS_JSON_REL};
use banto_cli::agent::{AgentKind, profile};
use banto_cli::bundle;
use banto_cli::names::{
    BANTO_DOC, BIN, BIN_LINK_REL, DB_FILE, DOCS_DIR_REL, OLD_PLACE_REL, RELEASES_REL, ROLLBACK_REL,
    SDK_HOST_REL, STATE_ROOT_REL, env_var,
};

const REAL_BNT: &str = env!("CARGO_BIN_EXE_bnt");
const JOB_A: &str = "20261125-update-a";
const JOB_B: &str = "20261125-update-b";
/// The name of the version that is current before the install (a wrapper of the real bnt)
const OLD: &str = "0ld0001";

fn src_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The version name of the real bnt (the git of version --json)
fn git_of_bnt() -> String {
    let o = Command::new(REAL_BNT)
        .env_clear()
        .args(["version", "--json"])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    v["git"].as_str().unwrap().to_string()
}

/// The throwaway root (removed on drop): home/, tmp/, the fake claude and a fake node with its npm
struct Sandbox {
    root: PathBuf,
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Sandbox {
    fn new() -> Sandbox {
        static N: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "bnt-self-install-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&root);
        for d in ["home", "tmp", "nodes"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        fs::copy(
            src_dir().join("tests/common/fake-claude-plugin.sh"),
            root.join("claude"),
        )
        .unwrap();
        // node prints the usage of the host and exits 2, as the real host does with no arguments; npm does nothing
        let nodes = root.join("nodes");
        fs::write(
            nodes.join("node"),
            "#!/bin/sh\necho 'Usage: bnt-sdk-host --term <name>' >&2\nexit 2\n",
        )
        .unwrap();
        fs::write(nodes.join("npm"), "#!/bin/sh\nexit 0\n").unwrap();
        for p in [root.join("claude"), nodes.join("node"), nodes.join("npm")] {
            common::make_executable(&p);
        }
        Sandbox { root }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }
    fn rel(&self) -> PathBuf {
        self.home().join(RELEASES_REL)
    }
    fn link(&self) -> PathBuf {
        self.home().join(BIN_LINK_REL)
    }
    fn db(&self) -> PathBuf {
        self.home().join(STATE_ROOT_REL).join(DB_FILE)
    }

    fn cmd(&self, prog: &str) -> Command {
        let mut c = Command::new(prog);
        c.env_clear()
            .env("HOME", self.home())
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("TMPDIR", self.root.join("tmp"))
            .env(env_var("CLAUDE_BIN"), self.root.join("claude"))
            .env(env_var("CODEX_BIN"), self.root.join("no-codex"))
            .env(env_var("NODE_BIN"), self.root.join("nodes/node"));
        c
    }

    /// bnt self install with the arguments
    fn install(&self, args: &[&str]) -> Output {
        self.install_env(args, &[])
    }

    fn install_env(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        let mut c = self.cmd(REAL_BNT);
        c.args(["self", "install"]).args(args);
        for (k, v) in envs {
            c.env(k, v);
        }
        c.output().unwrap()
    }

    fn rollback(&self, args: &[&str]) -> Output {
        self.cmd("/bin/sh")
            .arg(self.home().join(ROLLBACK_REL))
            .args(args)
            .output()
            .unwrap()
    }

    /// The version the symlink points to
    fn current(&self) -> String {
        let t = fs::read_link(self.link()).unwrap();
        assert_eq!(t.file_name().unwrap(), BIN, "{t:?}");
        assert_eq!(t.parent().unwrap().parent().unwrap(), self.rel(), "{t:?}");
        t.parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string()
    }

    /// The lines of history that are not the header, split at tabs
    fn history(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.rel().join("history"))
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.split('\t').map(str::to_string).collect())
            .collect()
    }

    /// (version, result, job) of the last history line
    fn last(&self) -> (String, String, String) {
        let l = self.history().pop().unwrap();
        (
            l[2].clone(),
            l[4].clone(),
            l.get(7).cloned().unwrap_or_default(),
        )
    }

    /// What a switch changes: the symlink target, the guides, the plugin hooks.json and bnt-rollback
    fn snapshot(&self) -> Vec<Vec<u8>> {
        let mut v = vec![
            fs::read_link(self.link())
                .map(|p| p.display().to_string().into_bytes())
                .unwrap_or_default(),
        ];
        let mut files: Vec<PathBuf> = common::doc_files()
            .into_iter()
            .map(|f| self.home().join(DOCS_DIR_REL).join(f))
            .collect();
        files.push(self.home().join(PLUGIN_DIR_REL).join(PLUGIN_HOOKS_JSON));
        files.push(self.home().join(ROLLBACK_REL));
        for f in files {
            v.push(fs::read(f).unwrap_or_default());
        }
        v
    }

    /// A refused install did not run the agent (the fake claude logs every call): nothing touched its plugins
    fn no_agent_calls(&self, what: &str) {
        let log = self.root.join("claude-calls.log");
        assert!(
            !log.exists(),
            "{what}: claude was called: {}",
            fs::read_to_string(&log).unwrap_or_default()
        );
    }

    /// A version `name` in releases laid out as an install leaves it (a sh that runs the real bnt, the guides with a
    /// mark, the plugin), the symlink at it and one history line, as if it had been installed before
    fn seed_version(&self, name: &str) {
        let dir = self.rel().join(name);
        fs::create_dir_all(dir.join("docs")).unwrap();
        fs::write(
            dir.join(BIN),
            format!("#!/bin/sh\nexec '{REAL_BNT}' \"$@\"\n"),
        )
        .unwrap();
        common::make_executable(&dir.join(BIN));
        let docs = self.home().join(DOCS_DIR_REL);
        fs::create_dir_all(&docs).unwrap();
        for f in common::doc_files() {
            let t = format!("{name} {f}\n");
            fs::write(dir.join("docs").join(f), &t).unwrap();
            fs::write(docs.join(f), &t).unwrap();
        }
        // a mark of the version, so that the hooks.json differs from the built-in one and a swap shows in snapshot()
        let mut hooks: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(src_dir().join("share/plugin").join(PLUGIN_HOOKS_JSON))
                .unwrap()
                .replace("@HOME@", &self.home().display().to_string()),
        )
        .unwrap();
        hooks["x-test-version"] = serde_json::Value::String(name.to_string());
        let hooks = serde_json::to_string_pretty(&hooks).unwrap();
        for p in [dir.join("plugin"), self.home().join(PLUGIN_DIR_REL)] {
            let _ = fs::remove_dir_all(&p);
            common::copy_tree(&src_dir().join("share/plugin"), &p);
            fs::write(p.join(PLUGIN_HOOKS_JSON), &hooks).unwrap();
        }
        fs::create_dir_all(self.link().parent().unwrap()).unwrap();
        let _ = fs::remove_file(self.link());
        std::os::unix::fs::symlink(dir.join(BIN), self.link()).unwrap();
        let h = self.rel().join("history");
        let mut t = fs::read_to_string(&h)
            .unwrap_or_else(|_| "# time\tkind\tversion\tprevious\tresult\tSHA\tnote\tjob\n".into());
        t.push_str(&format!(
            "2026-11-01T00:00:00+0900\tinstall\t{name}\t-\tok\t-\tseeded\t-\n"
        ));
        fs::write(h, t).unwrap();
    }

    /// bnt's place before the move (~/.claude/banto) as an install of version `name` from before it left it: the
    /// binary links, bnt-rollback, the guides, the plugin (its hooks at the old place) and the sdk-host entry, with the
    /// plugin installed from the old root in the fake claude. The version in releases has the same plugin, as it saved
    /// it then
    fn seed_old_place(&self, name: &str) {
        self.seed_version(name);
        let old = self.home().join(OLD_PLACE_REL);
        let dir = self.rel().join(name);
        let hooks = fs::read_to_string(src_dir().join("share/plugin").join(PLUGIN_HOOKS_JSON))
            .unwrap()
            .replace(
                "@HOME@/.local/share/banto/",
                &format!("{}/.claude/banto/", self.home().display()),
            );
        fs::create_dir_all(&old).unwrap();
        for p in [dir.join("plugin"), old.join("plugin")] {
            let _ = fs::remove_dir_all(&p);
            common::copy_tree(&src_dir().join("share/plugin"), &p);
            fs::write(p.join(PLUGIN_HOOKS_JSON), &hooks).unwrap();
        }
        fs::create_dir_all(old.join("bin")).unwrap();
        std::os::unix::fs::symlink(dir.join(BIN), old.join("bin").join(BIN)).unwrap();
        std::os::unix::fs::symlink(dir.join(BIN), old.join("bin/bnt-stats")).unwrap();
        fs::write(old.join("bin/bnt-rollback"), "#!/bin/sh\nexit 1\n").unwrap();
        for f in common::doc_files() {
            fs::copy(dir.join("docs").join(f), old.join(f)).unwrap();
        }
        fs::create_dir_all(old.join("sdk-host/bin")).unwrap();
        fs::write(old.join("sdk-host/bin/bnt-sdk-host"), "#!/bin/sh\nexit 1\n").unwrap();
        // the version in the new place is not there yet: only the old place has its parts
        let _ = fs::remove_file(self.link());
        for f in common::doc_files() {
            let _ = fs::remove_file(self.home().join(DOCS_DIR_REL).join(f));
        }
        let _ = fs::remove_dir_all(self.home().join(PLUGIN_DIR_REL));
        fs::write(self.root.join("claude-plugin-installed"), "banto@banto\n").unwrap();
        fs::write(
            self.root.join("claude-marketplace"),
            format!("{}\n", old.join("plugin").display()),
        )
        .unwrap();
    }

    /// The paths under `dir` (files and symlinks), relative to it, sorted; empty when it is missing
    fn tree(dir: &Path) -> Vec<String> {
        fn walk(d: &Path, rel: &str, out: &mut Vec<String>) {
            let Ok(rd) = fs::read_dir(d) else { return };
            for e in rd.flatten() {
                let n = e.file_name().into_string().unwrap();
                let r = if rel.is_empty() {
                    n.clone()
                } else {
                    format!("{rel}/{n}")
                };
                if e.file_type().unwrap().is_dir() {
                    walk(&e.path(), &r, out);
                } else {
                    out.push(r);
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, "", &mut out);
        out.sort();
        out
    }

    /// The calls of the fake claude so far
    fn claude_calls(&self) -> String {
        fs::read_to_string(self.root.join("claude-calls.log")).unwrap_or_default()
    }

    /// Adds a job with the real bnt in the default root of the throwaway HOME (makes the ledger)
    fn seed_job(&self, name: &str) {
        let o = Command::new(REAL_BNT)
            .env_clear()
            .env("HOME", self.home())
            .env(env_var("DEV"), "1")
            .env(env_var("CONFIG"), "none")
            .args(["dev", "seed-job", name])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    /// Adds an answer of the banto to job `job` with `approve` and returns its ID
    fn answer(&self, job: &str, approve: Option<&str>) -> i64 {
        let c = rusqlite::Connection::open(self.db()).unwrap();
        c.execute(
            "INSERT INTO messages(job, kind, sender, recipient, body, approve, created_at)
             VALUES (?1, 'answer', 'banto', 'lead', 'go ahead', ?2, 0)",
            rusqlite::params![job, approve],
        )
        .unwrap();
        c.last_insert_rowid()
    }

    fn sql(&self, q: &str) {
        rusqlite::Connection::open(self.db())
            .unwrap()
            .execute_batch(q)
            .unwrap();
    }
}

fn ok(o: &Output) -> String {
    assert!(
        o.status.success(),
        "status {:?}\nstdout: {}\nstderr: {}",
        o.status,
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn code_err(o: &Output) -> (Option<i32>, String) {
    (
        o.status.code(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

/// The content and mtime of the real ledger files (banto.db and -wal)
fn ledger_state(sb: &Sandbox) -> Vec<Option<(Vec<u8>, SystemTime)>> {
    [sb.db(), PathBuf::from(format!("{}-wal", sb.db().display()))]
        .iter()
        .map(|p| {
            fs::metadata(p)
                .ok()
                .map(|m| (fs::read(p).unwrap(), m.modified().unwrap()))
        })
        .collect()
}

/// A first install into an empty HOME places the version under releases/<git>, the symlink, the guides and plugin of
/// the tree (@HOME@ replaced), bnt-rollback, the sdk-host with its entry and node-path, and one history line. It
/// removes the retired source install script that earlier versions placed next to bnt-rollback
#[test]
fn first_install_places_the_release() {
    let sb = Sandbox::new();
    let retired = sb.link().with_file_name(format!("{BIN}-install"));
    fs::create_dir_all(retired.parent().unwrap()).unwrap();
    fs::write(&retired, "#!/bin/sh\nexit 0\n").unwrap();
    let out = ok(&sb.install(&["--first-install"]));
    let v = git_of_bnt();
    assert_eq!(sb.current(), v);
    for f in common::doc_files() {
        assert_eq!(
            fs::read(sb.home().join(DOCS_DIR_REL).join(f)).unwrap(),
            fs::read(src_dir().join("share/docs").join(f)).unwrap(),
            "{f}"
        );
    }
    let hooks = fs::read_to_string(sb.home().join(PLUGIN_DIR_REL).join(PLUGIN_HOOKS_JSON)).unwrap();
    assert_eq!(
        hooks,
        fs::read_to_string(src_dir().join("share/plugin").join(PLUGIN_HOOKS_JSON))
            .unwrap()
            .replace("@HOME@", &sb.home().display().to_string())
    );
    assert_eq!(
        fs::read(sb.home().join(ROLLBACK_REL)).unwrap(),
        fs::read(src_dir().join("scripts/bnt-rollback")).unwrap()
    );
    assert_eq!(
        fs::read(sb.home().join(SDK_HOST_REL)).unwrap(),
        fs::read(src_dir().join("sdk-host/launcher/bnt-sdk-host")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(sb.rel().join(&v).join("sdk-host/node-path"))
            .unwrap()
            .trim(),
        sb.root.join("nodes/node").display().to_string()
    );
    assert!(sb.rel().join(&v).join("bnt-stats").is_file());
    assert!(!retired.exists());
    assert_eq!(sb.last(), (v.clone(), "ok".into(), "-".into()));
    // the post-install checks ran the installed version
    assert!(
        out.contains(&format!("== check: {} doctor\n", sb.link().display())),
        "{out}"
    );
    // no ledger was made in the real root
    assert!(!sb.db().exists());
}

/// Arguments: no approval, half of one, or --first-install with one is exit 2 and writes nothing. --help is exit 0
#[test]
fn approval_arguments_are_checked_first() {
    let sb = Sandbox::new();
    for args in [
        &[][..],
        &["--approved", "1"][..],
        &["--job", JOB_A][..],
        &["--approved", "x", "--job", JOB_A][..],
        &["--approved", "01", "--job", JOB_A][..],
        &["--first-install", "--approved", "1", "--job", JOB_A][..],
    ] {
        let (code, err) = code_err(&sb.install(args));
        assert_eq!(code, Some(2), "{args:?}: {err}");
        assert!(!sb.rel().join("history").exists(), "{args:?}");
    }
    let o = sb.install(&["--help"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(!sb.rel().exists());
}

/// With a ledger, the update needs the --approve install answer of the job (not withdrawn, not older than the job's
/// merge approval). Every other answer, or --first-install, is ng-approval with no switch and the real ledger
/// untouched; the right one switches and history gets the job
#[test]
fn update_needs_the_install_answer_of_the_job() {
    let sb = Sandbox::new();
    sb.seed_version(OLD);
    sb.seed_job(JOB_A);
    sb.seed_job(JOB_B);
    // the install answer before the merge approval goes first: each refusal below has only one reason
    let early = sb.answer(JOB_A, Some("install"));
    let merge_only = sb.answer(JOB_A, Some("merge"));
    let text = sb.answer(JOB_A, None);
    let other = sb.answer(JOB_B, Some("install"));
    let withdrawn = sb.answer(JOB_A, Some("install"));
    sb.sql(&format!(
        "UPDATE messages SET superseded=1 WHERE id={withdrawn}"
    ));
    let question = {
        let c = rusqlite::Connection::open(sb.db()).unwrap();
        c.execute(
            "INSERT INTO messages(job, kind, sender, recipient, body, approve, created_at)
             VALUES (?1, 'question', 'lead', 'banto', 'may I?', 'install', 0)",
            [JOB_A],
        )
        .unwrap();
        c.last_insert_rowid()
    };
    let before = ledger_state(&sb);
    let snap = sb.snapshot();
    for (id, job) in [
        (9999, JOB_A),
        (question, JOB_A),
        (text, JOB_A),
        (merge_only, JOB_A),
        (other, JOB_A),
        (withdrawn, JOB_A),
        (early, JOB_A),
    ] {
        let o = sb.install(&["--approved", &id.to_string(), "--job", job]);
        let (code, err) = code_err(&o);
        assert_eq!(code, Some(1), "{id}: {err}");
        assert_eq!(sb.snapshot(), snap, "{id}: switched");
        sb.no_agent_calls(&id.to_string());
        assert_eq!(sb.last().1, "ng-approval", "{id}");
        assert!(ledger_state(&sb) == before, "{id}: the real ledger changed");
    }
    let (code, _) = code_err(&sb.install(&["--first-install"]));
    assert_eq!(code, Some(1));
    assert_eq!(sb.snapshot(), snap);
    sb.no_agent_calls("--first-install with a ledger");
    assert_eq!(sb.last().1, "ng-approval");

    // made after the refusals, so that its merge does not make the answers above older than a merge approval
    let good = sb.answer(JOB_A, Some("merge,install"));
    let before = ledger_state(&sb);
    ok(&sb.install(&["--approved", &good.to_string(), "--job", JOB_A]));
    let v = git_of_bnt();
    assert_eq!(sb.current(), v);
    assert_eq!(sb.last(), (v, "ok".into(), JOB_A.into()));
    assert!(
        ledger_state(&sb) == before,
        "the install changed the real ledger"
    );
}

/// The post-install doctor runs on a ledger copy; a banto conversation that ran in the real root's banto home is not
/// warned about. The install writes that home.
#[test]
fn post_install_doctor_takes_the_real_banto_home_for_the_ledger_copy() {
    let sb = Sandbox::new();
    sb.seed_job(JOB_A);
    let good = sb.answer(JOB_A, Some("merge,install"));
    let home = sb.home().join(STATE_ROOT_REL).join("banto/home");
    sb.sql(&format!(
        "INSERT INTO convs(session_id, term, role, surface, epoch, cwd, state_at)
         VALUES ('s1', 't1', 'banto', 'sdk', 1, '{}', 1)",
        home.display()
    ));
    let out = ok(&sb.install(&["--approved", &good.to_string(), "--job", JOB_A]));
    assert!(home.join("CLAUDE.md").is_file(), "{out}");
    let warned: Vec<&str> = out
        .lines()
        .filter(|l| l.starts_with("Warning:") && l.contains(&home.display().to_string()))
        .collect();
    assert!(warned.is_empty(), "{out}");
}

/// Without a ledger, an approval answer cannot be checked: ng-approval and no switch
#[test]
fn answer_without_ledger_is_refused() {
    let sb = Sandbox::new();
    sb.seed_version(OLD);
    let snap = sb.snapshot();
    let (code, _) = code_err(&sb.install(&["--approved", "1", "--job", JOB_A]));
    assert_eq!(code, Some(1));
    assert_eq!(sb.snapshot(), snap);
    sb.no_agent_calls("no ledger");
    assert_eq!(sb.last().1, "ng-approval");
}

/// A failing smoke test (here the slot through the login shell) switches nothing and writes ng-smoke
#[test]
fn smoke_failure_switches_nothing() {
    let sb = Sandbox::new();
    sb.seed_version(OLD);
    let zsh = sb.root.join("nodes/zsh");
    fs::write(&zsh, "#!/bin/sh\nexit 1\n").unwrap();
    common::make_executable(&zsh);
    let snap = sb.snapshot();
    let o = sb.install_env(&["--first-install"], &[("SHELL", zsh.to_str().unwrap())]);
    let (code, err) = code_err(&o);
    assert_eq!(code, Some(1), "{err}");
    assert_eq!(sb.snapshot(), snap);
    sb.no_agent_calls("smoke");
    assert_eq!(sb.last().1, "ng-smoke");
    assert!(!sb.rel().join(git_of_bnt()).exists());
}

/// Another install holding the lock: it waits, then gives up with exit 14, writing nothing and leaving that lock
#[test]
fn lock_held_by_another_install_is_exit_14() {
    let sb = Sandbox::new();
    let lock = sb.rel().join(".install.lock");
    fs::create_dir_all(&lock).unwrap();
    fs::write(lock.join("pid"), "1\n").unwrap();
    let o = sb.install_env(
        &["--first-install"],
        &[
            (&env_var("INSTALL_LOCK_WAIT_MS"), "50"),
            (&env_var("INSTALL_LOCK_POLL_MS"), "10"),
        ],
    );
    assert_eq!(o.status.code(), Some(14), "{}", code_err(&o).1);
    assert!(lock.join("pid").is_file());
    assert!(!sb.link().exists());
    assert!(!sb.rel().join("history").exists());
}

/// A current version newer than this one is not overwritten (exit 3, nothing written); --force installs it
#[test]
fn older_version_is_refused_unless_forced() {
    let sb = Sandbox::new();
    sb.seed_version(OLD);
    fs::write(
        sb.rel().join(OLD).join(BIN),
        format!(
            "#!/bin/sh\n[ \"$*\" = 'version --json' ] && {{ echo '{{\"version\":\"999.0.0\"}}'; exit 0; }}\nexec '{REAL_BNT}' \"$@\"\n"
        ),
    )
    .unwrap();
    let hist = sb.history();
    let snap = sb.snapshot();
    let (code, err) = code_err(&sb.install(&["--first-install"]));
    assert_eq!(code, Some(3), "{err}");
    assert_eq!(sb.snapshot(), snap);
    assert_eq!(sb.history(), hist);
    ok(&sb.install(&["--first-install", "--force"]));
    assert_eq!(sb.current(), git_of_bnt());
}

/// The ledger major of this version is higher than the ledger's and another job is not done: exit 6, ng-major, no
/// switch
#[test]
fn major_up_is_refused_while_other_jobs_are_open() {
    let sb = Sandbox::new();
    sb.seed_version(OLD);
    sb.seed_job(JOB_A);
    sb.seed_job(JOB_B);
    let id = sb.answer(JOB_A, Some("install"));
    sb.sql("UPDATE meta SET value='0.1' WHERE key='schema_version'");
    let snap = sb.snapshot();
    let (code, err) = code_err(&sb.install(&["--approved", &id.to_string(), "--job", JOB_A]));
    assert_eq!(code, Some(6), "{err}");
    assert!(err.contains(JOB_B), "{err}");
    assert_eq!(sb.snapshot(), snap);
    sb.no_agent_calls("major");
    assert_eq!(sb.last().1, "ng-major");
}

/// An install over the place from before the move (~/.claude/banto) puts everything in ~/.local/share/banto, removes
/// the old folder, puts the plugin in again from the new root, takes the bnt hooks of the old place out of
/// settings.json, keeps the previous version in history, and ends with the line to restart the running sessions
#[test]
fn install_moves_the_old_place() {
    let sb = Sandbox::new();
    sb.seed_old_place(OLD);
    let settings = sb.home().join(SETTINGS_JSON_REL);
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let old_hook = format!("{}/.claude/banto/bin/bnt hook stop", sb.home().display());
    fs::write(
        &settings,
        format!(
            r#"{{"hooks": {{"Stop": [{{"hooks": [{{"type": "command", "command": "{old_hook}"}}, {{"type": "command", "command": "my-hook"}}]}}]}}}}"#
        ),
    )
    .unwrap();
    let out = ok(&sb.install(&["--first-install"]));
    let v = git_of_bnt();
    assert_eq!(sb.current(), v);
    assert!(!sb.home().join(OLD_PLACE_REL).exists());
    assert_eq!(
        fs::read(sb.home().join(DOCS_DIR_REL).join(BANTO_DOC)).unwrap(),
        fs::read(src_dir().join("share/docs").join(BANTO_DOC)).unwrap()
    );
    // the marketplace was taken out and added again from the new root
    let calls = sb.claude_calls();
    assert!(calls.contains("plugin marketplace remove banto"), "{calls}");
    assert_eq!(
        fs::read_to_string(sb.root.join("claude-marketplace"))
            .unwrap()
            .trim(),
        sb.home().join(PLUGIN_DIR_REL).display().to_string()
    );
    let after = fs::read_to_string(&settings).unwrap();
    assert!(!after.contains(&old_hook), "{after}");
    assert!(after.contains("my-hook"), "{after}");
    let last = sb.history().pop().unwrap();
    assert_eq!((last[2].as_str(), last[3].as_str()), (v.as_str(), OLD));
    assert_eq!(
        out.lines().last(),
        Some(profile(AgentKind::Claude).place_moved_line),
        "{out}"
    );
}

/// The move removes only what bnt made in the old place: a file the user put there stays, the install says so, and
/// doctor of the post-install checks reports NG for the folder (exit 5)
#[test]
fn move_keeps_what_bnt_did_not_make() {
    let sb = Sandbox::new();
    sb.seed_old_place(OLD);
    let old = sb.home().join(OLD_PLACE_REL);
    fs::write(old.join("notes.md"), "mine\n").unwrap();
    fs::write(old.join("bin/my-tool"), "mine\n").unwrap();
    fs::write(old.join("plugin/my-notes.txt"), "mine\n").unwrap();
    let o = sb.install(&["--first-install"]);
    assert_eq!(
        o.status.code(),
        Some(5),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(sb.current(), git_of_bnt());
    assert_eq!(
        Sandbox::tree(&old),
        ["bin/my-tool", "notes.md", "plugin/my-notes.txt"]
    );
    let out = String::from_utf8_lossy(&o.stdout);
    for f in ["notes.md", "plugin/my-notes.txt"] {
        assert!(out.contains(&old.join(f).display().to_string()), "{out}");
    }
}

/// When only the user's files are left in the old place, the next install moves nothing again: no marketplace
/// removal, no move in history and no move line; it still lists the files and doctor still reports NG (exit 5)
#[test]
fn install_with_only_user_files_left_does_not_move_again() {
    let sb = Sandbox::new();
    sb.seed_old_place(OLD);
    let old = sb.home().join(OLD_PLACE_REL);
    fs::write(old.join("notes.md"), "mine\n").unwrap();
    assert_eq!(sb.install(&["--first-install"]).status.code(), Some(5));
    fs::remove_file(sb.root.join("claude-calls.log")).unwrap();
    let o = sb.install(&["--first-install", "--force"]);
    assert_eq!(o.status.code(), Some(5));
    let calls = sb.claude_calls();
    assert!(!calls.contains("marketplace remove"), "{calls}");
    let note = sb.history().pop().unwrap()[6].clone();
    assert!(!note.contains(OLD_PLACE_REL), "{note}");
    let out = String::from_utf8_lossy(&o.stdout);
    assert_ne!(
        out.lines().last(),
        Some(profile(AgentKind::Claude).place_moved_line)
    );
    assert!(
        out.contains(&old.join("notes.md").display().to_string()),
        "{out}"
    );
    assert_eq!(Sandbox::tree(&old), ["notes.md"]);
}

/// After the move, the next install has nothing to move: it does not take the marketplace out again, makes no old
/// folder and does not end with the move line
#[test]
fn second_install_after_the_move_moves_nothing() {
    let sb = Sandbox::new();
    sb.seed_old_place(OLD);
    ok(&sb.install(&["--first-install"]));
    fs::remove_file(sb.root.join("claude-calls.log")).unwrap();
    let out = ok(&sb.install(&["--first-install", "--force"]));
    let calls = sb.claude_calls();
    assert!(!calls.contains("marketplace remove"), "{calls}");
    assert!(!sb.home().join(OLD_PLACE_REL).exists());
    assert_ne!(
        out.lines().last(),
        Some(profile(AgentKind::Claude).place_moved_line)
    );
    assert_eq!(sb.current(), git_of_bnt());
}

/// bnt-rollback refuses a version from before the move (its saved hooks run ~/.claude/banto/bin/bnt, which is gone):
/// exit 1 and nothing switched
#[test]
fn rollback_to_a_version_from_before_the_move_is_refused() {
    let sb = Sandbox::new();
    sb.seed_old_place(OLD);
    ok(&sb.install(&["--first-install"]));
    let before = sb.snapshot();
    let o = sb.rollback(&[OLD]);
    assert_eq!(
        o.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    assert_eq!(sb.snapshot(), before);
    assert_eq!(sb.current(), git_of_bnt());
    assert!(!sb.home().join(OLD_PLACE_REL).exists());
    // with no argument it finds the same version and refuses it too
    assert_eq!(sb.rollback(&[]).status.code(), Some(1));
    assert_eq!(sb.snapshot(), before);
}

/// bnt-rollback (written by the install) goes back to the version before, with its guides
#[test]
fn rollback_goes_back_to_the_seeded_version() {
    let sb = Sandbox::new();
    sb.seed_version(OLD);
    ok(&sb.install(&["--first-install"]));
    assert_eq!(sb.current(), git_of_bnt());
    ok(&sb.rollback(&[]));
    assert_eq!(sb.current(), OLD);
    assert_eq!(
        fs::read_to_string(sb.home().join(DOCS_DIR_REL).join(BANTO_DOC)).unwrap(),
        format!("{OLD} {BANTO_DOC}\n")
    );
}

/// Pruning keeps the 5 newest folders (by mtime), this version and the recent versions of history; older ones go
#[test]
fn prune_keeps_newest_and_history_versions() {
    let sb = Sandbox::new();
    // OLD is in history and the oldest by mtime
    sb.seed_version(OLD);
    let now = SystemTime::now();
    let age = |d: &str, days: u64| {
        fs::File::open(sb.rel().join(d))
            .unwrap()
            .set_modified(now - Duration::from_secs(days * 86_400))
            .unwrap();
    };
    age(OLD, 30);
    for i in 1..=6 {
        let d = format!("v{i}");
        fs::create_dir_all(sb.rel().join(&d)).unwrap();
        age(&d, i);
    }
    ok(&sb.install(&["--first-install"]));
    let mut left: Vec<String> = fs::read_dir(sb.rel())
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    left.sort();
    let mut want = vec![
        OLD.to_string(),
        git_of_bnt(),
        "v1".into(),
        "v2".into(),
        "v3".into(),
        "v4".into(),
    ];
    want.sort();
    assert_eq!(left, want);
}

/// The built-in files are the files of the tree: every guide, the plugin, the sdk-host's package.json, bin/, src/
/// and launcher/, bnt-rollback and the fake hc, with the same executable bit
#[test]
fn bundle_list_matches_the_tree() {
    use std::os::unix::fs::PermissionsExt as _;
    fn walk(root: &Path, rel: &str, out: &mut Vec<String>) {
        let p = root.join(rel);
        if p.is_file() {
            out.push(rel.to_string());
            return;
        }
        for e in fs::read_dir(&p).unwrap() {
            let n = e.unwrap().file_name().into_string().unwrap();
            walk(root, &format!("{rel}/{n}"), out);
        }
    }
    let root = src_dir();
    let mut tree = Vec::new();
    for r in [
        "share/docs",
        "share/plugin",
        "sdk-host/bin",
        "sdk-host/src",
        "sdk-host/launcher",
        "sdk-host/package.json",
        "scripts/bnt-rollback",
        "tests/common/fake-hc.sh",
    ] {
        walk(&root, r, &mut tree);
    }
    tree.sort();
    let mut list: Vec<String> = bundle::files().map(|f| f.path.to_string()).collect();
    list.sort();
    assert_eq!(list, tree);
    for f in bundle::files() {
        let exec = fs::metadata(root.join(f.path))
            .unwrap()
            .permissions()
            .mode()
            & 0o111
            != 0;
        assert_eq!(f.exec, exec, "{}", f.path);
    }
}
