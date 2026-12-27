//! Shared parts of the integration tests. Every command starts from `Command::env_clear()` with a throwaway HOME and
//! state root, and external tools are fakes ([`Tool`]).
//! Each test binary compiles this module and uses a different part of it, so dead code is allowed once for the module.

#![allow(dead_code)]

pub mod fakehost;

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use banto_cli::agent::claude;
use banto_cli::names;

pub const JOB: &str = "20261116-demo-x";
/// The TZ of the `bnt` children. `env_clear` drops TZ, and then macOS falls back to /etc/localtime while CI's ubuntu
/// uses UTC. Expected times are written in this zone; build time strings in a test with [`TEST_TZ_OFFSET_MS`].
pub const TEST_TZ: &str = "Asia/Tokyo";
pub const TEST_TZ_OFFSET_MS: i64 = 9 * 3600 * 1000;
pub const BIND: &str = "bind-lead-0001";
pub const SID: &str = "session-lead-1";
/// The lead's terminal of the job [`JOB`] (short `demox`), as bnt names it.
pub const LEAD_TERM: &str = "bnt-demox";
pub const BANTO_TERM: &str = "term-banto-1";
/// The banto's claude session (`bnt banto register` stores it and the watcher compares it).
pub const BANTO_SID: &str = "session-banto-1";

/// The file names of the guides that ship (the built-in files under `bundle::DOCS_DIR`; an install writes them under
/// `DOCS_DIR_REL`).
pub fn doc_files() -> Vec<&'static str> {
    banto_cli::bundle::files()
        .filter_map(|f| f.path.strip_prefix(banto_cli::bundle::DOCS_DIR))
        .collect()
}

/// A fixed PATH for the terminal tests (the shell that hc run starts), so the developer's PATH does not leak in.
pub const TEST_PATH: &str = "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin";

/// The waits and the shell of the terminal tests: VERIFY and the terminal run `/bin/bash`, the trust prompt is polled
/// fast and given up soon, and PATH is [`TEST_PATH`].
pub fn with_terminal(c: &mut Command) -> &mut Command {
    c.env(names::env_var("SHELL"), "/bin/bash")
        .env(names::env_var("TRUST_POLL_MS"), "50")
        .env(names::env_var("TRUST_WAIT_MS"), "2000")
        .env("PATH", TEST_PATH)
}

/// Whether `a` is followed by `b` somewhere in `args`.
pub fn has_pair(args: &[String], a: &str, b: &str) -> bool {
    args.windows(2).any(|w| w[0] == a && w[1] == b)
}

/// The values of the Herdr labels (space, tab) in the arguments of an `hc run`.
pub fn herdr_labels(a: &[String]) -> (Option<String>, Option<String>) {
    let find = |k: &str| {
        a.windows(2)
            .filter(|w| w[0] == "--label")
            .find_map(|w| w[1].strip_prefix(&format!("{k}=")).map(str::to_string))
    };
    (find(names::HERDR_SPACE_LABEL), find(names::HERDR_TAB_LABEL))
}

/// The folder of git on the PATH of the test run.
pub fn git_dir() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .find(|d| d.join("git").is_file())
        .expect("git is on PATH")
}

/// A PATH with git, /usr/bin and /bin only.
pub fn path_with_git() -> String {
    format!("{}:/usr/bin:/bin", git_dir().display())
}

static SEQ: AtomicU32 = AtomicU32::new(0);

/// The base folder of every throwaway folder of the tests (sandboxes, templates, install roots). It is under the system
/// temp folder, outside the repository, so git run inside a test never finds the outer clone and its refs. One folder per
/// checkout (`bnt-test-<hash of its target dir>`) so templates are reused within a run and parallel checkouts do not
/// share it. It records its owner (the target dir) in [`OWNER_FILE`], and the first use in each test process removes the
/// bases of other checkouts whose owner is gone ([`remove_stale_bases`]). Canonical, so macOS `/var` and `/private/var`
/// paths compare equal.
pub fn test_tmp() -> &'static Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        use std::hash::{Hash, Hasher};
        let owner = env!("CARGO_TARGET_TMPDIR");
        let mut h = std::collections::hash_map::DefaultHasher::new();
        owner.hash(&mut h);
        let tmp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let dir = tmp.join(format!("{}{:016x}", base_prefix(), h.finish()));
        std::fs::create_dir_all(&dir).unwrap();
        // write and rename, so the cleanup of another checkout never reads a half-written owner
        let part = dir.join(format!("{OWNER_FILE}.{}", std::process::id()));
        std::fs::write(&part, owner).unwrap();
        std::fs::rename(&part, dir.join(OWNER_FILE)).unwrap();
        remove_stale_bases(&tmp);
        remove_dead_test_dirs(&dir);
        dir
    })
}

/// Removes the folders in `base` of tests whose process is gone (`bnt-[<name>-]test-<pid>-…`: sandboxes and install
/// roots), with what a killed test or a process it left behind wrote there after the drop. Folders of a live process,
/// and any other entry (templates, the owner record), stay.
pub fn remove_dead_test_dirs(base: &Path) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let pid = name
            .strip_prefix(&format!("{}-", names::BIN))
            .and_then(|n| n.split_once("test-"))
            .and_then(|(_, rest)| rest.split('-').next()?.parse::<i64>().ok());
        let Some(pid) = pid else {
            continue;
        };
        if e.file_type().is_ok_and(|t| t.is_dir()) && !banto_cli::sys::pid_alive(pid) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// The file in a base of [`test_tmp`] that holds the target dir of the checkout that owns the base.
pub const OWNER_FILE: &str = "owner";

/// The start of the name of a base of [`test_tmp`]; 16 hex digits follow.
pub fn base_prefix() -> String {
    format!("{}-test-", names::BIN)
}

/// Removes the folders in `tmp` that are a base of [`test_tmp`] (the name and an [`OWNER_FILE`]) whose owner no longer
/// exists (a removed worktree, a cleaned target dir), with all inside (also what a killed test left). A base whose owner
/// exists, and any other folder, stays.
pub fn remove_stale_bases(tmp: &Path) {
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let is_base = name
            .strip_prefix(&base_prefix())
            .is_some_and(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()));
        if !is_base || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let Ok(owner) = std::fs::read_to_string(e.path().join(OWNER_FILE)) else {
            continue;
        };
        if !Path::new(&owner).exists() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// How long to watch for "does not wake" after the watcher subscribed to hc events. On the first events line the
/// watcher reads the ledger again and, if it wakes, waits the settle time (100 ms in tests) and exits 2; this is long
/// enough for that one round.
pub const QUIET_AFTER_LISTEN_MS: u64 = 600;

/// The external tools that tests replace with fakes. [`Tool::var`] is the one place that names the environment
/// variable through which `bnt` finds each of them.
#[derive(Clone, Copy)]
pub enum Tool {
    Hc,
    Gh,
    Claude,
    Codex,
    HerdrApp,
    SdkHost,
}

impl Tool {
    pub fn var(self) -> String {
        names::env_var(match self {
            Tool::Hc => names::HC_BIN,
            Tool::Gh => "GH_BIN",
            Tool::Claude => "CLAUDE_BIN",
            Tool::Codex => "CODEX_BIN",
            Tool::HerdrApp => "HERDR_APP_BIN",
            Tool::SdkHost => "SDK_HOST_BIN",
        })
    }
}

/// Points a command at a fake tool.
pub fn use_tool(c: &mut Command, tool: Tool, path: impl AsRef<OsStr>) -> &mut Command {
    c.env(tool.var(), path)
}

pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    pub fn ok(&self) -> &Self {
        assert_eq!(
            self.code, 0,
            "stdout:\n{}\nstderr:\n{}",
            self.stdout, self.stderr
        );
        self
    }

    pub fn fails(&self, code: i32) -> &Self {
        assert_eq!(
            self.code, code,
            "stdout:\n{}\nstderr:\n{}",
            self.stdout, self.stderr
        );
        assert!(
            self.stderr.lines().any(|l| l.starts_with(names::FIX_MARK)),
            "no fix line ({}):\n{}",
            names::FIX_MARK,
            self.stderr
        );
        self
    }

    /// The message ID of the posted line, read after the mark [`names::POSTED_MARK`] (not from the wording).
    pub fn message_id(&self) -> i64 {
        let line = self
            .stdout
            .lines()
            .find_map(|l| l.strip_prefix(names::POSTED_MARK))
            .unwrap_or_else(|| panic!("no posted line ({}):\n{}", names::POSTED_MARK, self.stdout));
        line.split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("no ID in: {line}"))
    }
}

const GIT_NAME: &str = "Test";
const GIT_EMAIL: &str = "test@example.invalid";

/// Do not let git guess a name and email (`user.useConfigOnly=true` through the environment; the throwaway HOME has
/// no global config). macOS git guesses from the host name and passes, while CI's ubuntu refuses with `empty ident
/// name`; with this, a test repository without an ident fails locally too. The git that `bnt` starts inherits it.
pub fn no_ident_guess(c: &mut Command) -> &mut Command {
    c.env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "user.useConfigOnly")
        .env("GIT_CONFIG_VALUE_0", "true")
}

/// A VERIFY command that waits for the test's signal file `go` and then runs `then`, so "while it runs" is not made
/// with the length of a `sleep` (a slow next command under load still finds it running). If the test fails without
/// the signal and the throwaway root is removed, the folder of `go` is gone and the wait stops (no VERIFY child is
/// left behind).
pub fn verify_until(go: &Path, then: &str) -> String {
    let dir = go.parent().expect("the signal file has a parent");
    format!(
        "while [ ! -e '{}' ]; do [ -d '{}' ] || exit 1; sleep 0.05; done; {then}",
        go.display(),
        dir.display()
    )
}

/// A git run directly by a test (HOME and PATH only, no system config, no guessed ident).
pub fn git_cmd(home: &Path, path: &str) -> Command {
    let mut c = Command::new("git");
    c.env_clear()
        .env("HOME", home)
        .env("PATH", path)
        .env("GIT_CONFIG_NOSYSTEM", "1");
    no_ident_guess(&mut c);
    c
}

/// Runs `git -C <dir> <args…>`, checks that it passed and returns stdout without surrounding spaces.
pub fn git_in(home: &Path, path: &str, dir: &Path, args: &[&str]) -> String {
    let o = git_cmd(home, path)
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// Makes a test repository with a local name and email: `bnt merge` commits with the repository's ident, so a
/// repository made without one fails.
pub fn init_repo(home: &Path, path: &str, dir: &Path, branch: &str) {
    std::fs::create_dir_all(dir).unwrap();
    git_in(home, path, dir, &["init", "-q", "-b", branch]);
    set_git_ident(home, path, dir);
}

/// Sets a local name and email in a repository (for clones, which do not get them from [`init_repo`]).
pub fn set_git_ident(home: &Path, path: &str, dir: &Path) {
    git_in(home, path, dir, &["config", "user.name", GIT_NAME]);
    git_in(home, path, dir, &["config", "user.email", GIT_EMAIL]);
}

pub struct Sandbox {
    pub dir: PathBuf,
}

/// The file in a Sandbox that gets the pid of every detached child its `bnt` commands start ([`Sandbox::track_children`]).
pub const CHILD_LOG: &str = "children.log";

impl Drop for Sandbox {
    /// Stops the detached children that are still running (a redelivery waiting for its recheck, a reader of held PRs,
    /// …) before it removes the folder, so none of them writes into it after the test.
    fn drop(&mut self) {
        let left = stop_children(&self.dir.join(CHILD_LOG));
        let _ = std::fs::remove_dir_all(&self.dir);
        if !std::thread::panicking() {
            assert!(left.is_empty(), "detached children were left: {left:?}");
        }
    }
}

/// Stops the process groups listed in `log` (one pid per line; the pid is also the number of the child's group) that
/// still have a member: TERM, a wait until the group is gone, then KILL. Returns the groups still there after that.
pub fn stop_children(log: &Path) -> Vec<i32> {
    let pids: Vec<i32> = std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect();
    // SAFETY: signals only the process groups of the children that this Sandbox's commands started
    let signal = |pid: i32, sig: i32| unsafe { libc::kill(-pid, sig) } == 0;
    let live: Vec<i32> = pids.into_iter().filter(|&p| signal(p, 0)).collect();
    for &p in &live {
        signal(p, libc::SIGTERM);
    }
    let start = std::time::Instant::now();
    while live.iter().any(|&p| signal(p, 0)) && start.elapsed() < std::time::Duration::from_secs(10)
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    for &p in &live {
        signal(p, libc::SIGKILL);
    }
    live.into_iter().filter(|&p| signal(p, 0)).collect()
}

impl Sandbox {
    pub fn new() -> Sandbox {
        let dir = test_tmp().join(format!(
            "{}-test-{}-{}-{}",
            names::BIN,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst),
            banto_cli::timefmt::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        fake_claude_plugin_as(&dir, DEFAULT_FAKE_CLAUDE, true);
        Sandbox { dir }
    }

    pub fn root(&self) -> PathBuf {
        self.dir.join("root")
    }

    pub fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.root().join(names::DB_FILE)).unwrap()
    }

    /// A plain `bnt` with only HOME, the state root and the default fakes.
    pub fn cmd(&self) -> Command {
        self.cmd_of(env!("CARGO_BIN_EXE_bnt"))
    }

    /// The read-only `bnt-stats` with the same environment as [`Sandbox::cmd`].
    pub fn stats(&self) -> Command {
        self.cmd_of(env!("CARGO_BIN_EXE_bnt-stats"))
    }

    fn cmd_of(&self, bin: &str) -> Command {
        let mut c = Command::new(bin);
        c.env_clear();
        // env_clear already dropped it; removed by name so a real hc socket can never reach a child
        c.env_remove("HC_TERMINAL_SOCKET");
        c.env("HOME", &self.dir);
        c.env("TZ", TEST_TZ);
        c.env(names::env_var(names::ROOT), self.root());
        // Paths that do not exist, so a test that forgets its fake cannot fall through to the real gh or Herdr app on PATH
        use_tool(&mut c, Tool::Gh, self.dir.join("no-gh"));
        use_tool(&mut c, Tool::HerdrApp, self.dir.join("no-herdr-app"));
        // A claude that knows only the plugin commands, so doctor and sync-settings never run the real `claude plugin`
        use_tool(&mut c, Tool::Claude, self.dir.join(DEFAULT_FAKE_CLAUDE));
        // A path that does not exist, so no test reaches a real codex on PATH (bnt self install adds the codex plugin when
        // it finds codex); the tests of codex put the fake there with Sandbox::codex
        use_tool(&mut c, Tool::Codex, self.dir.join("codex"));
        self.track_children(&mut c);
        // The lead limit depends on the machine by default; tests of it override this (there is no load gate unless set)
        c.env(names::env_var("MAX_LEADS"), "4");
        // The hc start check waits long, so a fake hc slowed by a busy machine does not fail the test
        c.env(names::env_var(names::HC_CHECK_TIMEOUT_MS), "30000");
        no_ident_guess(&mut c);
        c
    }

    /// Makes the command log the pid of each detached child it starts to [`CHILD_LOG`], so the drop stops the ones still
    /// running.
    pub fn track_children<'a>(&self, c: &'a mut Command) -> &'a mut Command {
        c.env(names::env_var(names::CHILD_LOG), self.dir.join(CHILD_LOG))
    }

    pub fn dev(&self) -> Command {
        let mut c = self.cmd();
        c.env(names::env_var(names::DEV), "1");
        c
    }

    pub fn banto(&self) -> Command {
        let mut c = self.cmd();
        c.env("HC_TERMINAL_ID", BANTO_TERM)
            .env("CLAUDE_CODE_SESSION_ID", BANTO_SID);
        c
    }

    pub fn lead_with(&self, job: &str, bind: &str, sid: &str) -> Command {
        let mut c = self.cmd();
        c.env(names::env_var("ROLE"), "lead")
            .env(names::env_var("JOB"), job)
            .env(names::env_var("BIND"), bind)
            .env("CLAUDE_CODE_SESSION_ID", sid);
        c
    }

    pub fn lead(&self) -> Command {
        self.lead_with(JOB, BIND, SID)
    }

    /// The lead's turn ends on a usage limit (`limited`: the StopFailure hook, the alarm agent-limited of the job) or
    /// normally (the Stop hook, which takes the alarm away).
    pub fn lead_turn_end(&self, limited: bool) {
        let (event, hook) = if limited {
            ("StopFailure", names::HOOK_STOP_FAILURE)
        } else {
            ("Stop", "stop")
        };
        let input = serde_json::json!({
            "session_id": SID, "hook_event_name": event,
            "error": "rate_limit", "last_assistant_message": "API Error: Rate limit reached",
        });
        run(self.lead().args(["hook", hook]), Some(&input.to_string())).ok();
    }

    /// One job, its bound lead and a registered banto.
    pub fn seeded() -> Sandbox {
        let s = Sandbox::new();
        s.seed_job(JOB, "active");
        s.bind(JOB, "lead", None, BIND, Some(SID));
        run(s.banto().args(["banto", "register"]), None).ok();
        s
    }

    pub fn seed_job(&self, name: &str, state: &str) {
        run(
            self.dev().args(["dev", "seed-job", name, "--state", state]),
            None,
        )
        .ok();
    }

    pub fn bind(&self, job: &str, role: &str, task: Option<&str>, bind: &str, sid: Option<&str>) {
        let mut c = self.dev();
        c.args(["dev", "bind", "--job", job, "--role", role, "--bind", bind]);
        if let Some(t) = task {
            c.args(["--task", t]);
        }
        if let Some(s) = sid {
            c.args(["--session", s]);
        }
        run(&mut c, None).ok();
    }

    pub fn state(&self, job: &str) -> String {
        self.db()
            .query_row("SELECT state FROM jobs WHERE name=?1", [job], |r| r.get(0))
            .unwrap()
    }

    /// A small fake hc that knows only `--version` and `schema`; each call adds a line to `fake-hc.log`.
    pub fn fake_hc(&self, version: &str, methods: &[&str]) -> PathBuf {
        let methods: Vec<String> = methods
            .iter()
            .map(|m| format!("{{\"name\":\"{m}\"}}"))
            .collect();
        let path = self.dir.join("fake-hc");
        // the log path comes from $0, not from the script text (see FAKE_HC)
        let script = format!(
            "#!/bin/sh\necho \"$1\" >> \"${{0%/*}}/fake-hc.log\"\ncase \"$1\" in\n  --version) echo '{version}' ;;\n  schema) echo '{{\"openrpc\":\"1.2.6\",\"methods\":[{}]}}' ;;\n  *) exit 9 ;;\nesac\n",
            methods.join(",")
        );
        std::fs::write(&path, script).unwrap();
        make_executable(&path);
        path
    }

    pub fn fake_hc_calls(&self) -> usize {
        std::fs::read_to_string(self.dir.join("fake-hc.log"))
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }
}

/// The fake codex (login status, features list, the plugin commands and a session start; fake-codex.sh says what it
/// answers).
pub const FAKE_CODEX: &str = include_str!("fake-codex.sh");

/// The fake herdr-app. `ls` lists the tabs in `<dir>/herdr-tabs` (the fake hc's `run` adds one when it gets both
/// Herdr app labels); `do …` appends its arguments to `herdr-calls.log`.
pub const FAKE_HERDR_APP: &str = include_str!("fake-herdr-app.sh");

/// The fake hc (send, get, events and the rest; the states it knows are listed in fake-hc.sh). The fakes find their
/// directory from their own path and do not embed the Sandbox path: macOS checks a new executable by its content on
/// the first exec, so a script whose text changed with every test would wait about 0.2 s each time.
pub const FAKE_HC: &str = include_str!("fake-hc.sh");

impl Sandbox {
    /// Puts the fake hc and returns its path.
    pub fn hc(&self) -> PathBuf {
        let path = self.dir.join("hc");
        std::fs::create_dir_all(self.dir.join("hc-status")).unwrap();
        std::fs::write(
            &path,
            FAKE_HC
                .replace("__HERDR_TAB__", names::HERDR_TAB_LABEL)
                .replace("__HERDR_SPACE__", names::HERDR_SPACE_LABEL),
        )
        .unwrap();
        make_executable(&path);
        path
    }

    /// Puts the fake codex ([`FAKE_CODEX`]) where [`Sandbox::cmd`] points `BANTO_CODEX_BIN`, and returns its path.
    pub fn codex(&self) -> PathBuf {
        let path = self.dir.join("codex");
        std::fs::write(&path, FAKE_CODEX).unwrap();
        make_executable(&path);
        path
    }

    /// The fake gh (`fake-gh.sh`) at `<dir>/fake-gh` with its answers dir `<dir>/gh/` (`gh/pr-<n>.json` is what
    /// `gh pr view <n>` prints; calls go to `gh-calls.log`). Returns the path to pass as `BANTO_GH_BIN`.
    pub fn fake_gh(&self) -> PathBuf {
        let path = self.dir.join("fake-gh");
        std::fs::create_dir_all(self.dir.join("gh")).unwrap();
        std::fs::write(&path, include_str!("fake-gh.sh")).unwrap();
        make_executable(&path);
        path
    }

    /// The number of `gh pr view <n>` calls the fake gh got so far.
    pub fn gh_pr_views(&self, n: u64) -> usize {
        let want = format!("pr view {n} ");
        std::fs::read_to_string(self.dir.join("gh-calls.log"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with(&want))
            .count()
    }

    /// Puts `job` in the state auto-merge waits in: held, with a PR (`…/pull/<n>`) and the head auto-merge was enabled
    /// at (pr_head), with the transition to held in events as `finish hold` writes it.
    pub fn hold_with_pr(&self, job: &str, n: u64, head: &str) {
        let db = self.db();
        let changed = db
            .execute(
                "UPDATE jobs SET state='held', pr_url=?2, pr_head=?3 WHERE name=?1",
                rusqlite::params![job, format!("https://github.com/o/r/pull/{n}"), head],
            )
            .unwrap();
        assert_eq!(changed, 1);
        db.execute(
            r#"INSERT INTO events(at, job, actor, ev, data)
               VALUES (?2, ?1, 'lead', 'transition', '{"from":"closing","to":"held","rule":"T7"}')"#,
            rusqlite::params![job, banto_cli::timefmt::now_ms()],
        )
        .unwrap();
    }

    /// Puts the fake herdr-app ([`FAKE_HERDR_APP`]) and returns its path.
    pub fn herdr_app(&self) -> PathBuf {
        let path = self.dir.join("herdr-app");
        std::fs::write(&path, FAKE_HERDR_APP).unwrap();
        make_executable(&path);
        path
    }

    /// The arguments the fake herdr-app was called with (one line per call).
    pub fn herdr_calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("herdr-calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Opens a permission prompt of `role` in `term` that the process `hook` waits on; this test stands for the agent.
    pub fn open_prompt(&self, role: &banto_cli::context::Role, term: &str, hook: u32) -> i64 {
        let root = self.root();
        let mut l = banto_cli::ledger::Ledger::open(&root).unwrap();
        let now = banto_cli::timefmt::now_ms();
        let new = banto_cli::perm::New {
            expires_at: now + 60 * 60 * 1000,
            job: JOB,
            role,
            term,
            cwd: "/work",
            session_id: "session-prompt",
            agent_id: None,
            agent_pid: Some(std::process::id()),
            hook_pid: hook,
            tool: "Bash",
            input: &serde_json::json!({"command": "ls"}),
        };
        l.write_quiet(|tx| banto_cli::perm::open(tx, &root, &new, now))
            .unwrap()
    }

    /// A process that stands for a waiting hook. It ends when its stdin closes, so also when the test does.
    pub fn hook_process() -> std::process::Child {
        Command::new("/bin/cat")
            .env_clear()
            .stdin(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// Makes the command a call of the screen (only `BANTO_ROLE=ui`) that does not come from below an agent
    /// ([`Sandbox::age_own_agents`]). The tests of the refusal itself (tests/ui_caller.rs) do not use it.
    pub fn as_ui<'a>(&self, c: &'a mut Command) -> &'a mut Command {
        self.age_own_agents();
        c.env(names::env_var("ROLE"), "ui")
    }

    /// An agent that a test registers or claims without a pid of its own is the test process, the parent of every `bnt`
    /// call, so a ui write would be refused as one from below an agent. This dates those records long before the test
    /// process started: the pid reads as one the system gave again after the agent died.
    pub fn age_own_agents(&self) {
        let (db, me) = (self.db(), std::process::id());
        db.execute(
            "UPDATE events SET at=1 WHERE ev='term' AND json_extract(data, '$.pid')=?1",
            [me],
        )
        .unwrap();
        db.execute("UPDATE convs SET state_at=1 WHERE owner_pid=?1", [me])
            .unwrap();
    }

    /// The default place of the personal config under the throwaway HOME.
    pub fn config_path(&self) -> PathBuf {
        self.dir
            .join(names::XDG_CONFIG_DEFAULT_REL)
            .join(names::CONFIG_DIR)
            .join(names::CONFIG_FILE)
    }

    /// Writes the personal config at its default place under the throwaway HOME.
    pub fn write_config(&self, text: &str) -> PathBuf {
        let p = self.config_path();
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    /// Writes a personal config whose verify_full of the job's project is `cmd` (the repository then has a check of its
    /// own).
    pub fn set_verify_full(&self, cmd: &str) {
        let project: String = self
            .db()
            .query_row("SELECT project FROM jobs WHERE name=?1", [JOB], |r| {
                r.get(0)
            })
            .unwrap();
        self.write_config(&format!(
            "schema = 1\n[projects.{project}]\nverify_full = '{cmd}'\n"
        ));
    }

    /// Points the command at the fake hc ([`Sandbox::hc`]).
    pub fn with_hc<'a>(&self, c: &'a mut Command) -> &'a mut Command {
        use_tool(c, Tool::Hc, self.dir.join("hc"))
    }

    /// A claude that does nothing (`<dir>/claude`, exit 0), for the terminals that hc run starts.
    pub fn fake_claude(&self) -> PathBuf {
        let p = self.dir.join("claude");
        std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        make_executable(&p);
        p
    }

    /// Points the command at the fake hc and the claude of [`Sandbox::fake_claude`].
    pub fn with_claude<'a>(&self, c: &'a mut Command) -> &'a mut Command {
        use_tool(self.with_hc(c), Tool::Claude, self.dir.join("claude"))
    }

    /// Every fake of a terminal test: hc and claude ([`Sandbox::with_claude`]) and the shell, waits and PATH of
    /// [`with_terminal`].
    pub fn wire<'a>(&self, c: &'a mut Command) -> &'a mut Command {
        with_terminal(self.with_claude(c))
    }

    /// The arguments of the n-th `hc run` of the fake hc (from 0).
    pub fn hc_run_args(&self, n: usize) -> Vec<String> {
        std::fs::read_to_string(self.dir.join(format!("hc-run.{n}.args")))
            .unwrap_or_else(|_| panic!("hc run was not called {n} times: {:?}", self.hc_calls()))
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// How many times the fake hc's `hc run` was called.
    pub fn hc_run_count(&self) -> usize {
        std::fs::read_dir(&self.dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("hc-run."))
            .count()
    }

    /// terms.status of terminal `term`.
    pub fn term_status(&self, term: &str) -> Option<String> {
        self.db()
            .query_row("SELECT status FROM terms WHERE name=?1", [term], |r| {
                r.get(0)
            })
            .unwrap()
    }

    /// The bind of terminal `term` (terms.bind).
    pub fn bind_of(&self, term: &str) -> String {
        self.db()
            .query_row("SELECT bind FROM terms WHERE name=?1", [term], |r| r.get(0))
            .unwrap()
    }

    /// The name of the job with theme `theme` (`<YYYYMMDD>-<theme>`), read from the ledger. bnt start dates it by its
    /// own clock, so it is not built from the test's clock (the dates differ across midnight).
    pub fn job_name(&self, theme: &str) -> String {
        self.db()
            .query_row(
                "SELECT name FROM jobs WHERE substr(name, 10)=?1",
                [theme],
                |r| r.get(0),
            )
            .unwrap_or_else(|e| panic!("no job with theme {theme} in the ledger: {e}"))
    }

    /// Column `c` of job `job`.
    pub fn job_col<T: rusqlite::types::FromSql>(&self, job: &str, c: &str) -> T {
        self.db()
            .query_row(&format!("SELECT {c} FROM jobs WHERE name=?1"), [job], |r| {
                r.get(0)
            })
            .unwrap()
    }

    /// Column `c` of task `task` of [`JOB`].
    pub fn task_col<T: rusqlite::types::FromSql>(&self, task: &str, c: &str) -> T {
        self.db()
            .query_row(
                &format!("SELECT {c} FROM tasks WHERE job=?1 AND task=?2"),
                [JOB, task],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// The number of messages of every job.
    pub fn message_count(&self) -> i64 {
        self.db()
            .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
            .unwrap()
    }

    /// Writes brief `text` of task `task` of [`JOB`] (`briefs/<task>.md` in the job folder).
    pub fn write_brief(&self, task: &str, text: &str) {
        let d = self
            .root()
            .join(names::JOBS_DIR)
            .join(JOB)
            .join(names::BRIEFS_DIR);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(format!("{task}.md")), text).unwrap();
    }

    /// Binds a terminal through the SessionStart hook (the real path): role `role` of job `job` (and task `task`) with
    /// bind `bind` gets session `sid`.
    pub fn session_start(&self, role: &str, job: &str, task: Option<&str>, bind: &str, sid: &str) {
        let mut c = self.cmd();
        c.env(names::env_var("ROLE"), role)
            .env(names::env_var("JOB"), job)
            .env(names::env_var("BIND"), bind);
        if let Some(t) = task {
            c.env(names::env_var("TASK"), t);
        }
        let o = run(
            c.args(["hook", "session-start"]),
            Some(&format!(r#"{{"session_id":"{sid}","source":"startup"}}"#)),
        );
        assert_eq!(o.code, 0, "{}", o.stderr);
    }

    /// Makes every `hc run` of the fake hc play the SessionStart hook of the started agent: `bnt hook session-start` with
    /// the role variables, the `BANTO_BIND` of the started command, and the input `{session_id, source}` (plus
    /// `permission_mode` when `mode` is given).
    pub fn session_start_on_run(
        &self,
        role: &str,
        job: &str,
        task: Option<&str>,
        sid: &str,
        source: &str,
        mode: Option<&str>,
    ) {
        let mode = mode
            .map(|m| format!(r#","permission_mode":"{m}""#))
            .unwrap_or_default();
        let script = format!(
            "#!/bin/sh\nfor a in \"$@\"; do case $a in {bv}=*) b=${{a#*=}} ;; esac; done\nprintf '%s' '{{\"session_id\":\"{sid}\",\"source\":\"{source}\"{mode}}}' | env -i HOME='{home}' {root}='{rootv}' {role_v}={role} {job_v}='{job}' {task_v}='{task}' {bv}=\"$b\" '{bnt}' hook session-start >/dev/null 2>&1\n",
            bv = names::env_var("BIND"),
            home = self.dir.display(),
            root = names::env_var("ROOT"),
            rootv = self.root().display(),
            role_v = names::env_var("ROLE"),
            job_v = names::env_var("JOB"),
            task_v = names::env_var("TASK"),
            task = task.unwrap_or_default(),
            bnt = env!("CARGO_BIN_EXE_bnt"),
        );
        let p = self.dir.join("hc-on-run");
        std::fs::write(&p, script).unwrap();
        make_executable(&p);
    }

    /// Writes an empty conversation record of claude session `sid` for the work folder `cwd`, where claude keeps it
    /// (`$HOME/.claude/projects/<cwd with every character other than letters and digits turned into ->/<sid>.jsonl`).
    pub fn write_transcript(&self, cwd: &Path, sid: &str) {
        let name: String = cwd
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let d = self.dir.join(".claude/projects").join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(format!("{sid}.jsonl")), "{}\n").unwrap();
    }

    /// Makes the command log each redelivery child it starts and ends to `redeliver.log` (a dev build switch).
    pub fn trace_redeliver<'a>(&self, c: &'a mut Command) -> &'a mut Command {
        c.env(names::env_var(names::DEV), "1").env(
            names::env_var("DEV_REDELIVER_LOG"),
            self.dir.join("redeliver.log"),
        )
    }

    /// The (started, ended) child pids in `redeliver.log`. The parent and the children append to the same file and a
    /// line may be split into two writes, so lines can mix ("spawn 1done 1"); the pids are picked by the mark word.
    fn redelivers(&self) -> (Vec<String>, Vec<String>) {
        let text = std::fs::read_to_string(self.dir.join("redeliver.log")).unwrap_or_default();
        let pick = |head: &str| {
            text.match_indices(head)
                .map(|(i, _)| {
                    text[i + head.len()..]
                        .chars()
                        .take_while(char::is_ascii_digit)
                        .collect::<String>()
                })
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
        };
        (pick("spawn "), pick("done "))
    }

    /// Waits until every redelivery child has ended (committed its ledger record) and returns how many were
    /// started. Call it after the command that started them returned (the start marks are written before that).
    pub fn wait_redelivers_done(&self) -> usize {
        let finished = self.wait_until(std::time::Duration::from_secs(20), || {
            let (spawned, done) = self.redelivers();
            spawned.iter().all(|p| done.contains(p))
        });
        let (spawned, done) = self.redelivers();
        assert!(
            finished,
            "redelivery children did not end: started {spawned:?}, ended {done:?}"
        );
        spawned.len()
    }

    /// The program in front (a JSON object: `name`, `pid`, `argv`) the fake hc's `get` returns for a terminal.
    pub fn set_foreground(&self, term: &str, fg: &serde_json::Value) {
        swap_in(&self.dir.join("hc-foreground"), term, &fg.to_string());
    }

    /// The labels (a JSON object) the fake hc's `get` returns for a terminal.
    pub fn set_labels(&self, term: &str, labels: &serde_json::Value) {
        swap_in(&self.dir.join("hc-labels"), term, &labels.to_string());
    }

    /// The text in a terminal's input box (`read` shows it; `send` pastes after it; `keys ctrl+u` clears it).
    pub fn set_input(&self, term: &str, text: &str) {
        swap_in(&self.dir.join("hc-input"), term, text);
    }

    /// A Claude Code suggestion in the input box (`read` shows it like typed text; `send` replaces it).
    pub fn set_suggestion(&self, term: &str, text: &str) {
        swap_in(&self.dir.join("hc-suggest"), term, text);
    }

    /// What `hc read` shows for a terminal (in place of Claude Code with an empty input box).
    pub fn set_screen(&self, term: &str, screen: &str) {
        swap_in(&self.dir.join("hc-screen"), term, screen);
    }

    /// The text now in a terminal's input box (None when there is none).
    pub fn input(&self, term: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join("hc-input").join(term)).ok()
    }

    /// Sets a terminal's status word for the fake hc.
    pub fn set_status(&self, term: &str, word: &str) {
        swap_in(&self.dir.join("hc-status"), term, word);
    }

    /// A terminal of job `job` as bnt starts it: the status `word` and the job's label (cleanup and finish stop only
    /// a terminal with that label).
    pub fn set_job_term(&self, term: &str, job: &str, word: &str) {
        self.set_status(term, word);
        self.set_labels(term, &serde_json::json!({ (names::label("job")): job }));
    }

    /// The accepted sends (terminal, text).
    pub fn sent(&self) -> Vec<(String, String)> {
        std::fs::read_to_string(self.dir.join("hc-sent.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    /// The number of deliveries rows (only those with `result` when given). hc-sent.log is visible as soon as hc
    /// wrote it, but the child commits its deliveries row after that, so wait on this to know the record is done.
    pub fn delivery_count(&self, message: i64, result: Option<&str>) -> i64 {
        self.db()
            .query_row(
                "SELECT count(*) FROM deliveries WHERE message=?1 AND (?2 IS NULL OR result=?2)",
                rusqlite::params![message, result],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// The arguments of each call to the fake hc (one line per call).
    pub fn hc_calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("hc-calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Whether the process `pid` (the watcher) called the fake hc's `events`. The watcher subscribes only after its
    /// first ledger check (exit 2 when it wakes someone), so true means that check is done.
    fn events_subscribed_by(&self, pid: u32) -> bool {
        std::fs::read_to_string(self.dir.join("hc-events.pids"))
            .unwrap_or_default()
            .lines()
            .any(|l| l.trim() == pid.to_string())
    }

    /// Checks that the watcher `w` does not wake anyone (does not exit 2). It waits for the watcher's lock and its
    /// events subscription, then only for the one re-read that the first events line causes, not a long fixed time.
    pub fn assert_watch_stays_quiet(&self, w: &mut Bg, why: &str) {
        let pid = w.pid();
        let lock = self.root().join(names::LOCKS_DIR).join("watch");
        let locked = self.wait_until(std::time::Duration::from_secs(5), || {
            std::fs::read_to_string(&lock)
                .ok()
                .and_then(|t| t.lines().next().map(|l| l.trim() == pid.to_string()))
                .unwrap_or(false)
        });
        let listening = self.wait_until(std::time::Duration::from_secs(5), || {
            self.events_subscribed_by(pid)
        });
        if let Some(o) = w.wait_for(std::time::Duration::from_millis(QUIET_AFTER_LISTEN_MS)) {
            panic!("{why}: the watcher ended (exit {}): {}", o.code, o.stderr);
        }
        assert!(locked, "the first line of locks/watch is the watcher's pid");
        assert!(
            listening,
            "the watcher subscribes to hc events after its first check"
        );
    }

    /// Waits until `f` holds (true) or `max` passes (the last result of `f`).
    pub fn wait_until(&self, max: std::time::Duration, mut f: impl FnMut() -> bool) -> bool {
        let start = std::time::Instant::now();
        while start.elapsed() < max {
            if f() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        f()
    }

    pub fn worker(&self, task: &str, bind: &str, sid: &str) -> Command {
        let mut c = self.cmd();
        c.env(names::env_var("ROLE"), "worker")
            .env(names::env_var("JOB"), JOB)
            .env(names::env_var("TASK"), task)
            .env(names::env_var("BIND"), bind)
            .env("CLAUDE_CODE_SESSION_ID", sid);
        c
    }

    /// Records a button answer in the banto's session in the approval ledger (`bnt hook ask-answer` with a fake input).
    pub fn record_ask(&self, question: &str, answer: &str) {
        let input = serde_json::json!({
            "session_id": BANTO_SID, "hook_event_name": "PostToolUse",
            "tool_name": claude::ASK_TOOL, "tool_use_id": "toolu_test",
            "tool_response": {"answers": {question: answer}},
        });
        run(
            self.banto().args(["hook", names::HOOK_ASK_ANSWER]),
            Some(&input.to_string()),
        )
        .ok();
    }

    /// Records the "approve" button of a question that names the job (run it before `post answer --approve`).
    pub fn approve_button(&self, job: &str) {
        self.record_ask(&format!("Approve {job}?"), "Approve");
    }

    /// Records what the user said in the banto's session in the approval ledger (`bnt hook user-prompt`).
    pub fn record_prompt(&self, prompt: &str) {
        let input = serde_json::json!({
            "session_id": BANTO_SID, "hook_event_name": "UserPromptSubmit", "prompt": prompt,
        });
        run(
            self.banto().args(["hook", names::HOOK_USER_PROMPT]),
            Some(&input.to_string()),
        )
        .ok();
    }

    /// Writes a message straight into the ledger (for directions that `post` does not offer, such as a worker's
    /// report to the lead).
    pub fn insert_message(&self, kind: &str, sender: &str, recipient: &str, body: &str) -> i64 {
        self.insert_message_at(kind, sender, recipient, body, banto_cli::timefmt::now_ms())
    }

    /// [`Sandbox::insert_message`] with a given post time.
    pub fn insert_message_at(
        &self,
        kind: &str,
        sender: &str,
        recipient: &str,
        body: &str,
        created_at: i64,
    ) -> i64 {
        let db = self.db();
        db.execute(
            "INSERT INTO messages(job, kind, sender, recipient, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![JOB, kind, sender, recipient, body, created_at],
        )
        .unwrap();
        db.last_insert_rowid()
    }

    /// The deliveries (time, result) of a message in the order they were tried.
    pub fn delivery_rows(&self, message: i64) -> Vec<(i64, String)> {
        let db = self.db();
        let mut st = db
            .prepare("SELECT at, result FROM deliveries WHERE message=?1 ORDER BY at, rowid")
            .unwrap();
        st.query_map([message], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
}

/// Replaces the state file `<dir>/<name>` that a fake reads: written under another name (`.<name>.tmp`, which the
/// fakes' `*` does not match) and renamed, so the reader sees the old or the new content and never a cut file (an
/// empty status word would read as "status unknown").
pub fn swap_in(dir: &Path, name: &str, body: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, body).unwrap();
    std::fs::rename(&tmp, dir.join(name)).unwrap();
}

/// Waits until the ms clock (`timefmt::now_ms`, the ledger's clock) is past `ms` and returns the new time. It ends as
/// soon as the clock moves (not a fixed sleep), so records written after it are later than `ms`.
pub fn clock_past(ms: i64) -> i64 {
    assert!(
        ms < banto_cli::timefmt::now_ms() + 60_000,
        "{ms} is in the future; it would not end"
    );
    loop {
        let now = banto_cli::timefmt::now_ms();
        if now > ms {
            return now;
        }
        std::thread::yield_now();
    }
}

impl Sandbox {
    /// Waits until the clock is past the newest record of the ledger (`events.at`, `messages.created_at`), so what is
    /// written next is ordered after it.
    pub fn after_last_record(&self) -> i64 {
        let last: i64 = self
            .db()
            .query_row(
                "SELECT max(coalesce((SELECT max(at) FROM events), 0), coalesce((SELECT max(created_at) FROM messages), 0))",
                [],
                |r| r.get(0),
            )
            .unwrap();
        clock_past(last)
    }
}

/// A child process (the watcher) that is killed when dropped.
pub struct Bg {
    pub child: Option<std::process::Child>,
}

impl Drop for Bg {
    fn drop(&mut self) {
        if let Some(c) = self.child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Bg {
    pub fn spawn(c: &mut Command, stdin: &str) -> Bg {
        c.stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::piped());
        let mut child = c.spawn().expect("the command starts");
        write_stdin(&mut child, stdin);
        Bg { child: Some(child) }
    }

    pub fn pid(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }

    /// Waits for the end (None after `max`; the child keeps running).
    pub fn wait_for(&mut self, max: std::time::Duration) -> Option<Out> {
        let start = std::time::Instant::now();
        loop {
            let c = self.child.as_mut()?;
            if c.try_wait().unwrap().is_some() {
                let o = self.child.take().unwrap().wait_with_output().unwrap();
                return Some(Out {
                    code: o.status.code().unwrap_or(-1),
                    stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
                });
            }
            if start.elapsed() > max {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// Writes the body to the child's stdin and closes it. A child that ended before reading (BrokenPipe) is fine: the
/// test judges by its exit code and output, and under load a hook can end in a panic before it reads stdin.
pub fn write_stdin(child: &mut std::process::Child, body: &str) {
    let mut i = child.stdin.take().expect("stdin is piped");
    match i.write_all(body.as_bytes()) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
        Err(e) => panic!("cannot write stdin: {e}"),
    }
}

pub fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut perm = std::fs::metadata(p).unwrap().permissions();
    perm.set_mode(0o755);
    std::fs::set_permissions(p, perm).unwrap();
}

/// Runs the command with the given stdin (a socket, a file, …). When it has not ended after `max`, the child is
/// stopped and the test fails, so a command that waits on stdin does not stop the suite (a passing run returns as
/// soon as it ends).
pub fn run_stdin(c: &mut Command, stdin: Stdio, max: std::time::Duration) -> Out {
    c.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(stdin);
    let mut bg = Bg {
        child: Some(c.spawn().expect("the command starts")),
    };
    bg.wait_for(max)
        .unwrap_or_else(|| panic!("not ended after {max:?} (it waits on stdin)"))
}

/// Runs the command; stdin is null when `stdin` is None (a command that takes no body).
pub fn run(c: &mut Command, stdin: Option<&str>) -> Out {
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    c.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = c.spawn().expect("the command starts");
    if let Some(body) = stdin {
        write_stdin(&mut child, body);
    }
    let o = child.wait_with_output().unwrap();
    Out {
        code: o.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

/// A body with `n` well-formed decisions (and the history section when `history`).
pub fn decisions_body(n: usize, history: bool) -> String {
    let mut s = String::from("Background\n\n");
    for i in 1..=n {
        s.push_str(&format!(
            "## Decision {i}: Title{i}\n- Decide: what\n- Options: Plan A / Plan B / Plan C\n- Recommend: Plan A\n- Why: fast\n- If not chosen: go with Plan A\n\n"
        ));
    }
    if history {
        s.push_str("## Work\n- changed a thing\n\n## Checks\n- ran the tests\n\n## History\ntests passed\n");
    }
    s
}

/// [`decisions_body`] with one decision that asks for the approval `kinds` ("- Approval: merge, install"): an answer
/// may approve only the kinds its message asks for.
pub fn asking_body(kinds: &str, history: bool) -> String {
    decisions_body(1, history).replace(
        "- If not chosen: go with Plan A\n",
        &format!("- If not chosen: go with Plan A\n- Approval: {kinds}\n"),
    )
}

/// The tools of the `--tools=a,b` argument of claude (one argument; empty when there is none).
pub fn tools_of(args: &[String]) -> Vec<String> {
    args.iter()
        .find_map(|a| a.strip_prefix("--tools="))
        .map(|t| t.split(',').map(str::to_string).collect())
        .unwrap_or_default()
}

/// Fixes the load gate (load average and free space for the worktree) through the test switches. `load` is the load
/// average (not a number = cannot be read), `need_mb` the free space a worktree needs. The load gate is set at 20.
pub fn gate_env<'a>(c: &'a mut Command, load: &str, need_mb: &str) -> &'a mut Command {
    c.env(names::env_var(names::LOAD_MAX), "20")
        .env(names::env_var(names::DEV), "1")
        .env(names::env_var(names::DEV_LOADAVG), load)
        .env(names::env_var("WORKTREE_MIN_FREE_MB"), need_mb)
}

/// The name of the fake claude that [`Sandbox::cmd`] passes by default.
const DEFAULT_FAKE_CLAUDE: &str = "plugin-claude";

/// Puts the fake claude that knows only the plugin commands (fake-claude-plugin.sh) at `dir/<name>`. With `installed`
/// it starts with the bnt plugin enabled in user scope.
fn fake_claude_plugin_as(dir: &Path, name: &str, installed: bool) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, include_str!("fake-claude-plugin.sh")).unwrap();
    make_executable(&p);
    if installed {
        std::fs::write(dir.join("claude-marketplace"), "/x\n").unwrap();
        std::fs::write(
            dir.join("claude-plugin-installed"),
            format!("{}@{}\n", claude::PLUGIN_NAME, claude::PLUGIN_MARKETPLACE),
        )
        .unwrap();
    }
    p
}

/// The pid of a child that was started and waited for (no longer alive).
pub fn dead_pid() -> u32 {
    let mut c = std::process::Command::new("/usr/bin/true")
        .env_clear()
        .spawn()
        .unwrap();
    let pid = c.id();
    c.wait().unwrap();
    pid
}

/// Sets the claude pid of terminal `term` in the ledger (the value session-start stores), to point it at a fake.
pub fn set_term_pid(s: &Sandbox, term: &str, pid: u32) {
    s.db()
        .execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            rusqlite::params![format!("term_pid:{term}"), pid.to_string()],
        )
        .unwrap();
}

/// Checks that the `hc run` arguments of a launch drop the unused tools and keep MCP closed unless the job allows it.
/// The dropped tools are one argument (`--disallowedTools=a,b`) without Agent, Read, Bash, Edit or Write. With `mcp`
/// (a `start --mcp` job) there is no `--strict-mcp-config` and `mcp__*` is not dropped; without it, both are there.
pub fn assert_slim_tools_mcp(args: &[String], mcp: bool) {
    use banto_cli::agent::claude::tools::{DISALLOWED_TOOLS, DISALLOWED_TOOLS_OPT, STRICT_MCP_OPT};
    assert_eq!(
        args.iter().any(|a| a == STRICT_MCP_OPT),
        !mcp,
        "{STRICT_MCP_OPT} (mcp={mcp}): {args:?}"
    );
    let prefix = format!("{DISALLOWED_TOOLS_OPT}=");
    let hits: Vec<&String> = args.iter().filter(|a| a.starts_with(&prefix)).collect();
    assert_eq!(
        hits.len(),
        1,
        "one {DISALLOWED_TOOLS_OPT}= argument: {args:?}"
    );
    // the value is not a separate argument (a variadic reader would eat the arguments after it)
    assert!(
        !args.iter().any(|a| a == DISALLOWED_TOOLS_OPT),
        "{DISALLOWED_TOOLS_OPT} apart from its value: {args:?}"
    );
    // what follows is another option (`--add-dir` and so on) or nothing; the first prompt comes before it
    let i = args.iter().position(|a| a.starts_with(&prefix)).unwrap();
    if let Some(next) = args.get(i + 1) {
        assert!(
            next.starts_with("--"),
            "after {DISALLOWED_TOOLS_OPT}: {next}"
        );
    }
    let tools: Vec<&str> = hits[0][prefix.len()..].split(',').collect();
    for t in [
        "Artifact",
        "Workflow",
        "AskUserQuestion",
        "ScheduleWakeup",
        "SendFeedback",
        "ListAgents",
        "Skill",
    ] {
        assert!(tools.contains(&t), "{t} not dropped: {tools:?}");
    }
    assert_eq!(tools.contains(&"mcp__*"), !mcp, "{tools:?}");
    assert_eq!(
        tools.len(),
        DISALLOWED_TOOLS.len() + usize::from(!mcp),
        "{tools:?}"
    );
    for keep in ["Agent", "Read", "Bash", "Edit", "Write"] {
        assert!(!tools.contains(&keep), "{keep} dropped: {tools:?}");
    }
}

impl Sandbox {
    /// Writes the event that `start --<flag>` writes to allow a tool group (`ev` is `MCP_EVENT`, `WEB_EVENT` or
    /// `ARTIFACT_EVENT`), for a seeded job.
    fn allow(&self, job: &str, ev: &str) {
        self.db()
            .execute(
                "INSERT INTO events(at, job, actor, ev, data) VALUES (0, ?1, 'banto', ?2, '{\"allow\":true}')",
                rusqlite::params![job, ev],
            )
            .unwrap();
    }

    pub fn allow_mcp(&self, job: &str) {
        self.allow(job, names::MCP_EVENT);
    }

    pub fn allow_web(&self, job: &str) {
        self.allow(job, names::WEB_EVENT);
    }

    pub fn allow_artifact(&self, job: &str) {
        self.allow(job, names::ARTIFACT_EVENT);
    }
}

/// The records of going past the load gate with `--force` (events `note` with `op=gate-force`): (job, actor, data).
pub fn gate_forces(s: &Sandbox) -> Vec<(Option<String>, String, serde_json::Value)> {
    let db = s.db();
    let mut st = db
        .prepare("SELECT job, actor, data FROM events WHERE ev='note' ORDER BY rowid")
        .unwrap();
    st.query_map([], |r| {
        Ok((
            r.get::<_, Option<String>>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })
    .unwrap()
    .map(Result::unwrap)
    .filter_map(|(q, a, d)| {
        let v: serde_json::Value = serde_json::from_str(&d).ok()?;
        (v["op"] == "gate-force").then_some((q, a, v))
    })
    .collect()
}

/// A prepared directory that [`template`] returns. While it is held, it holds a shared lock (LOCK_SH), so a builder
/// (LOCK_EX) cannot delete it as an old key. Read it as a `Path` and drop it after copying.
pub struct Template {
    dir: PathBuf,
    _lock: std::fs::File,
}

impl std::ops::Deref for Template {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.dir
    }
}

/// A prepared directory reused within one test run (`<test_tmp>/bnt-tpl/<name>-<key>`, [`test_tmp`]), built once by `build`
/// in an empty directory. nextest runs each test in its own process, so a flock on a lock file per name guards it:
/// - only one holder of LOCK_EX builds and deletes old keys. It builds in `.<name>-<key>` and renames it to
///   `<name>-<key>` when done, so readers only see a complete directory
/// - a reader holds LOCK_SH while it checks the directory, until it drops the returned [`Template`]
///
/// A new `key` (usually [`run_key`]) builds again and deletes the old keys of the same name. Copy the content to a
/// throwaway root with [`copy_tree`]; do not change the prepared directory.
pub fn template(name: &str, key: u64, build: impl FnOnce(&Path)) -> Template {
    use std::os::fd::AsRawFd;
    let base = test_tmp().join("bnt-tpl");
    let dir = base.join(format!("{name}-{key:016x}"));
    std::fs::create_dir_all(&base).unwrap();
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(base.join(format!("{name}.lock")))
        .unwrap();
    // SAFETY: flock on the fd of a file that stays open; dropping the Template closes it and releases the lock
    let flock = |op| assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), op) }, 0);
    let mut build = Some(build);
    loop {
        flock(libc::LOCK_SH);
        if dir.is_dir() {
            return Template { dir, _lock: lock };
        }
        flock(libc::LOCK_UN);
        flock(libc::LOCK_EX);
        if !dir.is_dir() {
            // delete old keys and half-built ones (under LOCK_EX no reader or other builder is there)
            for e in std::fs::read_dir(&base).unwrap() {
                let e = e.unwrap();
                let n = e.file_name().to_string_lossy().into_owned();
                if e.path().is_dir()
                    && (n.starts_with(&format!("{name}-")) || n.starts_with(&format!(".{name}-")))
                {
                    std::fs::remove_dir_all(e.path()).unwrap();
                }
            }
            let tmp = base.join(format!(".{name}-{key:016x}"));
            std::fs::create_dir_all(&tmp).unwrap();
            let build = build
                .take()
                .unwrap_or_else(|| panic!("another run deleted {name} right after it was built"));
            build(&tmp);
            std::fs::rename(&tmp, &dir).unwrap();
        }
        // take LOCK_SH again and look again (a builder of another key may have deleted it in between)
        flock(libc::LOCK_UN);
    }
}

/// Copies `from` to `to` with `cp -Rp` (keeps mtimes; symlinks stay symlinks). `to` must not exist.
pub fn copy_tree(from: &Path, to: &Path) {
    assert!(!to.exists(), "target exists: {}", to.display());
    let o = Command::new("cp")
        .env_clear()
        .arg("-Rp")
        .arg(from)
        .arg(to)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "cp -Rp {} {}: {}",
        from.display(),
        to.display(),
        String::from_utf8_lossy(&o.stderr)
    );
}

/// The mark of this test run (the nextest run ID; outside nextest, this process's pid). As the key of [`template`], it
/// builds the prepared directories again for each run.
pub fn run_key() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match std::env::var("NEXTEST_RUN_ID") {
        Ok(id) => id.hash(&mut h),
        Err(_) => std::process::id().hash(&mut h),
    }
    h.finish()
}

/// Copies the Sandbox that `build` makes into a prepared directory once per run ([`template`]) and returns a Sandbox
/// made from that copy, with the absolute dir of the original Sandbox (the caller fixes the paths that moved).
pub fn cached_sandbox(name: &str, build: impl FnOnce() -> Sandbox) -> (Sandbox, String) {
    let tpl = template(name, run_key(), |dst| {
        let s = build();
        copy_tree(&s.dir, &dst.join("s"));
        // the children of the build are its own (its drop stops them), not those of the copies
        let _ = std::fs::remove_file(dst.join("s").join(CHILD_LOG));
        std::fs::write(dst.join("dir"), s.dir.display().to_string()).unwrap();
    });
    let s = Sandbox::new();
    // an empty Sandbox has the default fake claude too; remove it all, the copy has the original's fake claude
    std::fs::remove_dir_all(&s.dir).unwrap();
    copy_tree(&tpl.join("s"), &s.dir);
    let old = std::fs::read_to_string(tpl.join("dir")).unwrap();
    // the prepared banto was registered with the pid of the test process that built it, and the banto role checks the
    // pid too, so point it at this test process (the parent of bnt), also in the event that recorded it
    // ([`Sandbox::age_own_agents`] finds it by the pid)
    let (db, me) = (s.db(), std::process::id());
    let key = format!("term_pid:{BANTO_TERM}");
    db.execute(
        "UPDATE events SET data=json_set(data, '$.pid', ?2) WHERE ev='term'
           AND json_extract(data, '$.pid')=(SELECT CAST(value AS INTEGER) FROM meta WHERE key=?1)",
        rusqlite::params![key, me],
    )
    .unwrap();
    db.execute(
        "UPDATE meta SET value=?2 WHERE key=?1",
        rusqlite::params![key, me.to_string()],
    )
    .unwrap();
    (s, old)
}

/// Sets the modified time of a file in UNIX seconds (to order times without a fixed sleep).
pub fn set_mtime(path: &Path, secs: u64) {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
        .unwrap();
}

/// 2000-01-01 00:00:00 UTC (older than the start of any job).
pub const OLD_MTIME: u64 = 946_684_800;

/// A fake claude (a perl parent that waits) and its one child (`sleep 600` exec'd under the name `argv0`). With
/// `own_group` the child moves to its own process group (setpgrp), otherwise it stays in the parent's. The parent
/// starts in its own process group, like the real claude. Dropping it stops the child, waits for the parent to reap
/// it and exit, and checks that the child is gone (it never stops processes by name).
pub struct FakeClaude {
    pub bg: Bg,
    pub child: u32,
}

/// The perl parent (arguments: mark file, own group or not, child name). The child writes the mark after setpgrp and
/// before exec.
const FAKE_CLAUDE_PL: &str = r#"
my ($f, $own, $name) = @ARGV;
my $p = fork();
die "fork" unless defined $p;
if ($p == 0) {
    setpgrp(0, 0) if $own;
    open(my $h, ">", "$f.tmp") or die; print $h $$; close $h; rename("$f.tmp", $f);
    exec { "sleep" } $name, "600";
    exit 127;
}
waitpid($p, 0);
"#;

impl FakeClaude {
    pub fn spawn(dir: &Path, own_group: bool, argv0: &str) -> FakeClaude {
        use std::os::unix::process::CommandExt;
        let mark = dir.join(format!(
            "fake-claude-{}",
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let mut c = Command::new("perl");
        c.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .args(["-e", FAKE_CLAUDE_PL])
            .arg(&mark)
            .arg(if own_group { "1" } else { "0" })
            .arg(argv0)
            .process_group(0);
        let bg = Bg::spawn(&mut c, "");
        let start = std::time::Instant::now();
        let child = loop {
            if let Some(p) = std::fs::read_to_string(&mark)
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
            {
                break p;
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "the child of the fake claude did not start"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        // wait until exec is done and ps shows the child's name
        let start = std::time::Instant::now();
        while !ps_command(child).starts_with(argv0) {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "the child did not exec"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        FakeClaude { bg, child }
    }

    pub fn pid(&self) -> u32 {
        self.bg.pid()
    }
}

impl Drop for FakeClaude {
    fn drop(&mut self) {
        // SAFETY: sends SIGTERM to the pid of a child this test started
        unsafe {
            libc::kill(libc::pid_t::try_from(self.child).unwrap(), libc::SIGTERM);
        }
        let done = self
            .bg
            .wait_for(std::time::Duration::from_secs(10))
            .is_some();
        let gone = ps_command(self.child).is_empty();
        if !std::thread::panicking() {
            assert!(done && gone, "the fake claude or its child was left");
        }
    }
}

/// The command of a pid (empty when there is no such process).
pub fn ps_command(pid: u32) -> String {
    let o = Command::new("/bin/ps")
        .env_clear()
        .args(["-o", "command=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// The data of the events where report recorded processes left behind (`note` with `op` = `OP_STRAY_PROC`).
pub fn stray_events(s: &Sandbox) -> Vec<serde_json::Value> {
    let db = s.db();
    let mut st = db
        .prepare("SELECT data FROM events WHERE ev='note' ORDER BY seq")
        .unwrap();
    st.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .filter_map(|d| serde_json::from_str::<serde_json::Value>(&d).ok())
        .filter(|v| v["op"] == names::OP_STRAY_PROC)
        .collect()
}

/// One line of `hc events --json` as hc (0.1.23) gives it: `params.terminal` is the terminal's address, and only a
/// `created` line names the terminal in `data.name` (the data of other types has no name, or another one: the
/// program in front for `foreground`).
pub fn hc_event(address: &str, kind: &str, data: serde_json::Value) -> String {
    let mut line = serde_json::json!({"jsonrpc": "2.0", "method": "event",
        "params": {"seq": 2, "terminal": address, "type": kind}});
    line["params"]["data"] = data;
    line.to_string()
}

/// The `created` line of a live terminal: its address and name, and `status` (hc's status object, or null) from long
/// ago (`status_ms` 1), so the line names the terminal and its state never wins over a state the ledger has.
pub fn hc_created(address: &str, name: &str, status: serde_json::Value) -> String {
    let mut data =
        serde_json::json!({"address": address, "name": name, "state": "live", "status_ms": 1});
    data["status"] = status;
    hc_event(address, "created", data)
}
