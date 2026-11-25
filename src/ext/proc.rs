//! How outside commands (git, gh) are started, and their time limits ([`run_ext`]); the wait with a time limit that hc and
//! claude use too ([`wait_limited`]).

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::env::Env;
use crate::error::{Code, Fail, Res};

/// The git time limit. The environment and the config are read once per process (neither changes while it runs).
pub fn git_timeout() -> Duration {
    static T: OnceLock<u64> = OnceLock::new();
    Duration::from_secs(*T.get_or_init(|| {
        let env = Env::from_process();
        crate::config::Config::load(&env).git_timeout_s(&env)
    }))
}

/// The gh time limit (read once, like [`git_timeout`]).
pub fn gh_timeout() -> Duration {
    static T: OnceLock<u64> = OnceLock::new();
    Duration::from_secs(*T.get_or_init(|| {
        let env = Env::from_process();
        crate::config::Config::load(&env).gh_timeout_s(&env)
    }))
}

#[derive(Debug, Clone)]
pub struct Ran {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Ran {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }

    /// Why it failed: the last line of stderr, or the exit code.
    pub fn why(&self) -> String {
        self.stderr
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            // the stderr of gh and git is outside text (API errors): one line, cut at the limit
            .map(crate::external::inline)
            .unwrap_or_else(|| format!("exit {:?}", self.code))
    }
}

/// Runs an outside command in cwd (stopped with exit 13 past the limit). A nonzero exit is still Ok.
pub fn run_ext(bin: &Path, args: &[&str], cwd: &Path, timeout: Duration) -> Res<Ran> {
    run_ext_without(bin, args, cwd, timeout, |_| false)
}

/// Like [`run_ext`], but the variables matched by `strip` are not passed to the child (SETUP gets no role or binding).
pub fn run_ext_without(
    bin: &Path,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
    strip: impl Fn(&str) -> bool,
) -> Res<Ran> {
    let mut cmd = Command::new(bin);
    for (k, _) in std::env::vars_os() {
        if let Some(k) = k.to_str()
            && strip(k)
        {
            cmd.env_remove(k);
        }
    }
    // a new session, so that on a timeout the whole group, grandchildren too, can be stopped (as verify does)
    crate::sys::new_session(&mut cmd);
    let mut child = cmd
        .args(args)
        .current_dir(cwd)
        // so that a push does not stop to ask for credentials on the terminal
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            Fail::new(
                Code::External,
                format!("cannot start {}: {e}", bin.display()),
                format!("check where {} is and that it is executable", bin.display()),
            )
        })?;
    let Some(e) = wait_limited(&mut child, timeout, Stop::Tree, usize::MAX)? else {
        return Err(Fail::new(
            Code::External,
            format!(
                "{} {} did not return in {:?}",
                bin.display(),
                args.first().copied().unwrap_or(""),
                timeout
            ),
            "check the network and credentials, then run the same command again",
        ));
    };
    Ok(Ran {
        code: e.status.code(),
        stdout: String::from_utf8_lossy(&e.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&e.stderr).into_owned(),
    })
}

/// How a child past its time limit is stopped ([`wait_limited`]).
#[derive(Debug, Clone, Copy)]
pub enum Stop {
    /// Kill the child only (it runs in the caller's group). After it ends, its output is read to the end.
    Child,
    /// The child was started with [`crate::sys::new_session`]: stop it and its group ([`crate::sys::stop_tree`]). After
    /// it ends, its output is waited for up to the limit (at least 1 second, for a child that ended just at the limit); a
    /// grandchild that still holds it is stopped with the group, and that counts as past the limit.
    Tree,
}

/// What a child left when it ended within its limit ([`wait_limited`]).
#[derive(Debug)]
pub struct Ended {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Waits for `child` up to `limit` while other threads read its stdout and stderr (at most `cap` bytes each; the rest
/// is read and dropped, so the child never blocks on a full pipe). None when it went past the limit (it is stopped as
/// `stop` says).
pub fn wait_limited(
    child: &mut Child,
    limit: Duration,
    stop: Stop,
    cap: usize,
) -> std::io::Result<Option<Ended>> {
    // The reader threads send what they read. If a grandchild keeps stdout or stderr open, receiving stops at the deadline
    // instead of waiting in join (threads still running after a timeout are left behind).
    let (tx, rx) = std::sync::mpsc::channel::<(bool, Vec<u8>)>();
    read_into(&tx, child.stdout.take(), true, cap);
    read_into(&tx, child.stderr.take(), false, cap);
    drop(tx);
    let start = Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if start.elapsed() > limit {
            match stop {
                Stop::Child => {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                Stop::Tree => crate::sys::stop_tree(child),
            }
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let deadline = (start + limit).max(Instant::now() + Duration::from_secs(1));
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    for _ in 0..2 {
        let got = match stop {
            Stop::Child => rx.recv().ok(),
            Stop::Tree => rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .ok(),
        };
        match (got, stop) {
            (Some((true, s)), _) => stdout = s,
            (Some((false, s)), _) => stderr = s,
            // a reader thread that ended without sending (it panicked): what it read is lost
            (None, Stop::Child) => break,
            (None, Stop::Tree) => {
                crate::sys::stop_group(child.id());
                return Ok(None);
            }
        }
    }
    Ok(Some(Ended {
        status,
        stdout,
        stderr,
    }))
}

/// Reads `pipe` to its end on a thread of its own, keeps at most `cap` bytes, and sends them with `is_out`.
fn read_into(
    tx: &std::sync::mpsc::Sender<(bool, Vec<u8>)>,
    pipe: Option<impl Read + Send + 'static>,
    is_out: bool,
    cap: usize,
) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(mut o) = pipe {
            let mut buf = [0u8; 4096];
            while let Ok(n) = o.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let room = cap.saturating_sub(s.len());
                s.extend_from_slice(&buf[..n.min(room)]);
            }
        }
        let _ = tx.send((is_out, s));
    });
}
