//! How outside commands (git, gh) are started, and their time limits ([`run_ext`]).

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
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
    crate::verify::new_session(&mut cmd);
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
    // The reader threads send what they read. If a grandchild keeps stdout or stderr open, receiving stops at the deadline
    // instead of waiting in join (threads still running after a timeout are left behind).
    let (tx, rx) = std::sync::mpsc::channel::<(bool, Vec<u8>)>();
    let reader = |pipe: Option<Box<dyn Read + Send>>, is_out: bool| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut s = Vec::new();
            if let Some(mut o) = pipe {
                let _ = o.read_to_end(&mut s);
            }
            let _ = tx.send((is_out, s));
        });
    };
    reader(
        child
            .stdout
            .take()
            .map(|o| Box::new(o) as Box<dyn Read + Send>),
        true,
    );
    reader(
        child
            .stderr
            .take()
            .map(|o| Box::new(o) as Box<dyn Read + Send>),
        false,
    );
    let timed_out = || {
        Fail::new(
            Code::External,
            format!(
                "{} {} did not return in {:?}",
                bin.display(),
                args.first().copied().unwrap_or(""),
                timeout
            ),
            "check the network and credentials, then run the same command again",
        )
    };
    let start = Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if start.elapsed() > timeout {
            crate::verify::stop_tree(&mut child);
            return Err(timed_out());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    // the child ended; wait for the output up to the limit (at least 1 second, for a child that ended just at the limit)
    let deadline = (start + timeout).max(Instant::now() + Duration::from_secs(1));
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    for _ in 0..2 {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((true, s)) => stdout = s,
            Ok((false, s)) => stderr = s,
            Err(_) => {
                // a grandchild still holds the output: stop the whole group
                crate::verify::stop_group(child.id());
                return Err(timed_out());
            }
        }
    }
    Ok(Ran {
        code: status.code(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}
