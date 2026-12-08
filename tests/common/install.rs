//! The throwaway root of the install tests (tests/release.rs and tests/self_install.rs include this file with #[path],
//! so other test binaries do not build it): the throwaway HOME (home/, made by each test file), tmp/, the fake claude
//! that records the plugin commands, and a fake node (prints the usage of the SDK host and exits 2, as the real host does
//! with no arguments) with an npm that does nothing (no network). The root is removed on drop.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use banto_cli::agent::claude::{PLUGIN_DIR_REL, PLUGIN_HOOKS_JSON};
use banto_cli::names::{
    BIN, BIN_LINK_REL, DOCS_DIR_REL, RELEASES_REL, ROLLBACK_REL, STATE_ROOT_REL, env_var,
};

use crate::common;

pub struct InstallRoot {
    pub root: PathBuf,
}

impl Drop for InstallRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl InstallRoot {
    /// A new root `<test_tmp>/bnt-<name>-test-<pid>-<n>` with tmp/ and the fakes (home/ is not made)
    pub fn new(name: &str) -> InstallRoot {
        static N: AtomicUsize = AtomicUsize::new(0);
        let root = common::test_tmp().join(format!(
            "bnt-{name}-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&root);
        let nodes = root.join("nodes");
        fs::create_dir_all(root.join("tmp")).unwrap();
        fs::create_dir_all(&nodes).unwrap();
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/common/fake-claude-plugin.sh"),
            root.join("claude"),
        )
        .unwrap();
        fs::write(
            nodes.join("node"),
            "#!/bin/sh\necho 'Usage: bnt-sdk-host --term <name>' >&2\nexit 2\n",
        )
        .unwrap();
        fs::write(nodes.join("npm"), "#!/bin/sh\nexit 0\n").unwrap();
        for p in [root.join("claude"), nodes.join("node"), nodes.join("npm")] {
            common::make_executable(&p);
        }
        InstallRoot { root }
    }

    pub fn home(&self) -> PathBuf {
        self.root.join("home")
    }
    pub fn rel(&self) -> PathBuf {
        self.home().join(RELEASES_REL)
    }
    pub fn link(&self) -> PathBuf {
        self.home().join(BIN_LINK_REL)
    }
    pub fn state(&self) -> PathBuf {
        self.home().join(STATE_ROOT_REL)
    }
    pub fn docs(&self) -> PathBuf {
        self.home().join(DOCS_DIR_REL)
    }

    /// `prog` with only HOME, PATH (`path`), TMPDIR and the fakes: the claude, a codex that does not exist (the install
    /// must not reach a real codex on PATH) and the node
    pub fn cmd_with_path(&self, prog: &str, path: &str) -> Command {
        let mut c = Command::new(prog);
        c.env_clear()
            .env("HOME", self.home())
            .env("PATH", path)
            .env("TMPDIR", self.root.join("tmp"))
            .env(env_var("CLAUDE_BIN"), self.root.join("claude"))
            .env(env_var("CODEX_BIN"), self.root.join("no-codex"))
            .env(env_var("NODE_BIN"), self.root.join("nodes/node"));
        c
    }

    /// The version the symlink points to (it must be `<releases>/<version>/bnt`)
    pub fn current(&self) -> String {
        let target = fs::read_link(self.link()).unwrap();
        assert_eq!(target.file_name().unwrap(), BIN, "{target:?}");
        let dir = target.parent().unwrap();
        assert_eq!(dir.parent().unwrap(), self.rel(), "{target:?}");
        dir.file_name().unwrap().to_str().unwrap().to_string()
    }

    /// The lines of history that are not the header, split at tabs
    pub fn history_rows(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.rel().join("history"))
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.split('\t').map(str::to_string).collect())
            .collect()
    }

    /// What a switch can change, as it is now: the symlink target, the guides, the plugin hooks.json, bnt-rollback and
    /// `extra`
    pub fn snapshot_with(&self, extra: &[PathBuf]) -> Vec<(String, Vec<u8>)> {
        let mut v = vec![(
            "link".to_string(),
            fs::read_link(self.link())
                .map(|p| p.display().to_string().into_bytes())
                .unwrap_or_default(),
        )];
        let mut files: Vec<PathBuf> = common::doc_files()
            .into_iter()
            .map(|f| self.docs().join(f))
            .collect();
        files.push(self.home().join(PLUGIN_DIR_REL).join(PLUGIN_HOOKS_JSON));
        files.push(self.home().join(ROLLBACK_REL));
        files.extend(extra.iter().cloned());
        for f in files {
            v.push((f.display().to_string(), fs::read(&f).unwrap_or_default()));
        }
        v
    }

    /// The arguments the fake claude got so far (one line per call)
    pub fn claude_calls(&self) -> String {
        fs::read_to_string(self.root.join("claude-calls.log")).unwrap_or_default()
    }
}

/// Adds the banto's answer with `approve` to job `job` in ledger `db` and returns its ID
pub fn add_answer(db: &Path, job: &str, approve: Option<&str>) -> i64 {
    let c = rusqlite::Connection::open(db).unwrap();
    c.execute(
        "INSERT INTO messages(job, kind, sender, recipient, body, approve, created_at)
         VALUES (?1, 'answer', 'banto', 'lead', 'go ahead', ?2, 0)",
        rusqlite::params![job, approve],
    )
    .unwrap();
    c.last_insert_rowid()
}
