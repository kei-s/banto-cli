//! The shared setup of the scenarios and the way a script is played. The setup is a throwaway HOME with the config
//! from `config.toml` at its default place, the fake hc, gh and claude, a test repository and its bare origin. The
//! test plays every role (banto, lead, worker, reviewer).
//!
//! - The config is read from `~/.config/banto/config.toml` only. The environment sets only the test hooks (where the
//!   fakes are, the VERIFY shell, the load gate, the wait of the hc start check), and the state root is the default under HOME, as in real use.
//! - `bnt` makes the lead, worker and reviewer terminals with a `run` of the fake hc. Their commands run with the
//!   `BANTO_*` variables and `--cwd` of that run, as the launched claude would, and are bound by the real SessionStart
//!   hook.
//! - When the phase of `bnt next` is not the expected one, or a command exits non-zero, the test fails with that
//!   `bnt next` output and the output of the last command.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common::*;
use banto_cli::agent::claude;
use banto_cli::names;

const CONFIG: &str = include_str!("config.toml");
const FAKE_GH: &str = include_str!("../common/fake-gh.sh");
/// The test repository, under HOME where a user keeps one.
const REPO_REL: &str = "src/github.com/example/app";
const BANTO_TERM: &str = "term-banto";
pub const BANTO_SID: &str = "session-banto";

/// Whose `bnt next` is read and who runs the command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Who {
    Banto,
    Lead,
    Worker(&'static str),
    Reviewer(&'static str),
}

/// A terminal that `bnt` made with a `run` of the fake hc (the launched claude).
struct Agent {
    term: String,
    cwd: PathBuf,
    /// the `BANTO_*` variables after `env` in the run
    env: Vec<(String, String)>,
    sid: String,
}

/// One step of a script: check that the phase of `who`'s `bnt next` is `phase`, then run `act`.
pub struct Step {
    pub name: &'static str,
    pub who: Who,
    pub phase: &'static str,
    pub act: fn(&mut World),
}

pub struct World {
    pub s: Sandbox,
    agents: BTreeMap<Who, Agent>,
    /// the current step, for the failure output
    step: &'static str,
    who: Who,
    /// the last command and its output
    last: Option<(String, Out)>,
    /// values passed between steps (the final's ID and the like)
    pub vars: BTreeMap<&'static str, String>,
}

fn git_dir() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .find(|d| d.join("git").is_file())
        .expect("git is on PATH")
}

pub fn path_var() -> String {
    format!("{}:/usr/bin:/bin", git_dir().display())
}

fn fmt_out(o: &Out) -> String {
    format!(
        "exit {}\nstdout:\n{}\nstderr:\n{}",
        o.code, o.stdout, o.stderr
    )
}

/// The phase name of `Phase: <name> (…)` (names::PHASE_MARK).
fn phase_of(next: &str) -> Option<&str> {
    let l = next.lines().next()?.strip_prefix(names::PHASE_MARK)?;
    Some(l.split(" (").next().unwrap_or(l).trim())
}

impl World {
    /// The config, the fakes, the repository (one commit on main, pushed to a bare origin) and a registered banto.
    pub fn new() -> World {
        let s = Sandbox::new();
        s.write_config(CONFIG);
        s.hc();
        let gh = s.dir.join("fake-gh");
        std::fs::write(&gh, FAKE_GH).unwrap();
        make_executable(&gh);
        std::fs::create_dir_all(s.dir.join("gh")).unwrap();
        let claude = s.dir.join("claude");
        std::fs::write(&claude, "#!/bin/sh\nexit 0\n").unwrap();
        make_executable(&claude);
        let mut w = World {
            s,
            agents: BTreeMap::new(),
            step: "setup",
            who: Who::Banto,
            last: None,
            vars: BTreeMap::new(),
        };
        let repo = w.repo();
        let origin = w.origin();
        init_repo(&w.s.dir, &path_var(), &repo, "main");
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        w.git(&repo, &["add", "."]);
        w.git(&repo, &["commit", "-q", "-m", "init"]);
        w.git(
            &w.s.dir.clone(),
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "main",
                &origin.display().to_string(),
            ],
        );
        w.git(
            &repo,
            &["remote", "add", "origin", &origin.display().to_string()],
        );
        w.git(&repo, &["push", "-q", "origin", "main"]);
        w.bnt(Who::Banto, &["banto", "register"], None);
        w
    }

    pub fn repo(&self) -> PathBuf {
        self.s.dir.join(REPO_REL)
    }

    pub fn origin(&self) -> PathBuf {
        self.s.dir.join("origin.git")
    }

    /// The state root (the default under HOME).
    pub fn root(&self) -> PathBuf {
        self.s.dir.join(names::STATE_ROOT_REL)
    }

    /// The job name (`BANTO_JOB` of the lead's terminal).
    pub fn job(&self) -> String {
        self.agent_env(&Who::Lead, "JOB")
            .unwrap_or_else(|| self.fail("no lead yet (no job name)"))
    }

    /// The job's workplace (`jobs/<job>`).
    pub fn job_dir(&self) -> PathBuf {
        self.root().join(names::JOBS_DIR).join(self.job())
    }

    /// The cwd of a role's terminal (a task's worktree for a worker or reviewer).
    pub fn cwd(&self, who: &Who) -> PathBuf {
        match self.agents.get(who) {
            Some(a) => a.cwd.clone(),
            None => self.repo(),
        }
    }

    /// The root of the conversation records (under the test HOME).
    fn projects_dir(&self) -> PathBuf {
        self.s.dir.join(claude::PROJECTS_REL)
    }

    /// Puts a fake conversation record of `who` where Claude Code keeps it:
    /// `<root>/<cwd with every non-alphanumeric character as -><sessionId>.jsonl`.
    pub fn write_transcript(&self, who: &Who, lines: &[&str]) {
        let a = self
            .agents
            .get(who)
            .unwrap_or_else(|| self.fail(&format!("no terminal of {who:?} yet")));
        let name: String = a
            .cwd
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let d = self.projects_dir().join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(format!("{}.jsonl", a.sid)), lines.join("\n") + "\n").unwrap();
    }

    fn agent_env(&self, who: &Who, key: &str) -> Option<String> {
        let k = names::env_var(key);
        self.agents
            .get(who)?
            .env
            .iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| v.clone())
    }

    /// `bnt` from env_clear with only the test hooks; the settings come from config.toml.
    fn base(&self, cwd: &Path) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_bnt"));
        c.env_clear()
            .current_dir(cwd)
            .env("HOME", &self.s.dir)
            .env("TZ", TEST_TZ)
            .env("PATH", path_var())
            // the load average of the machine must not change the result
            .env(names::env_var(names::LOAD_MAX), "1000000")
            // a fake hc slowed by the load of the machine must not fail the start check (as in Sandbox::cmd)
            .env(names::env_var(names::HC_CHECK_TIMEOUT_MS), "30000")
            // SETUP and VERIFY run in bash (the default /bin/zsh is not on every machine)
            .env(names::env_var("SHELL"), "/bin/bash")
            // the fake conversation records are under the test HOME (`write_transcript`)
            .env(names::env_var(claude::PROJECTS_DIR), self.projects_dir());
        use_tool(&mut c, Tool::Hc, self.s.dir.join("hc"));
        use_tool(&mut c, Tool::Gh, self.s.dir.join("fake-gh"));
        use_tool(&mut c, Tool::Claude, self.s.dir.join("claude"));
        use_tool(&mut c, Tool::HerdrApp, self.s.dir.join("no-herdr-app"));
        no_ident_guess(&mut c);
        c
    }

    fn cmd_of(&self, who: &Who) -> Command {
        let mut c = self.base(&self.cwd(who));
        match who {
            Who::Banto => {
                c.env("HC_TERMINAL_ID", BANTO_TERM)
                    .env("CLAUDE_CODE_SESSION_ID", BANTO_SID);
            }
            Who::Lead | Who::Worker(_) | Who::Reviewer(_) => {
                let a = self
                    .agents
                    .get(who)
                    .unwrap_or_else(|| self.fail(&format!("no terminal of {who:?} yet")));
                c.envs(a.env.iter().map(|(k, v)| (k, v)))
                    .env("HC_TERMINAL_ID", &a.term)
                    .env("CLAUDE_CODE_SESSION_ID", &a.sid);
            }
        }
        c
    }

    /// Fails in the current step, with the phase at that time and the output of the last command.
    pub fn fail(&self, why: &str) -> ! {
        let next = self
            .try_next(&self.who)
            .map(|o| fmt_out(&o))
            .unwrap_or_else(|| "(cannot run next)".into());
        let last = match &self.last {
            Some((c, o)) => format!("{c}\n{}", fmt_out(o)),
            None => "(none yet)".into(),
        };
        panic!(
            "stopped at step \"{}\": {why}\n\n--- phase at that time (bnt next of {:?}) ---\n{next}\n\n--- last command ---\n{last}",
            self.step, self.who
        );
    }

    fn try_next(&self, who: &Who) -> Option<Out> {
        if *who != Who::Banto && !self.agents.contains_key(who) {
            return None;
        }
        Some(run(self.cmd_of(who).arg("next"), None))
    }

    /// Runs `bnt` as `who` (fails on a non-zero exit).
    pub fn bnt(&mut self, who: Who, args: &[&str], stdin: Option<&str>) -> Out {
        let o = run(self.cmd_of(&who).args(args), stdin);
        self.last = Some((format!("{who:?}: bnt {}", args.join(" ")), clone(&o)));
        if o.code != 0 {
            self.fail(&format!("bnt {} exited {}", args.join(" "), o.code));
        }
        o
    }

    /// A git run by the test itself (the ident comes from the repository's local config).
    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        git_in(&self.s.dir, &path_var(), cwd, args)
    }

    /// Takes the terminal of the last `run` of the fake hc as `who` and binds it with the real SessionStart hook.
    pub fn boot(&mut self, who: Who) {
        let n = (0..)
            .take_while(|i| self.s.dir.join(format!("hc-run.{i}.args")).exists())
            .count();
        if n == 0 {
            self.fail("hc run was not called");
        }
        let args: Vec<String> =
            std::fs::read_to_string(self.s.dir.join(format!("hc-run.{}.args", n - 1)))
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect();
        let after = |flag: &str| {
            args.windows(2)
                .find(|w| w[0] == flag)
                .map(|w| w[1].clone())
                .unwrap_or_else(|| self.fail(&format!("no {flag} in hc run: {args:?}")))
        };
        let term = after("--name");
        let cwd = PathBuf::from(after("--cwd"));
        let prefix = names::env_var("");
        let env: Vec<(String, String)> = args
            .iter()
            .skip_while(|a| *a != "env")
            .filter_map(|a| a.split_once('='))
            .filter(|(k, _)| k.starts_with(&prefix))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let sid = format!("session-{term}");
        let a = Agent {
            term,
            cwd,
            env,
            sid,
        };
        let mut c = self.base(&a.cwd);
        c.envs(a.env.iter().map(|(k, v)| (k, v)))
            .env("HC_TERMINAL_ID", &a.term)
            .args(["hook", "session-start"]);
        let body = format!(r#"{{"session_id":"{}","source":"startup"}}"#, a.sid);
        self.agents.insert(who, a);
        let o = run(&mut c, Some(&body));
        self.last = Some((format!("{who:?}: bnt hook session-start"), clone(&o)));
        if o.code != 0 {
            self.fail("the SessionStart hook exited non-zero");
        }
    }
}

fn clone(o: &Out) -> Out {
    Out {
        code: o.code,
        stdout: o.stdout.clone(),
        stderr: o.stderr.clone(),
    }
}

/// Plays a script from the top.
pub fn play(w: &mut World, steps: &[Step]) {
    for st in steps {
        w.step = st.name;
        w.who = st.who;
        let Some(n) = w.try_next(&st.who) else {
            w.fail(&format!("no terminal of {:?} yet", st.who));
        };
        if n.code != 0 {
            w.fail(&format!("bnt next exited {}", n.code));
        }
        if phase_of(&n.stdout) != Some(st.phase) {
            w.fail(&format!("the phase is not {}", st.phase));
        }
        (st.act)(w);
    }
}
