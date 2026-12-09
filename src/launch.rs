//! Starts a role's agent session in an hc terminal (start, reopen; worker and reviewer use it too).
//!
//! The start command gets `env BANTO_ROLE=… BANTO_JOB=… BANTO_TASK=… BANTO_BIND=<32 random hex digits>` and the
//! agent's own variables and arguments ([`crate::agent`]), and the terminal gets the labels `banto.role`, `banto.job` and
//! `banto.task`. The agent is called by its absolute path.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::agent::{self, AgentKind};
use crate::config;
use crate::context::Role;
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::hc;
use crate::names::{self, BIN};

#[derive(Debug, Clone)]
pub struct Launch {
    /// the agent that runs the role
    pub agent: AgentKind,
    /// the terminal name ([`crate::context::JobTerm::name`], or the name in terms for a job opened before it)
    pub term: String,
    pub role: Role,
    pub job: String,
    pub bind: String,
    pub cwd: PathBuf,
    pub model: String,
    /// the start text (the agent's first input)
    pub prompt: String,
    pub add_dirs: Vec<PathBuf>,
    /// where it shows in the Herdr app, which is optional (without it, no labels: it does not show)
    pub herdr: Option<HerdrTab>,
    /// when the job may use MCP (`start --mcp`), `--strict-mcp-config` is not added
    pub mcp: bool,
    /// when the job may use the web (`start --web`), the web tools are added ([`agent::role_args`])
    pub web: bool,
    /// a job that makes things (`start --artifact`): only the lead gets the artifact tools and starts so that the
    /// Claude Docs connector is visible ([`agent::role_args`]). No effect on workers, reviewers or judge conversations
    pub artifact: bool,
    /// the saved session this launch continues ([`Resume`]); None starts a new session
    pub resume: Option<Resume>,
}

/// A launch that continues the saved session of a role whose agent died ([`start_role`]).
#[derive(Debug, Clone)]
pub struct Resume {
    /// the session ID (its bind is marked for it, [`crate::context::mark_resume`])
    pub sid: String,
    /// the first input of the resumed session ([`resume_prompt`]); the launch's own prompt is for a fresh start
    pub prompt: String,
}

/// Whether a role whose agent died continues its saved session (`bnt worker --fresh` always starts a new one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    Resume,
    Fresh,
}

/// How [`start_role`] started the role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Started {
    /// a new session
    Fresh,
    /// the saved session goes on
    Resumed(String),
    /// the resume of the saved session did not start (why), so a new session was started
    FreshAfterResume { sid: String, why: String },
}

impl Started {
    /// The line for the output, when the start was not a plain fresh one.
    pub fn line(&self) -> Option<String> {
        match self {
            Started::Fresh => None,
            Started::Resumed(sid) => Some(format!(
                "Resumed: session {sid} goes on in the new terminal (its agent had stopped)"
            )),
            Started::FreshAfterResume { sid, why } => Some(format!(
                "Could not resume session {sid} ({why}): started a new session"
            )),
        }
    }
}

impl Launch {
    /// What [`crate::workers::wait_started`] needs to look for the SessionStart binding of this launch
    pub fn boot(&self) -> crate::workers::Boot<'_> {
        crate::workers::Boot {
            job: &self.job,
            role: self.role.kind(),
            term: &self.term,
            bind: &self.bind,
            agent: self.agent,
            cwd: &self.cwd,
            resume: self.resume.is_some(),
        }
    }
}

/// Where it goes in the Herdr app, when it runs (optional; the terminal gets the labels `herdr.space` and `herdr.tab`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HerdrTab {
    pub space: String,
    pub tab: String,
    /// the tab name after the start (the lead's name for a lead; the workers tab `<lead name>-workers` for workers and
    /// reviewers)
    pub rename: Option<String>,
}

/// The default wait for the tab to show in `herdr-app ls` (`BANTO_HERDR_TAB_WAIT_MS`).
pub const HERDR_TAB_WAIT_MS: u64 = 10_000;
/// The longest interval of the wait.
const HERDR_TAB_POLL_MS: u64 = 1_000;
/// The limit of one herdr-app call.
const HERDR_APP_TIMEOUT: Duration = Duration::from_secs(3);

/// Reads herdr.space and herdr.tab from the terminal's labels (`hc get <t> --json`); (None, None) when it cannot.
fn herdr_labels_of(hc_path: &Path, term: &str) -> (Option<String>, Option<String>) {
    let Ok(c) = hc::get_json(hc_path, term) else {
        return (None, None);
    };
    if c.code != Some(0) {
        return (None, None);
    }
    let Some(v) = c.json() else {
        return (None, None);
    };
    let get = |k: &str| {
        v.get("labels")
            .and_then(|l| l.get(k))
            .and_then(|x| x.as_str())
            .filter(|x| !x.is_empty())
            .map(str::to_string)
    };
    (get(names::HERDR_SPACE_LABEL), get(names::HERDR_TAB_LABEL))
}

/// Where a lead goes: a new tab named after the lead (`tbbanto-<lead name>-<epoch seconds>`) in the herdr.space of the
/// banto's terminal that called it (`HC_TERMINAL_ID`, else the banto in the ledger). None when the space is not known
/// (it only does not show).
pub fn lead_herdr(
    env: &Env,
    hc_path: &Path,
    banto_term: Option<&str>,
    short: &str,
) -> Option<HerdrTab> {
    let me = env.get(crate::env::HC_TERMINAL_VAR).or(banto_term)?;
    let space = herdr_labels_of(hc_path, me).0?;
    let secs = crate::timefmt::now_ms() / 1000;
    Some(HerdrTab {
        space,
        tab: format!("{}{short}-{secs}", names::HERDR_TAB_PREFIX),
        rename: Some(short.to_string()),
    })
}

/// Where an SDK banto goes: a new tab named after the terminal (`tbbanto-<terminal name>`, named
/// [`names::BANTO_TAB_NAME`]) in the herdr.space of the current banto's terminal in the ledger (only when that cannot be
/// read, no terminal or no labels, the space of `HC_TERMINAL_ID`, the terminal that ran it). None when neither is known
/// (it only does not show).
pub fn banto_herdr(
    env: &Env,
    hc_path: &Path,
    banto_term: Option<&str>,
    term: &str,
) -> Option<HerdrTab> {
    let space = [banto_term, env.get(crate::env::HC_TERMINAL_VAR)]
        .into_iter()
        .flatten()
        .find_map(|t| herdr_labels_of(hc_path, t).0)?;
    Some(HerdrTab {
        space,
        tab: format!("{}{term}", names::HERDR_TAB_PREFIX),
        rename: Some(names::BANTO_TAB_NAME.to_string()),
    })
}

/// Names the tab after the start (only with rename; the same as after [`launch`]).
pub fn rename_herdr_tab(env: &Env, h: &HerdrTab) {
    if let Some(name) = &h.rename {
        rename_tab(env, &h.tab, name);
    }
}

/// Where workers and reviewers go: the workers tab in the lead's space (`<lead's tab>-workers`, named
/// `<short>-workers`; one per job; only when the lead's terminal has both space and tab). It is apart from the lead's tab because
/// The Herdr app's tab.close ends every terminal in the tab whatever their parents, so closing the lead's tab would take the
/// workers with it.
pub fn worker_herdr(hc_path: &Path, lead_term: &str, short: &str) -> Option<HerdrTab> {
    match herdr_labels_of(hc_path, lead_term) {
        (Some(space), Some(tab)) => Some(HerdrTab {
            space,
            tab: format!("{tab}{}", names::HERDR_WORKERS_TAB_SUFFIX),
            rename: Some(format!("{short}{}", names::HERDR_WORKERS_TAB_SUFFIX)),
        }),
        _ => None,
    }
}

/// The absolute path of herdr-app (`BANTO_HERDR_APP_BIN`, else herdr-app on PATH); None when there is none.
fn herdr_app_bin(env: &Env) -> Option<PathBuf> {
    if let Some(p) = env.banto("HERDR_APP_BIN") {
        let p = PathBuf::from(p);
        return (p.is_absolute() && p.is_file()).then_some(p);
    }
    std::env::split_paths(env.get("PATH")?)
        .map(|d| d.join(names::HERDR_APP))
        .find(|p| p.is_absolute() && p.is_file())
}

/// Whether the JSON of `herdr-app ls` has the tab ID.
fn ls_has_tab(stdout: &str, tab: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(stdout.trim()) else {
        return false;
    };
    v.get("spaces")
        .and_then(|s| s.as_array())
        .into_iter()
        .flatten()
        .filter_map(|sp| sp.get("tabs").and_then(|t| t.as_array()))
        .flatten()
        .any(|t| t.get("id").and_then(|i| i.as_str()) == Some(tab))
}

/// Waits until the tab shows in `herdr-app ls`, then names it. No herdr-app, a failure or a timeout: it goes on quietly.
fn rename_tab(env: &Env, tab: &str, name: &str) {
    let Some(app) = herdr_app_bin(env) else {
        return;
    };
    let wait = Duration::from_millis(
        env.banto("HERDR_TAB_WAIT_MS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(HERDR_TAB_WAIT_MS),
    );
    let poll = Duration::from_millis(HERDR_TAB_POLL_MS).min(wait.max(Duration::from_millis(1)));
    let start = Instant::now();
    loop {
        if let Ok(c) = hc::call(&app, &["ls"], HERDR_APP_TIMEOUT)
            && c.code == Some(0)
            && ls_has_tab(&c.stdout, tab)
        {
            let _ = hc::call(
                &app,
                &["do", "tab.rename", "--id", tab, "--name", name],
                HERDR_APP_TIMEOUT,
            );
            return;
        }
        if start.elapsed() + poll > wait {
            return;
        }
        std::thread::sleep(poll);
    }
}

/// A bind (32 random hex digits), read from /dev/urandom (no new dependency).
pub fn new_bind() -> Res<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// The job's workspace (`<root>/jobs/<job>`).
pub fn job_dir(root: &Path, name: &str) -> PathBuf {
    root.join(names::JOBS_DIR).join(name)
}

/// Makes the briefs and reports of the workspace.
pub fn make_job_dir(root: &Path, name: &str) -> Res<PathBuf> {
    let d = job_dir(root, name);
    std::fs::create_dir_all(d.join(names::BRIEFS_DIR))?;
    std::fs::create_dir_all(d.join("reports"))?;
    Ok(d)
}

/// The `--add-dir` folders of a lead: the job folder, the shipped docs, and the project records folder
/// (`projects/<project>/`, made here when missing so Claude Code takes the flag and the lead may write the first
/// record) so the lead reads the records without a prompt. A job with no project gets no records folder.
pub fn lead_add_dirs(
    root: &Path,
    home: &Path,
    job_dir: PathBuf,
    project: &str,
) -> Res<Vec<PathBuf>> {
    let mut dirs = vec![job_dir, home.join(names::DOCS_DIR_REL)];
    if let Some(p) = crate::records::ProjectRecords::of(root, project) {
        std::fs::create_dir_all(&p.dir)?;
        dirs.push(p.dir);
    }
    Ok(dirs)
}

/// The `hc run` arguments of a role terminal: [`hc_run_head`], the agent at `bin` with the start text, and the agent's
/// arguments ([`agent::role_args`]).
pub fn hc_run_args(env: &Env, l: &Launch, bin: &Path) -> Res<Vec<String>> {
    let mut a = hc_run_head(env, l);
    a.push(bin.display().to_string());
    match &l.resume {
        Some(r) => {
            a.extend(agent::resume_args(l.agent, &r.sid));
            a.push(r.prompt.clone());
        }
        None => a.push(l.prompt.clone()),
    }
    a.extend(agent::role_args(l.agent, env, l)?);
    Ok(a)
}

/// The `hc run` arguments before the agent (the terminal name, cwd, labels, `--`, the start shell, `env` and the role's
/// variables). A lead started in an SDK host ([`crate::sdk::launch_lead_host`]) uses the same.
pub fn hc_run_head(env: &Env, l: &Launch) -> Vec<String> {
    let mut labels: Vec<(String, String)> = vec![
        (names::label("role"), l.role.kind().to_string()),
        (names::label("job"), l.job.clone()),
    ];
    if let Some(t) = l.role.task() {
        labels.push((names::label("task"), t.to_string()));
    }
    if let Some(h) = &l.herdr {
        labels.push((names::HERDR_SPACE_LABEL.to_string(), h.space.clone()));
        labels.push((names::HERDR_TAB_LABEL.to_string(), h.tab.clone()));
    }
    let mut a = hc::run_args(&l.term, &l.cwd, &labels, crate::shell::launch_head(env));
    a.extend([
        "env".into(),
        format!("{}={}", names::env_var("ROLE"), l.role.kind()),
        format!("{}={}", names::env_var("JOB"), l.job),
        // a lead has no task: set it empty, clearing the value inherited from the parent
        format!(
            "{}={}",
            names::env_var("TASK"),
            l.role.task().unwrap_or_default()
        ),
        format!("{}={}", names::env_var("BIND"), l.bind),
        // the kind of the agent in this terminal, for its hooks and Bash (agent::running)
        format!("{}={}", names::env_var(names::AGENT), l.agent),
    ]);
    // the overrides of the root and hc (tests, development) go to the child too, so that it sees the same ledger, and the
    // kind override, so that the roles it starts run on the same kind
    for k in [names::ROOT, "HC_BIN", names::AGENT_KIND] {
        if let Some(v) = env.banto(k) {
            a.push(format!("{}={v}", names::env_var(k)));
        }
    }
    // always pass the parent's result for the personal config (a path or none): another hc terminal does not inherit the
    // parent's XDG_CONFIG_HOME or BANTO_CONFIG
    a.push(format!(
        "{}={}",
        names::env_var(names::CONFIG),
        config::value_for_child(env)
    ));
    // turn off cargo's incremental builds (nothing piles up in the worktree's target)
    if let Some(v) = config::cargo_incremental_for_child_in(env, &l.cwd) {
        a.push(format!("{}={v}", names::CARGO_INCREMENTAL_VAR));
    }
    // the agent's own variables (after the role's)
    a.extend(agent::role_env(l.agent, env, &l.role));
    a
}

/// `bnt banto start` without `--sdk`: replaces this process with the banto's agent in the current terminal, in `cwd`,
/// with the agent's arguments ([`agent::terminal_banto_args`]) and the banto's variables ([`agent::role_env`]). The
/// variables reach only this agent, not the user's settings. A failed exec is exit 13.
pub fn exec_terminal_banto(env: &Env, cwd: &Path) -> Res<()> {
    use std::os::unix::process::CommandExt as _;
    let kind = agent::BANTO;
    let bin = agent::bin(kind, env)?;
    let mut c = std::process::Command::new(&bin);
    c.args(agent::terminal_banto_args(kind)?).current_dir(cwd);
    for kv in agent::role_env(kind, env, &Role::Banto) {
        if let Some((k, v)) = kv.split_once('=') {
            c.env(k, v);
        }
    }
    let e = c.exec();
    Err(Fail::new(
        crate::error::Code::External,
        format!("cannot start {}: {e}", bin.display()),
        format!(
            "check that {} runs, then run {BIN} banto start again",
            bin.display()
        ),
    ))
}

/// Starts it (`hc run --bg`); a failure is exit 13.
pub fn launch(env: &Env, hc_path: &Path, l: &Launch) -> Res<()> {
    let bin = agent::bin(l.agent, env)?;
    let args = hc_run_args(env, l, &bin)?;
    hc::run_bg(hc_path, &args)
        .map(|_| {
            if let Some(HerdrTab {
                tab,
                rename: Some(name),
                ..
            }) = &l.herdr
            {
                rename_tab(env, tab, name);
            }
        })
        .map_err(|f| {
            Fail::new(
                f.code,
                format!(
                    "cannot launch the {} terminal {}: {}",
                    l.role.kind(),
                    l.term,
                    f.msg
                ),
                format!(
                    "it is written in the ledger; {}, then relaunch with {BIN} reopen {}",
                    crate::hc::FIX_RUNNING,
                    l.job
                ),
            )
        })
}

/// Launches `la` ([`launch`]; its failure goes through `fix`) and waits until it runs
/// ([`crate::workers::wait_started`]). A resume (`la.resume`) counts as started only when its own session bound the
/// marked bind; when it does not (in time, or it runs in another permission mode), its terminal is stopped and removed,
/// and the role is launched again with a new bind and a new session. The normal launch waits as before.
pub fn start_role(
    env: &Env,
    l: &mut crate::ledger::Ledger,
    hc_path: &Path,
    la: &mut Launch,
    allow_trust: bool,
    fix: &dyn Fn(Fail) -> Fail,
) -> Res<(crate::workers::Answered, Started)> {
    launch(env, hc_path, la).map_err(fix)?;
    let first =
        crate::workers::wait_started(env, l, hc_path, &la.boot(), allow_trust, &la.add_dirs);
    let Some(r) = la.resume.take() else {
        return first.map(|a| (a, Started::Fresh));
    };
    let why = match first {
        Ok(a) => return Ok((a, Started::Resumed(r.sid))),
        Err(f) => f.msg,
    };
    let _ = hc::kill_and_rm(hc_path, &la.term);
    let old = std::mem::replace(&mut la.bind, new_bind()?);
    l.write(|tx| {
        crate::context::forget_resume(tx, &old)?;
        crate::context::register_term(tx, &la.term, &la.job, &la.role, &la.bind)
    })?;
    launch(env, hc_path, la).map_err(fix)?;
    let a = crate::workers::wait_started(env, l, hc_path, &la.boot(), allow_trust, &la.add_dirs)?;
    Ok((a, Started::FreshAfterResume { sid: r.sid, why }))
}

/// The first input of a resumed session: the agent's process was restarted, so what ran in the background (a `bnt wait`)
/// is gone, and `bnt next` says where to go on. `extra` follows (a reopen's unread messages).
pub fn resume_prompt(env: &Env, extra: &str) -> Res<String> {
    let bin = env.home()?.join(names::BIN_LINK_REL);
    let mut s = format!(
        "Your agent process ended and {BIN} restarted it on this same session in a new terminal. Background shells and tool calls that were running (such as {BIN} wait) ended with it. Run {} next and go on from what it says. {}",
        bin.display(),
        quiet_rule(env)
    );
    if !extra.is_empty() {
        s.push(' ');
        s.push_str(extra);
    }
    Ok(s)
}

/// The output rule in the start text of leads, workers and reviewers ([`Config::output_rule`]; empty when `[output]
/// narration` is true). By default they write nothing for the screen: the user rarely looks at the screens of leads and
/// workers, and prose costs output. To check something, the banto answers with a message or `show`. Then the line of the
/// user-facing language ([`config::Config::user_lang_rule`]; always there, whatever narration is).
pub fn quiet_rule(env: &Env) -> String {
    let cfg = config::Config::load(env);
    let lang = cfg.user_lang_rule(env);
    match cfg.output_rule(env) {
        Some(r) => format!("{r} {lang}"),
        None => lang,
    }
}

/// The lead's start text (it gives no path of the state folder; the guides and bnt are absolute paths).
pub fn lead_prompt(env: &Env, extra: &str) -> Res<String> {
    let home = env.home()?;
    let doc = home.join(names::DOCS_DIR_REL).join(names::LEAD_DOC);
    let bin = home.join(names::BIN_LINK_REL);
    let mut s = format!(
        "You are the {BIN} lead. Read {}, read the request with {} inbox, and go on. {}",
        doc.display(),
        bin.display(),
        quiet_rule(env)
    );
    if !extra.is_empty() {
        s.push(' ');
        s.push_str(extra);
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The start shell: with the production conditions (no BANTO_SHELL or config, SHELL=/bin/zsh) the same argv as now.
    /// fish cannot read `"$@"; exec "$0" -li`, so /bin/sh; BANTO_SHELL wins over SHELL.
    #[test]
    fn launch_shell_follows_banto_shell_then_login_shell() {
        let l = Launch {
            agent: AgentKind::Claude,
            term: "r-t".into(),
            role: Role::Worker("t".into()),
            job: "r".into(),
            bind: "b".into(),
            cwd: PathBuf::from("/w"),
            model: "opus".into(),
            prompt: "p".into(),
            add_dirs: vec![],
            herdr: None,
            mcp: false,
            web: false,
            artifact: false,
            resume: None,
        };
        let head = |pairs: &[(&str, &str)]| {
            let mut v = vec![
                ("HOME".to_string(), "/h".to_string()),
                (
                    names::env_var(names::CONFIG),
                    names::CONFIG_NONE.to_string(),
                ),
            ];
            v.extend(pairs.iter().map(|(k, x)| (k.to_string(), x.to_string())));
            let a = hc_run_args(&Env::from_pairs(v), &l, Path::new("/bin/claude")).unwrap();
            let i = a.iter().position(|x| x == "--").unwrap();
            a[i + 1..i + 6].to_vec()
        };
        let want = |sh: &str| {
            vec![
                sh.to_string(),
                "-lic".to_string(),
                r#""$@"; exec "$0" -li"#.to_string(),
                sh.to_string(),
                "env".to_string(),
            ]
        };
        assert_eq!(head(&[("SHELL", "/bin/zsh")]), want("/bin/zsh"));
        assert_eq!(head(&[("SHELL", "/usr/bin/fish")]), want("/bin/sh"));
        assert_eq!(
            head(&[
                ("SHELL", "/bin/zsh"),
                (names::env_var("SHELL").as_str(), "/bin/bash")
            ]),
            want("/bin/bash")
        );
    }

    /// A worker gets its tools narrowed to five and MCP tools removed, and keeps the user's settings and the default system
    /// prompt.
    #[test]
    fn worker_args_narrow_tools_but_keep_user_settings() {
        let env = Env::from_pairs([
            ("HOME".to_string(), "/h"),
            (names::env_var(names::CONFIG), names::CONFIG_NONE),
        ]);
        let l = Launch {
            agent: AgentKind::Claude,
            term: "r-t".into(),
            role: Role::Worker("t".into()),
            job: "r".into(),
            bind: "b".into(),
            cwd: PathBuf::from("/w"),
            model: "opus".into(),
            prompt: "p".into(),
            add_dirs: vec![PathBuf::from("/d")],
            herdr: None,
            mcp: false,
            web: false,
            artifact: false,
            resume: None,
        };
        let a = hc_run_args(&env, &l, Path::new("/bin/claude")).unwrap();
        let i = a.iter().position(|x| x == "/bin/claude").unwrap();
        let c = &a[i..];
        assert!(
            c.iter()
                .any(|x| x == "--tools=Bash,Read,Edit,Write,WebSearch"),
            "{c:?}"
        );
        let deny: Vec<&str> = c
            .iter()
            .find_map(|x| x.strip_prefix("--disallowedTools="))
            .expect("no --disallowedTools=")
            .split(',')
            .collect();
        assert!(deny.contains(&"mcp__*"), "{deny:?}");
        assert!(
            !c.iter()
                .any(|x| x.starts_with("--setting-sources") || x.starts_with("--system-prompt")),
            "{c:?}"
        );
    }
}
