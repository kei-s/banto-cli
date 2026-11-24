//! Shared parts of the integration tests. Every command starts from `Command::env_clear()` with a throwaway HOME and
//! state root, and external tools are fakes ([`Tool`]).
//! Each test binary compiles this module and uses a different part of it, so `#[allow(dead_code)]` is on each helper
//! that some binary leaves unused (not on the whole module). A helper no binary uses is deleted.

pub mod fakehost;

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use banto_cli::names;

#[allow(dead_code)]
pub const JOB: &str = "20261116-demo-x";
/// The TZ of the `bnt` children. `env_clear` drops TZ, and then macOS falls back to /etc/localtime while CI's ubuntu
/// uses UTC. Expected times are written in this zone; build time strings in a test with [`TEST_TZ_OFFSET_MS`].
const TEST_TZ: &str = "Asia/Tokyo";
#[allow(dead_code)]
pub const TEST_TZ_OFFSET_MS: i64 = 9 * 3600 * 1000;
#[allow(dead_code)]
pub const BIND: &str = "bind-lead-0001";
#[allow(dead_code)]
pub const SID: &str = "session-lead-1";
#[allow(dead_code)]
pub const BANTO_TERM: &str = "term-banto-1";
/// The banto's claude session (`bnt banto register` stores it and the watcher compares it).
#[allow(dead_code)]
pub const BANTO_SID: &str = "session-banto-1";

static SEQ: AtomicU32 = AtomicU32::new(0);

/// How long to watch for "does not wake" after the watcher subscribed to hc events. On the first events line the
/// watcher reads the ledger again and, if it wakes, waits the settle time (100 ms in tests) and exits 2; this is long
/// enough for that one round.
const QUIET_AFTER_LISTEN_MS: u64 = 600;

/// The external tools that tests replace with fakes. [`Tool::var`] is the one place that names the environment
/// variable through which `bnt` finds each of them.
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub enum Tool {
    Hc,
    Gh,
    Claude,
    HerdrApp,
    SdkHost,
}

impl Tool {
    pub fn var(self) -> String {
        names::env_var(match self {
            Tool::Hc => names::HC_BIN,
            Tool::Gh => "GH_BIN",
            Tool::Claude => "CLAUDE_BIN",
            Tool::HerdrApp => "HERDR_APP_BIN",
            Tool::SdkHost => "SDK_HOST_BIN",
        })
    }
}

/// Points a command at a fake tool.
#[allow(dead_code)]
pub fn use_tool(c: &mut Command, tool: Tool, path: impl AsRef<OsStr>) -> &mut Command {
    c.env(tool.var(), path)
}

#[allow(dead_code)]
pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[allow(dead_code)]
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
fn no_ident_guess(c: &mut Command) -> &mut Command {
    c.env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "user.useConfigOnly")
        .env("GIT_CONFIG_VALUE_0", "true")
}

/// A git run directly by a test (HOME and PATH only, no system config, no guessed ident).
fn git_cmd(home: &Path, path: &str) -> Command {
    let mut c = Command::new("git");
    c.env_clear()
        .env("HOME", home)
        .env("PATH", path)
        .env("GIT_CONFIG_NOSYSTEM", "1");
    no_ident_guess(&mut c);
    c
}

/// Runs `git -C <dir> <args…>`, checks that it passed and returns stdout without surrounding spaces.
#[allow(dead_code)]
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
#[allow(dead_code)]
pub fn init_repo(home: &Path, path: &str, dir: &Path, branch: &str) {
    std::fs::create_dir_all(dir).unwrap();
    git_in(home, path, dir, &["init", "-q", "-b", branch]);
    git_in(home, path, dir, &["config", "user.name", GIT_NAME]);
    git_in(home, path, dir, &["config", "user.email", GIT_EMAIL]);
}

pub struct Sandbox {
    pub dir: PathBuf,
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[allow(dead_code)]
impl Sandbox {
    pub fn new() -> Sandbox {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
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
        // Paths that do not exist, so a test that forgets its fake cannot fall through to the real gh or Herdr on PATH
        use_tool(&mut c, Tool::Gh, self.dir.join("no-gh"));
        use_tool(&mut c, Tool::HerdrApp, self.dir.join("no-herdr-app"));
        // A claude that knows only the plugin commands, so doctor and sync-settings never run the real `claude plugin`
        use_tool(&mut c, Tool::Claude, self.dir.join(DEFAULT_FAKE_CLAUDE));
        // The load gate and the lead limit depend on the machine by default; tests of them override these
        c.env(names::env_var(names::LOAD_MAX), "1000000");
        c.env(names::env_var("MAX_LEADS"), "4");
        no_ident_guess(&mut c);
        c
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

/// The fake herdr-app. `ls` lists the tabs in `<dir>/herdr-tabs` (the fake hc's `run` adds one when it gets both
/// Herdr labels); `do …` appends its arguments to `herdr-calls.log`.
#[allow(dead_code)]
pub const FAKE_HERDR_APP: &str = include_str!("fake-herdr-app.sh");

/// The fake hc (send, get, events and the rest; the states it knows are listed in fake-hc.sh). The fakes find their
/// directory from their own path and do not embed the Sandbox path: macOS checks a new executable by its content on
/// the first exec, so a script whose text changed with every test would wait about 0.2 s each time.
#[allow(dead_code)]
pub const FAKE_HC: &str = include_str!("fake-hc.sh");

#[allow(dead_code)]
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

    /// Puts the fake herdr-app ([`FAKE_HERDR_APP`]) and returns its path.
    pub fn herdr_app(&self) -> PathBuf {
        let path = self.dir.join("herdr-app");
        std::fs::write(&path, FAKE_HERDR_APP).unwrap();
        make_executable(&path);
        path
    }

    fn config_path(&self) -> PathBuf {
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

    /// Points the command at the fake hc ([`Sandbox::hc`]).
    pub fn with_hc<'a>(&self, c: &'a mut Command) -> &'a mut Command {
        use_tool(c, Tool::Hc, self.dir.join("hc"))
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

    /// The text now in a terminal's input box (None when there is none).
    pub fn input(&self, term: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join("hc-input").join(term)).ok()
    }

    /// Sets a terminal's status word for the fake hc.
    pub fn set_status(&self, term: &str, word: &str) {
        swap_in(&self.dir.join("hc-status"), term, word);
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
            "tool_name": names::ASK_TOOL, "tool_use_id": "toolu_test",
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
fn swap_in(dir: &Path, name: &str, body: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, body).unwrap();
    std::fs::rename(&tmp, dir.join(name)).unwrap();
}

/// A child process (the watcher) that is killed when dropped.
#[allow(dead_code)]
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

#[allow(dead_code)]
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
fn write_stdin(child: &mut std::process::Child, body: &str) {
    let mut i = child.stdin.take().expect("stdin is piped");
    match i.write_all(body.as_bytes()) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
        Err(e) => panic!("cannot write stdin: {e}"),
    }
}

#[allow(dead_code)]
pub fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut perm = std::fs::metadata(p).unwrap().permissions();
    perm.set_mode(0o755);
    std::fs::set_permissions(p, perm).unwrap();
}

/// Runs the command; stdin is null when `stdin` is None (a command that takes no body).
#[allow(dead_code)]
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
#[allow(dead_code)]
pub fn decisions_body(n: usize, history: bool) -> String {
    let mut s = String::from("Background\n\n");
    for i in 1..=n {
        s.push_str(&format!(
            "## Decision {i}: Title{i}\n- Decide: what\n- Options: Plan A / Plan B / Plan C\n- Recommend: Plan A\n- Why: fast\n- If not chosen: go with Plan A\n\n"
        ));
    }
    if history {
        s.push_str("## History\ntests passed\n");
    }
    s
}

/// The tools of the `--tools=a,b` argument of claude (one argument; empty when there is none).
#[allow(dead_code)]
pub fn tools_of(args: &[String]) -> Vec<String> {
    args.iter()
        .find_map(|a| a.strip_prefix("--tools="))
        .map(|t| t.split(',').map(str::to_string).collect())
        .unwrap_or_default()
}

/// Fixes the load gate (load average and free space for the worktree) through the test switches. `load` is the load
/// average (not a number = cannot be read), `need_mb` the free space a worktree needs. The limit is fixed at 20
/// because the default comes from the CPU count.
#[allow(dead_code)]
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
            format!("{}@{}\n", names::PLUGIN_NAME, names::PLUGIN_MARKETPLACE),
        )
        .unwrap();
    }
    p
}

/// Sets the claude pid of terminal `term` in the ledger (the value session-start stores), to point it at a fake.
#[allow(dead_code)]
pub fn set_term_pid(s: &Sandbox, term: &str, pid: u32) {
    s.db()
        .execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            rusqlite::params![format!("term_pid:{term}"), pid.to_string()],
        )
        .unwrap();
}
