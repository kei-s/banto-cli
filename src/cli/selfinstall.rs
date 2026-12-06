//! `bnt self install`: the production install of the running `bnt`, either a release that the dist installer put in a
//! throwaway folder, or a commit that scripts/install.sh built (a source install, with `--repo` and `--sha`). The
//! guides, the plugin, the sdk-host sources, bnt-rollback and the fake hc are built into the binary
//! ([`crate::bundle`]); a source install reads them from the built tree (`--tree`) instead. The ledger copy is read with
//! rusqlite (no sqlite3). bnt-rollback and `bnt next` read the history it writes.
//!
//! The approval gate: an answer of `--job`, not withdrawn, with install in approve, not older than the job's merge
//! approval, and, for a source install, the job's repo is the same git as `--repo`. To update a release, make the
//! update one job and pass the `--approve install` answer of that job.
//!
//! The version check: a source install refuses a commit that is an ancestor of the current version's commit (git, in
//! `--repo`; `--skip-contained` exits 0 instead); a release compares the versions of `bnt version --json`.
//!
//! It never opens the real ledger (only `cp`), so it does not end through [`super::finish`].

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::agent::{self, AgentKind};
use crate::bundle;
use crate::ctx::Args;
use crate::env::Env;
use crate::error::{Code, Fail, Res, install_panic_fix, print_fail_as};
use crate::guide::{
    INSTALL_APPROVED, INSTALL_EXIT_CHECK, INSTALL_EXIT_MAJOR, INSTALL_FIRST, INSTALL_JOB,
    INSTALL_LOCK_WAIT_MS, INSTALL_SKIP_CONTAINED,
};
use crate::names::{self, BIN, env_var};
use crate::{GIT_HASH, PKG_VERSION};

/// The subcommand word (`bnt self install`).
pub const WORD: &str = names::SELF_CMD;

fn usage() -> String {
    format!(
        "{BIN} {WORD} install ({INSTALL_APPROVED} <message ID> {INSTALL_JOB} <job> | {INSTALL_FIRST}) [--force] \
         [--repo <dir> --sha <SHA> [{INSTALL_SKIP_CONTAINED} | --dirty]] [--tree <dir>] [--name <version name>] [--bin <path>]"
    )
}

fn help() -> String {
    format!(
        "\
Usage: {u}
Installs this {BIN} (for example the one the release installer put in a throwaway folder) into $HOME:
releases/<git>/, the {BIN} symlink, the guides, the plugin, the sdk-host (npm install with the npm next to node),
bnt-rollback and history. It switches only after the smoke test, the ledger copy check and the approval gate.
scripts/install.sh builds a commit and runs this with --repo, --sha, --tree and --name (a source install).
  {INSTALL_FIRST}                 the first install, when there is no ledger yet
  {INSTALL_APPROVED} <ID> {INSTALL_JOB} <job>  the banto's answer with --approve install for the job of this update
  --force                         install a version older than the current one
  --repo <dir> --sha <SHA>        the repository and the commit built: the job's repo must be the same git, history
                                  gets the SHA, and an ancestor of the current version's commit is refused
  {INSTALL_SKIP_CONTAINED}                exit 0 without switching when the current version contains the commit
  --dirty                         the tree has changes that are not in the commit (no ancestor check)
  --tree <dir>                    read the guides, the plugin, the sdk-host and bnt-rollback from this tree
  --name <version name>           the folder under releases/ (default: the git hash of this build)
  --bin <path>                    the binary to place, with bnt-stats next to it (default: this {BIN})
Exit: 0 installed or skipped / 1 failed (written to history) / 2 usage / 3 older than the current version /
{INSTALL_EXIT_CHECK} installed, but a check after it was nonzero / {INSTALL_EXIT_MAJOR} the ledger major goes up while other jobs are not
done / 14 another install holds the lock
",
        u = usage()
    )
}

/// The entry of `bnt self …`. Returns the exit code.
pub fn main(rest: &[String], env: &Env) -> u8 {
    install_panic_fix();
    let out = match rest.split_first() {
        Some((w, r)) if w == "install" => {
            if r.iter().any(|a| a == "--help" || a == "-h") {
                print!("{}", help());
                Ok(())
            } else {
                Opts::parse(r).and_then(|o| install(&o, env))
            }
        }
        _ => Err(Fail::usage(
            format!("unknown {BIN} {WORD} command: {}", rest.join(" ")),
            usage(),
        )),
    };
    match out {
        Ok(()) => 0,
        Err(f) => {
            print_fail_as(BIN, &f);
            f.code.exit()
        }
    }
}

/// What lets the install switch: the first install without a ledger, or the install answer of a job.
enum Approval {
    First,
    Answer { id: i64, job: String },
}

/// Where the version comes from.
enum Source {
    /// A release: no repository; the version check compares `bnt version --json`.
    Release,
    /// A commit of a repository that scripts/install.sh built.
    Commit {
        repo: PathBuf,
        sha: String,
        /// The version check against the current version's commit.
        check: AncestorCheck,
    },
}

/// What a source install does with the current version's commit.
enum AncestorCheck {
    /// Refuse an ancestor (exit 3; `--force` installs it).
    Refuse,
    /// Exit 0 without switching when the current version contains it (`--skip-contained`).
    Skip,
    /// None: the tree has changes that are not in the commit (`--dirty`).
    None,
}

struct Opts {
    approval: Approval,
    force: bool,
    source: Source,
    /// The tree to read the shipped files from (None: the built-in copies).
    tree: Option<PathBuf>,
    /// The version name (None: the git hash of this build).
    name: Option<String>,
    /// The binary to place, with bnt-stats next to it (None: this bnt).
    bin: Option<PathBuf>,
}

/// A usage error of the approval arguments (exit 2; nothing is written).
fn gate_usage(msg: &str) -> Fail {
    Fail::usage(
        msg,
        format!(
            "pass the message ID of the banto's install approval ({BIN} post answer <ID> --approve install) and its job \
             as {INSTALL_APPROVED} <ID> {INSTALL_JOB} <job>. Only a first install without a ledger uses {INSTALL_FIRST}"
        ),
    )
}

impl Opts {
    fn parse(rest: &[String]) -> Res<Opts> {
        let a = Args::parse(
            rest,
            &["approved", "job", "repo", "sha", "tree", "name", "bin"],
            &["first-install", "force", "skip-contained", "dirty"],
            &usage(),
        )?;
        crate::ctx::no_args(&a.pos, &usage())?;
        let approval = match (a.has("first-install"), a.val("approved"), a.val("job")) {
            (true, None, None) => Approval::First,
            (true, _, _) => {
                return Err(gate_usage(&format!(
                    "{INSTALL_FIRST} cannot be used with {INSTALL_APPROVED} or {INSTALL_JOB}"
                )));
            }
            (false, Some(id), Some(job)) => {
                let id = id
                    .parse::<i64>()
                    .ok()
                    .filter(|n| *n > 0 && !id.starts_with('0') && !id.starts_with('+'))
                    .ok_or_else(|| {
                        gate_usage(&format!(
                            "{INSTALL_APPROVED} must be a message ID (an integer of 1 or more): {id}"
                        ))
                    })?;
                Approval::Answer {
                    id,
                    job: job.to_string(),
                }
            }
            (false, Some(_), None) => {
                return Err(gate_usage(&format!(
                    "{INSTALL_APPROVED} needs {INSTALL_JOB} <job>"
                )));
            }
            (false, None, _) => {
                return Err(gate_usage(&format!(
                    "no install approval ({INSTALL_APPROVED} <message ID> {INSTALL_JOB} <job>)"
                )));
            }
        };
        let force = a.has("force");
        let source = match (a.val("repo"), a.val("sha")) {
            (None, None) if !a.has("skip-contained") && !a.has("dirty") => Source::Release,
            (Some(repo), Some(sha)) => Source::Commit {
                repo: PathBuf::from(repo),
                sha: sha.to_string(),
                check: match (a.has("skip-contained"), a.has("dirty"), force) {
                    (false, false, _) => AncestorCheck::Refuse,
                    (true, false, false) => AncestorCheck::Skip,
                    (false, true, _) => AncestorCheck::None,
                    (true, _, _) => {
                        return Err(Fail::usage(
                            format!(
                                "{INSTALL_SKIP_CONTAINED} cannot be used with --force or --dirty"
                            ),
                            usage(),
                        ));
                    }
                },
            },
            _ => {
                return Err(Fail::usage(
                    format!(
                        "--repo and --sha go together, and {INSTALL_SKIP_CONTAINED} and --dirty need them"
                    ),
                    usage(),
                ));
            }
        };
        Ok(Opts {
            approval,
            force,
            source,
            tree: a.val("tree").map(PathBuf::from),
            name: a.val("name").map(str::to_string),
            bin: a.val("bin").map(PathBuf::from),
        })
    }
}

/// The places under `$HOME` (the same for every install).
struct Places {
    home: PathBuf,
    rel: PathBuf,
    link: PathBuf,
    stats_link: PathBuf,
    rollback: PathBuf,
    plugin_dir: PathBuf,
    docs: PathBuf,
    db: PathBuf,
    sdk_dir: PathBuf,
    sdk_entry: PathBuf,
    history: PathBuf,
    /// bnt's place before it moved ([`names::OLD_PLACE_REL`]); only the move reads it
    old: PathBuf,
}

impl Places {
    fn new(home: &Path) -> Places {
        let rel = home.join(names::RELEASES_REL);
        let link = home.join(names::BIN_LINK_REL);
        let sdk_entry = home.join(names::SDK_HOST_REL);
        Places {
            home: home.to_path_buf(),
            history: rel.join(names::RELEASES_HISTORY),
            stats_link: link.with_file_name(names::STATS_BIN),
            rollback: home.join(names::ROLLBACK_REL),
            plugin_dir: home.join(agent::PLUGIN_DIR_REL),
            docs: home.join(names::DOCS_DIR_REL),
            db: home.join(names::STATE_ROOT_REL).join(names::DB_FILE),
            old: home.join(names::OLD_PLACE_REL),
            // <sdk-host>/bin/bnt-sdk-host
            sdk_dir: sdk_entry
                .parent()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .unwrap_or_default(),
            sdk_entry,
            rel,
            link,
        }
    }
}

/// What the install made that must go away however it ends (the lock only if taken; the plugin moved aside comes back
/// when the new one is not in place).
struct Cleanup {
    tmp: Option<PathBuf>,
    stage: PathBuf,
    plugin_new: PathBuf,
    plugin_dir: PathBuf,
    plugin_old: Option<PathBuf>,
    lock: Option<PathBuf>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(t) = &self.tmp {
            let _ = fs::remove_dir_all(t);
        }
        let _ = fs::remove_dir_all(&self.stage);
        let _ = fs::remove_dir_all(&self.plugin_new);
        if let Some(old) = &self.plugin_old
            && old.is_dir()
        {
            if self.plugin_dir.is_dir() {
                let _ = fs::remove_dir_all(old);
            } else {
                let _ = fs::rename(old, &self.plugin_dir);
            }
        }
        if let Some(l) = &self.lock {
            let _ = fs::remove_dir_all(l);
        }
    }
}

/// One install: the places, the version and what history gets.
struct Run<'a> {
    p: Places,
    /// The agent whose plugin and settings the install changes (`[agent] kind`)
    kind: AgentKind,
    env: &'a Env,
    opts: &'a Opts,
    /// The version name (releases/<this>): `--name`, or the short git hash of the build
    hash: String,
    /// The guides, the plugin, the sdk-host, bnt-rollback and the fake hc to write out
    files: Shipped,
    /// The current version (where the symlink points), if any
    cur: Option<String>,
    /// The job column of history (the job once the approval is checked)
    hist_job: String,
    tmp: PathBuf,
    stage: PathBuf,
}

/// The time of a history line (`date '+%Y-%m-%dT%H:%M:%S%z'`).
fn history_time() -> String {
    let ms = crate::timefmt::now_ms();
    let off = crate::timefmt::offset_ms(ms);
    let m = off.abs() / 60_000;
    let sign = if off < 0 { '-' } else { '+' };
    format!(
        "{}{sign}{:02}{:02}",
        crate::timefmt::full_at(ms, off).replace(' ', "T"),
        m / 60,
        m % 60
    )
}

fn exit_code(n: i32) -> Code {
    Code::from_status(n)
}

/// The fix of a failure written to history.
const FAIL_FIX: &str = "read the lines above, fix the cause and run the same command again";

impl Run<'_> {
    fn cur_or(&self, none: &str) -> String {
        self.cur.clone().unwrap_or_else(|| none.to_string())
    }

    /// Without history, write the header and the current version as a seed line, so that it can be rolled back to.
    fn history_init(&self) -> Res<()> {
        if self.p.history.exists() {
            return Ok(());
        }
        let mut t = String::from("# time\tkind\tversion\tprevious\tresult\tSHA\tnote\tjob\n");
        if let Some(c) = &self.cur
            && is_exec(&self.p.rel.join(c).join(BIN))
        {
            t.push_str(&format!(
                "{}\tseed\t{c}\t-\tok\t-\tcurrent version of an older install\n",
                history_time()
            ));
        }
        let tmp = self
            .p
            .history
            .with_extension(format!("tmp.{}", std::process::id()));
        fs::write(&tmp, t)?;
        fs::rename(&tmp, &self.p.history)?;
        Ok(())
    }

    /// One install line in history (one write call).
    fn record(&self, result: &str, note: &str) -> Res<()> {
        self.history_init()?;
        let note = if self.opts.force {
            format!("{note}, force")
        } else {
            note.to_string()
        };
        let line = format!(
            "{}\tinstall\t{}\t{}\t{result}\t{}\t{note}\t{}\n",
            history_time(),
            self.hash,
            self.cur_or("-"),
            match &self.opts.source {
                Source::Commit { sha, .. } => sha.as_str(),
                Source::Release => &self.hash,
            },
            self.hist_job
        );
        fs::OpenOptions::new()
            .append(true)
            .open(&self.p.history)?
            .write_all(line.as_bytes())?;
        Ok(())
    }

    /// Writes `result` to history and gives the failure (exit 1, nothing switched).
    fn fail(&self, result: &str, msg: &str) -> Fail {
        if let Err(e) = self.record(result, msg) {
            return e;
        }
        Fail::new(
            Code::Internal,
            format!(
                "{msg}. Not switched (current version: {}). Wrote {result} to history",
                self.cur_or("none")
            ),
            FAIL_FIX,
        )
    }
}

fn is_exec(p: &Path) -> bool {
    fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn write_file(p: &Path, text: &[u8], exec: bool) -> Res<()> {
    if let Some(d) = p.parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(p, text)?;
    fs::set_permissions(
        p,
        fs::Permissions::from_mode(if exec { 0o755 } else { 0o644 }),
    )?;
    Ok(())
}

/// Writes `text` next to `dst`, then renames it over `dst` (a reader never sees half a file).
fn replace_file(dst: &Path, text: &[u8], exec: bool) -> Res<()> {
    let tmp = PathBuf::from(format!("{}.tmp.{}", dst.display(), std::process::id()));
    write_file(&tmp, text, exec)?;
    fs::rename(&tmp, dst)?;
    Ok(())
}

/// One file that an install writes out: its path in the repository, its text and whether it is executable.
struct ShippedFile {
    path: String,
    text: String,
    exec: bool,
}

/// The files an install writes out: the built-in copies ([`crate::bundle`]), or those of the built tree (a source
/// install, `--tree`).
struct Shipped(Vec<ShippedFile>);

impl Shipped {
    fn built_in() -> Shipped {
        Shipped(
            bundle::files()
                .map(|f| ShippedFile {
                    path: f.path.to_string(),
                    text: f.text.to_string(),
                    exec: f.exec,
                })
                .collect(),
        )
    }

    /// The same parts as the bundle, read from `tree`: every `*.md` of the guides folder, everything under the plugin
    /// folder, `package.json`, `bin/`, `src/` and `launcher/` of the sdk-host, bnt-rollback and the fake hc. A tree
    /// without a guide or without one of the other files of the bundle gives the reason. Only a commit whose own bnt
    /// takes `--tree` gets here (scripts/install.sh stops at an older one), so every such tree has them all.
    fn from_tree(tree: &Path) -> Result<Shipped, String> {
        let mut out = Vec::new();
        let mut add = |rel: &str| -> Result<(), String> {
            let p = tree.join(rel);
            let text =
                fs::read_to_string(&p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
            out.push(ShippedFile {
                path: rel.to_string(),
                text,
                exec: is_exec(&p),
            });
            Ok(())
        };
        let files = |dir: &str, deep: bool| -> Vec<String> {
            let mut v = Vec::new();
            list_files(tree, dir, deep, &mut v);
            v.sort();
            v
        };
        let docs: Vec<String> = files(bundle::DOCS_DIR, false)
            .into_iter()
            .filter(|f| f.ends_with(".md"))
            .collect();
        if docs.is_empty() {
            return Err(format!(
                "no guides: {}",
                tree.join(bundle::DOCS_DIR).display()
            ));
        }
        for f in docs.iter().chain(&files(bundle::PLUGIN_DIR, true)) {
            add(f)?;
        }
        add(&format!("{}package.json", bundle::SDK_HOST_DIR))?;
        for d in ["bin/", "src/", "launcher/"] {
            for f in files(&format!("{}{d}", bundle::SDK_HOST_DIR), true) {
                add(&f)?;
            }
        }
        add(bundle::ROLLBACK.path)?;
        add(bundle::FAKE_HC.path)?;
        // the guides may differ between versions; every other file of the bundle is there
        if let Some(f) = bundle::files()
            .filter(|f| !f.path.starts_with(bundle::DOCS_DIR))
            .find(|f| !out.iter().any(|o| o.path == f.path))
        {
            return Err(format!("no {} in {}", f.path, tree.display()));
        }
        Ok(Shipped(out))
    }

    /// The files under `dir` (one of the folder constants of [`crate::bundle`]), with the path after `dir`.
    fn under<'a>(&'a self, dir: &'a str) -> impl Iterator<Item = (&'a str, &'a ShippedFile)> {
        self.0
            .iter()
            .filter_map(move |f| f.path.strip_prefix(dir).map(|rest| (rest, f)))
    }

    /// The text of the file `path` (one of the bundle; [`Shipped::from_tree`] made sure it is there).
    fn text(&self, path: &str) -> Res<&str> {
        self.0
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.text.as_str())
            .ok_or_else(|| Fail::internal(format!("no {path} to install")))
    }

    /// Writes the files under `dir` into `to`, with `@HOME@` in the plugin's files replaced by `home`.
    fn write(&self, dir: &str, to: &Path, home: &Path) -> Res<()> {
        for (rest, f) in self.under(dir) {
            let text = if dir == bundle::PLUGIN_DIR {
                f.text.replace("@HOME@", &home.display().to_string())
            } else {
                f.text.clone()
            };
            write_file(&to.join(rest), text.as_bytes(), f.exec)?;
        }
        Ok(())
    }
}

/// The files under `tree/dir` (relative to `tree`; with `deep`, in subfolders too).
fn list_files(tree: &Path, dir: &str, deep: bool, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(tree.join(dir)) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = format!("{dir}{name}");
        let p = e.path();
        if p.is_dir() {
            if deep {
                list_files(tree, &format!("{rel}/"), deep, out);
            }
        } else if p.is_file() {
            out.push(rel);
        }
    }
}

/// The time limit of the smoke test and of each check after the switch.
const LIMIT: Duration = Duration::from_secs(180);

/// Runs `c` (stdin from `input`, or none) with stdout to `out` and stderr to `err` in its own session, up to
/// `deadline`. Ok(true) when it exited 0; a child past the deadline is stopped with its group.
fn run_until(
    c: &mut Command,
    input: Option<&Path>,
    out: Stdio,
    err: Stdio,
    deadline: Instant,
) -> Res<bool> {
    crate::sys::new_session(c);
    c.stdin(match input {
        Some(p) => Stdio::from(fs::File::open(p)?),
        None => Stdio::null(),
    })
    .stdout(out)
    .stderr(err);
    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            eprintln!("cannot start {:?}: {e}", c.get_program());
            return Ok(false);
        }
    };
    loop {
        if let Some(st) = child.try_wait()? {
            return Ok(st.success());
        }
        if let Some(sig) = crate::slot::got_signal() {
            crate::sys::stop_tree(&mut child);
            return Err(stopped_by(sig));
        }
        if Instant::now() >= deadline {
            crate::sys::stop_tree(&mut child);
            eprintln!("{:?} did not end in time; stopped", c.get_program());
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The failure when TERM, INT or HUP came (exit 128 + the signal; nothing switched, and the lock and the throwaway
/// places are removed on the way out).
fn stopped_by(sig: i32) -> Fail {
    Fail::new(
        Code::from_status(128 + sig),
        format!("got signal {sig}; stopped (nothing was switched)"),
        "run the same command again",
    )
}

/// Stops when TERM, INT or HUP came (checked between the steps).
fn check_signal() -> Res<()> {
    crate::slot::got_signal().map_or(Ok(()), |sig| Err(stopped_by(sig)))
}

/// Both streams appended to `log`.
fn to_log(log: &Path) -> Res<(Stdio, Stdio)> {
    let f = fs::OpenOptions::new().create(true).append(true).open(log)?;
    Ok((Stdio::from(f.try_clone()?), Stdio::from(f)))
}

/// Both streams to this process's stdout (the post-install checks print their output).
fn to_stdout() -> Res<(Stdio, Stdio)> {
    use std::os::fd::AsFd as _;
    std::io::stdout().flush()?;
    let out = std::io::stdout().as_fd().try_clone_to_owned()?;
    let err = out.try_clone()?;
    Ok((Stdio::from(out), Stdio::from(err)))
}

fn log_line(log: &Path, line: &str) -> Res<()> {
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?
        .write_all(format!("{line}\n").as_bytes())?;
    Ok(())
}

/// The last `n` lines of a log on stderr.
fn tail(log: &Path, n: usize) {
    let t = fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = t.lines().collect();
    for l in &lines[lines.len().saturating_sub(n)..] {
        eprintln!("{l}");
    }
}

/// The shell of the slot in the smoke test: `BANTO_SHELL=/bin/sh`, or the `SHELL` of the install's environment, to go
/// through the same choice as production.
enum SlotShell<'a> {
    Fixed,
    Login(&'a str),
}

/// The wait of the hc start check with the fake hc (ms): a busy machine during the install must not fail the check.
const FAKE_HC_CHECK_MS: &str = "30000";

/// A clean environment with the fakes of the folder `d` (made by [`fake_dir`]).
fn fake_env(d: &Path, prog: &Path, shell: &SlotShell, kind: AgentKind) -> Command {
    let mut c = Command::new(prog);
    c.env_clear()
        .env("HOME", d.join("home"))
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env(env_var(names::ROOT), d.join("root"))
        .env(env_var(names::CONFIG), names::CONFIG_NONE)
        .env(env_var(names::HC_BIN), d.join("hc"))
        .env(env_var(names::HC_CHECK_TIMEOUT_MS), FAKE_HC_CHECK_MS)
        .env(env_var(agent::profile(kind).bin_var), d.join("true"))
        .env(env_var("GH_BIN"), d.join("no-gh"))
        .env(env_var("HERDR_APP_BIN"), d.join("no-herdr-app"));
    match shell {
        SlotShell::Fixed => c.env(env_var(names::SHELL), "/bin/sh"),
        SlotShell::Login(s) => c.env(names::LOGIN_SHELL_VAR, s),
    };
    c
}

/// The folder of the fakes: home/, root/, the fake hc (its Herdr app labels match nothing) and a `true`.
fn fake_dir(d: &Path, files: &Shipped) -> Res<()> {
    for s in ["home", "root", "hc-status"] {
        fs::create_dir_all(d.join(s))?;
    }
    let hc = files
        .text(bundle::FAKE_HC.path)?
        .replace("@DIR@", &d.display().to_string())
        .replace("@HERDR_TAB@", "bnt-self-install-none")
        .replace("@HERDR_SPACE@", "bnt-self-install-none");
    write_file(&d.join("hc"), hc.as_bytes(), true)?;
    write_file(&d.join("true"), b"#!/bin/sh\nexit 0\n", true)?;
    Ok(())
}

/// Every `command` string in a hooks.json.
fn hook_commands(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::Object(m) => {
            for (k, x) in m {
                match (k.as_str(), x) {
                    ("command", serde_json::Value::String(s)) => out.push(s.clone()),
                    _ => hook_commands(x, out),
                }
            }
        }
        serde_json::Value::Array(a) => a.iter().for_each(|x| hook_commands(x, out)),
        _ => {}
    }
}

/// Whether hooks.json `p` has at least one command and each is `<bnt> hook <name>`; otherwise the reason.
fn hook_paths(p: &Path, bnt: &Path) -> Result<Vec<String>, String> {
    let v: serde_json::Value = fs::read_to_string(p)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| format!("cannot read {}", p.display()))?;
    let mut cmds = Vec::new();
    hook_commands(&v, &mut cmds);
    if cmds.is_empty() {
        return Err(format!("no command: {}", p.display()));
    }
    let head = format!("{} hook ", bnt.display());
    for c in &cmds {
        let ok = c.strip_prefix(&head).is_some_and(|n| {
            !n.is_empty() && n.chars().all(|ch| ch.is_ascii_lowercase() || ch == '-')
        });
        if !ok {
            return Err(format!(
                "{c}: the command does not point at {}: {}",
                bnt.display(),
                p.display()
            ));
        }
    }
    Ok(cmds)
}

/// The `version` of `bnt version --json` as (major, minor, patch); None when it cannot be read.
fn semver(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|n| n.parse::<u64>().ok());
    let t = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(t)
}

/// The `version` that `bnt version --json` of `bin` prints (None when it cannot be read).
fn version_of(bin: &Path, tmp: &Path) -> Option<String> {
    version_json(bin, tmp)?
        .get("version")?
        .as_str()
        .map(str::to_string)
}

/// What `bnt version --json` of `bin` prints (None when it fails or cannot be read).
fn version_json(bin: &Path, tmp: &Path) -> Option<serde_json::Value> {
    let out = tmp.join("version-of.json");
    let f = fs::File::create(&out).ok()?;
    let mut c = Command::new(bin);
    c.env_clear().args(["version", "--json"]);
    let ok = run_until(
        &mut c,
        None,
        Stdio::from(f),
        Stdio::null(),
        Instant::now() + Duration::from_secs(30),
    )
    .ok()?;
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&out).ok()?).ok()?;
    ok.then_some(v)
}

fn install(opts: &Opts, env: &Env) -> Res<()> {
    let home = env.home()?;
    if !home.is_absolute() {
        return Err(Fail::context(
            format!("HOME is not an absolute path: {}", home.display()),
            "set HOME to an absolute path",
        ));
    }
    let hash = opts.name.clone().unwrap_or_else(|| GIT_HASH.to_string());
    if hash.is_empty()
        || hash.starts_with('.')
        || hash.contains('/')
        || hash.contains(char::is_whitespace)
    {
        return Err(Fail::internal(format!(
            "cannot be used as a version name: {hash}"
        )));
    }
    let files = match &opts.tree {
        None => Shipped::built_in(),
        Some(t) => Shipped::from_tree(t).map_err(|why| {
            Fail::internal(format!(
                "{why} (nothing was switched or written to history)"
            ))
        })?,
    };
    let exe = match &opts.bin {
        Some(b) => b.clone(),
        None => std::env::current_exe()?,
    };
    let kind = crate::config::Config::load(env).agent_kind(env)?;
    let p = Places::new(&home);
    fs::create_dir_all(&p.rel)?;
    if let Some(d) = p.link.parent() {
        fs::create_dir_all(d)?;
    }
    let pid = std::process::id();
    let stage = p.rel.join(format!(".stage.{pid}"));
    let mut guard = Cleanup {
        tmp: None,
        stage: stage.clone(),
        plugin_new: PathBuf::from(format!("{}.new.{pid}", p.plugin_dir.display())),
        plugin_dir: p.plugin_dir.clone(),
        plugin_old: None,
        lock: None,
    };
    // a signal only sets a mark, so that the lock and the throwaway places are removed on the way out
    crate::slot::catch_signals();
    take_lock(&p.rel.join(".install.lock"), env, &mut guard)?;

    // the current version: where the symlink points (before the move, the symlink of the old place)
    let old_link = p.old.join(
        names::BIN_LINK_REL
            .strip_prefix(names::DOCS_DIR_REL)
            .unwrap_or_default()
            .trim_start_matches('/'),
    );
    let cur = fs::read_link(&p.link)
        .or_else(|_| fs::read_link(&old_link))
        .ok()
        .and_then(|t| {
            t.parent()
                .and_then(Path::file_name)
                .map(|n| n.to_string_lossy().into_owned())
        });

    // the throwaway places (smoke test, ledger copy), under TMPDIR
    let tmp_root = env
        .get("TMPDIR")
        .filter(|t| !t.is_empty())
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    let tmp = tmp_root.join(format!(
        "bnt-self-install.{pid}.{}",
        crate::timefmt::now_ms()
    ));
    fs::create_dir_all(&tmp)?;
    let tmp = fs::canonicalize(&tmp)?;
    guard.tmp = Some(tmp.clone());

    let mut run = Run {
        p,
        kind,
        env,
        opts,
        hash,
        files,
        cur,
        hist_job: "-".to_string(),
        tmp,
        stage,
    };
    // 0. Do not overwrite a newer version with an older one (before anything is written)
    if run.check_older()? {
        return Ok(());
    }
    // 3. Stage under releases (the same file system, so the switch is a rename)
    let sdk_note = run.stage_version(&exe)?;
    // 4. Smoke test
    run.smoke_test()?;
    // 5. The ledger copy and the approval and major gates
    let (note, post_dir) = run.ledger_gates()?;
    check_signal()?;
    // bnt's place moves when the old one still holds something bnt made there (only the user's files left: no move)
    let old_parts = run.old_parts()?;
    let moved = fs::symlink_metadata(&run.p.old).is_ok_and(|m| m.is_dir())
        && holds_made(&run.p.old, Path::new(""), &old_parts);
    // 5'. The plugin
    let plugin_changed = run.place_plugin(&mut guard, moved)?;
    check_signal()?;
    // 6. Switch
    let sync_ng = run.switch()?;
    // 6''. The banto home, with the new version (a failure does not undo the switch; step 8 is nonzero)
    let home_ng = run.banto_home(&post_dir);
    let sync_ng = match (sync_ng, home_ng) {
        (Some(a), Some(b)) => Some(format!("{a}, {b}")),
        (a, b) => a.or(b),
    };
    // 6'. Take what bnt made out of the old place, and list what is left there
    let left = if fs::symlink_metadata(&run.p.old).is_ok() {
        run.retire_old_place(&old_parts)?
    } else {
        Vec::new()
    };
    let moved_note = if moved {
        format!(", moved from ~/{}", names::OLD_PLACE_REL)
    } else {
        String::new()
    };
    let note = match &opts.source {
        Source::Release => format!("release {PKG_VERSION}, {note}{sdk_note}{moved_note}"),
        Source::Commit { .. } => format!("{note}{sdk_note}{moved_note}"),
    };
    run.record("ok", &note)?;
    // 7. Prune
    run.prune()?;
    println!(
        "Installed: {} (previous version: {}, smoke test OK, {note})",
        run.hash,
        run.cur_or("none")
    );
    if !left.is_empty() {
        let shown: Vec<String> = left.iter().map(|p| p.display().to_string()).collect();
        println!(
            "Left in {} (bnt did not make these, so they were not removed): {}",
            run.p.old.display(),
            shown.join(", ")
        );
        println!(
            "Fix: move what you need out of {old}, then remove it (rm -r {old}); {BIN} doctor reports NG while it is there",
            old = run.p.old.display()
        );
    }
    if plugin_changed && !moved {
        println!("{}", agent::profile(run.kind).restart_line);
    }
    // 8. The post-install checks
    let checked = run.post_checks(&post_dir, sync_ng);
    // the last line: every running session still has the guides and hooks of the old place
    if moved {
        println!("{}", agent::profile(run.kind).place_moved_line);
    }
    checked
}

fn take_lock(lock: &Path, env: &Env, guard: &mut Cleanup) -> Res<()> {
    let num = |k: &str, default: u64, min: u64| -> Res<u64> {
        match env.banto(k) {
            None => Ok(default),
            // digits only, no leading zero (as the ms are written)
            Some(v) => (v.bytes().all(|b| b.is_ascii_digit()) && (v == "0" || !v.starts_with('0')))
                .then(|| v.parse::<u64>().ok())
                .flatten()
                .filter(|n| *n >= min)
                .ok_or_else(|| {
                    Fail::internal(format!(
                        "{} is not an integer of {min} or more: {v}",
                        env_var(k)
                    ))
                }),
        }
    };
    let wait = num("INSTALL_LOCK_WAIT_MS", INSTALL_LOCK_WAIT_MS, 0)?;
    let poll = num("INSTALL_LOCK_POLL_MS", 1000, 1)?;
    let mut waited = 0;
    loop {
        match fs::create_dir(lock) {
            Ok(()) => break,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let owner = fs::read_to_string(lock.join("pid"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let owner_shown = if owner.is_empty() { "unknown" } else { &owner };
        if waited >= wait {
            let alive = owner.parse::<i64>().is_ok_and(crate::sys::pid_alive);
            return Err(Fail::new(
                Code::Lock,
                format!(
                    "another install holds the lock: {} (pid {owner_shown}, {}). Waited {waited} ms; refusing. Nothing \
                     was switched or written to history",
                    lock.display(),
                    if alive { "running" } else { "not running" }
                ),
                "run it again after that install ends. If the pid is not running, it is left over from a failed \
                 install: check, then remove the lock directory",
            ));
        }
        if waited == 0 {
            eprintln!(
                "{BIN} {WORD} install: another install holds the lock (pid {owner_shown}); waiting until it is free"
            );
        }
        check_signal()?;
        std::thread::sleep(Duration::from_millis(poll));
        waited += poll;
    }
    guard.lock = Some(lock.to_path_buf());
    fs::write(lock.join("pid"), format!("{}\n", std::process::id()))?;
    Ok(())
}

impl Run<'_> {
    /// Step 0: true when `--skip-contained` skips (nothing written).
    fn check_older(&self) -> Res<bool> {
        match &self.opts.source {
            Source::Release => self.check_older_release().map(|()| false),
            Source::Commit { repo, sha, check } => self.check_ancestor(repo, sha, check),
        }
    }

    /// A source install: the commit against the commit of the current version in history (the last install ok or
    /// rollback line, [`crate::guide::current_version`]). An ancestor is refused (exit 3; `--force` installs it), or
    /// skipped with `--skip-contained` (exit 0: one `Skipped` line on stdout and the machine line
    /// [`crate::guide::install_skip_line`] on stderr; history, releases and the symlinks stay, since a line in history
    /// would change what "one back" means for bnt-rollback). The same commit installs again; a diverged one only warns.
    /// When it cannot tell (no history, no SHA, a commit not in the repo), it goes on.
    fn check_ancestor(&self, repo: &Path, sha: &str, check: &AncestorCheck) -> Res<bool> {
        if matches!(check, AncestorCheck::None) {
            return Ok(false);
        }
        let Some(now) = fs::read_to_string(&self.p.history)
            .ok()
            .and_then(|t| crate::guide::current_version(&t))
        else {
            return Ok(false);
        };
        let Some(now_sha) = now.sha.as_deref() else {
            return Ok(false);
        };
        let ancestor = |a: &str, b: &str| crate::ext::git::is_ancestor(repo, a, b).ok();
        let (name, ver) = (&self.hash, &now.ver);
        match ancestor(sha, now_sha) {
            None => Ok(false),
            Some(true) => match check {
                AncestorCheck::Skip => {
                    println!("Skipped: {name} is contained in the current version {ver}");
                    eprintln!("{}{name}", crate::guide::install_skip_line());
                    Ok(true)
                }
                _ if crate::ext::git::same_sha(sha, now_sha) => Ok(false),
                _ if self.opts.force => {
                    eprintln!(
                        "{BIN} {WORD} install: installing {name} ({sha}), an ancestor of the current version {ver} \
                         ({now_sha}), with --force"
                    );
                    Ok(false)
                }
                _ => Err(Fail::new(
                    exit_code(3),
                    format!(
                        "the commit to install, {name} ({sha}), is an ancestor of the current version {ver} \
                         ({now_sha}). That overwrites a newer version with an older one (nothing was switched or \
                         written to history)"
                    ),
                    "if you mean it, use --force",
                )),
            },
            Some(false) => {
                if ancestor(now_sha, sha) == Some(false) {
                    eprintln!(
                        "{BIN} {WORD} install: Warning: {name} ({sha}) has diverged from the current version {ver} \
                         ({now_sha}) (neither ancestor nor descendant); installing"
                    );
                }
                Ok(false)
            }
        }
    }

    /// A release: refuses a version older than the current one (by the version of `version --json`; exit 3, `--force`
    /// installs it). When it cannot tell (no current version, a current one that does not answer), it goes on.
    fn check_older_release(&self) -> Res<()> {
        let Some(cur) = self.cur.as_deref().filter(|c| *c != self.hash) else {
            return Ok(());
        };
        let Some(old) = version_of(&self.p.rel.join(cur).join(BIN), &self.tmp) else {
            return Ok(());
        };
        let (Some(o), Some(n)) = (semver(&old), semver(PKG_VERSION)) else {
            return Ok(());
        };
        if n >= o {
            return Ok(());
        }
        if self.opts.force {
            eprintln!(
                "{BIN} {WORD} install: installing {PKG_VERSION} ({}), older than the current version {old} ({cur}), with --force",
                self.hash
            );
            return Ok(());
        }
        Err(Fail::new(
            exit_code(3),
            format!(
                "the version to install, {PKG_VERSION} ({}), is older than the current version {old} ({cur}). That \
                 overwrites a newer version with an older one (nothing was switched or written to history)",
                self.hash
            ),
            "if you mean it, use --force",
        ))
    }

    /// Stages bnt, bnt-stats, the guides, the plugin and the sdk-host. Returns the note of the sdk-host.
    fn stage_version(&self, exe: &Path) -> Res<&'static str> {
        let _ = fs::remove_dir_all(&self.stage);
        fs::create_dir_all(self.stage.join("docs"))?;
        fs::copy(exe, self.stage.join(BIN))?;
        fs::set_permissions(self.stage.join(BIN), fs::Permissions::from_mode(0o755))?;
        let stats = exe.with_file_name(names::STATS_BIN);
        if !stats.is_file() {
            return Err(self.fail(
                "ng-build",
                &format!(
                    "no {} next to the {BIN} binary: {}",
                    names::STATS_BIN,
                    stats.display()
                ),
            ));
        }
        fs::copy(&stats, self.stage.join(names::STATS_BIN))?;
        fs::set_permissions(
            self.stage.join(names::STATS_BIN),
            fs::Permissions::from_mode(0o755),
        )?;
        self.files
            .write(bundle::PLUGIN_DIR, &self.stage.join("plugin"), &self.p.home)?;
        self.files
            .write(bundle::DOCS_DIR, &self.stage.join("docs"), &self.p.home)?;
        self.stage_sdk_host()?;
        Ok(", sdk-host")
    }

    /// node: BANTO_NODE_BIN (absolute and executable), then `mise which node`, then node on PATH. With where it came
    /// from.
    fn node(&self) -> Res<(PathBuf, &'static str)> {
        let var = env_var("NODE_BIN");
        if let Some(n) = self.env.banto("NODE_BIN").filter(|n| !n.is_empty()) {
            let p = PathBuf::from(n);
            if !p.is_absolute() {
                return Err(self.fail(
                    "ng-build",
                    &format!(
                        "pass {var} as an absolute path: {n} (for example {var}=\"$(command -v node)\"; unset it if unused)"
                    ),
                ));
            }
            if !is_exec(&p) {
                return Err(self.fail(
                    "ng-build",
                    &format!(
                        "{var} is not an executable file: {n} (set it to the absolute path of node or unset it)"
                    ),
                ));
            }
            return Ok((p, "BANTO_NODE_BIN"));
        }
        if let Ok(o) = Command::new("mise")
            .args(["which", "node"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            && o.status.success()
        {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if !s.is_empty() {
                return Ok((PathBuf::from(s), "mise"));
            }
        }
        let on_path = self
            .env
            .get("PATH")
            .into_iter()
            .flat_map(|p| std::env::split_paths(p).collect::<Vec<_>>())
            .filter(|d| d.is_absolute())
            .map(|d| d.join("node"))
            .find(|p| is_exec(p));
        match on_path {
            Some(p) => Ok((p, "PATH")),
            None => Err(self.fail(
                "ng-build",
                &format!(
                    "no node for sdk-host (set {var} to the absolute path of node, install node with mise, or put \
                     node on PATH)"
                ),
            )),
        }
    }

    /// Step 3': sdk-host: write its sources, npm install with the npm next to the chosen node (nothing global), and check
    /// that the host starts and ends with its usage (exit 2).
    fn stage_sdk_host(&self) -> Res<()> {
        if self.p.sdk_dir.exists() && !self.p.sdk_dir.is_dir() {
            return Err(self.fail(
                "ng-build",
                &format!(
                    "something that is not a directory is where the sdk-host goes: {}",
                    self.p.sdk_dir.display()
                ),
            ));
        }
        let (node, from) = self.node()?;
        println!("sdk-host: node from {from}: {}", node.display());
        let node_dir = node.parent().map(Path::to_path_buf).unwrap_or_default();
        let npm = node_dir.join("npm");
        if !is_exec(&npm) {
            return Err(self.fail("ng-build", &format!("no npm: {}", npm.display())));
        }
        let host = self.stage.join("sdk-host");
        self.files
            .write(bundle::SDK_HOST_DIR, &host, &self.p.home)?;
        fs::write(host.join("node-path"), format!("{}\n", node.display()))?;
        println!("sdk-host: npm install ({})", node.display());
        let path = format!(
            "{}:{}",
            node_dir.display(),
            self.env.get("PATH").unwrap_or_default()
        );
        let npm_log = self.tmp.join("npm.log");
        let (o, e) = to_log(&npm_log)?;
        let mut c = Command::new(&npm);
        c.current_dir(&host).env("PATH", &path).args([
            "install",
            "--omit=dev",
            "--omit=optional",
            "--ignore-scripts",
            "--no-package-lock",
            "--no-audit",
            "--no-fund",
        ]);
        if !run_until(&mut c, None, o, e, Instant::now() + LIMIT)? {
            tail(&npm_log, 30);
            return Err(self.fail("ng-build", "npm install for sdk-host failed"));
        }
        // with no arguments the host loads the SDK, then exits 2 with its usage (it does not start the agent)
        let sdk_log = self.tmp.join("sdk.log");
        let (o, e) = to_log(&sdk_log)?;
        let mut c = Command::new(host.join("bin/bnt-sdk-host"));
        c.env(env_var("NODE_BIN"), "");
        crate::sys::new_session(&mut c);
        let st = c.stdin(Stdio::null()).stdout(o).stderr(e).status()?;
        let usage_shown = fs::read_to_string(&sdk_log)
            .unwrap_or_default()
            .contains("bnt-sdk-host --term");
        if st.code() != Some(2) || !usage_shown {
            tail(&sdk_log, 30);
            return Err(self.fail("ng-build", &format!("sdk-host does not start ({st})")));
        }
        Ok(())
    }

    /// Step 4: Lay the staged version out in a throwaway HOME as after an install and check in seconds that it starts:
    /// version --json, status, bnt-stats --json, the plugin's hook commands and the slot shell. Not a whole job.
    fn smoke_test(&self) -> Res<()> {
        let d = self.tmp.join("smoke");
        fake_dir(&d, &self.files)?;
        let log = self.tmp.join("smoke.log");
        println!("Smoke test: {} (the log is shown on failure)", d.display());
        match self.smoke(&d, &log, Instant::now() + LIMIT)? {
            Ok(()) => Ok(()),
            Err(why) => {
                log_line(&log, &why)?;
                tail(&log, 30);
                Err(self.fail("ng-smoke", "smoke test failed"))
            }
        }
    }

    /// The steps of the smoke test; Ok(Err(why)) when one fails.
    fn smoke(&self, d: &Path, log: &Path, deadline: Instant) -> Res<Result<(), String>> {
        let h = d.join("home");
        // the places of the real HOME, under the throwaway HOME
        let sm = Places::new(&h);
        log_line(
            log,
            &format!(
                "== layout (releases/{}/bnt, bin/bnt symlink, plugin, guides)",
                self.hash
            ),
        )?;
        let ver_dir = sm.rel.join(&self.hash);
        fs::create_dir_all(&ver_dir)?;
        if let Some(b) = sm.link.parent() {
            fs::create_dir_all(b)?;
        }
        std::os::unix::fs::symlink(self.stage.join(BIN), ver_dir.join(BIN))?;
        std::os::unix::fs::symlink(ver_dir.join(BIN), &sm.link)?;
        std::os::unix::fs::symlink(
            self.stage.join(names::STATS_BIN),
            ver_dir.join(names::STATS_BIN),
        )?;
        std::os::unix::fs::symlink(ver_dir.join(names::STATS_BIN), &sm.stats_link)?;
        self.files.write(bundle::DOCS_DIR, &sm.docs, &h)?;
        self.files.write(bundle::PLUGIN_DIR, &sm.plugin_dir, &h)?;
        let step = |c: &mut Command, out: Option<&Path>, input: Option<&Path>| -> Res<bool> {
            let (o, e) = to_log(log)?;
            let o = match out {
                Some(p) => Stdio::from(fs::File::create(p)?),
                None => o,
            };
            run_until(c, input, o, e, deadline)
        };
        let schema_ok = |p: &Path| {
            fs::read_to_string(p)
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .and_then(|v| v.get("schema")?.as_str().map(str::to_string))
                .is_some_and(|s| {
                    s.split_once('.').is_some_and(|(a, b)| {
                        !a.is_empty()
                            && !b.is_empty()
                            && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())
                    })
                })
        };
        log_line(log, "== version --json (schema is M.N)")?;
        let vj = d.join("version.json");
        if !step(
            fake_env(d, &sm.link, &SlotShell::Fixed, self.kind).args(["version", "--json"]),
            Some(&vj),
            None,
        )? || !schema_ok(&vj)
        {
            return Ok(Err(format!(
                "version --json failed or has no schema M.N: {}",
                fs::read_to_string(&vj).unwrap_or_default()
            )));
        }
        log_line(log, "== status (throwaway BANTO_ROOT)")?;
        if !step(
            fake_env(d, &sm.link, &SlotShell::Fixed, self.kind).arg("status"),
            None,
            None,
        )? {
            return Ok(Err("status failed".into()));
        }
        log_line(
            log,
            &format!(
                "== {} --json (the same throwaway BANTO_ROOT, read-only)",
                names::STATS_BIN
            ),
        )?;
        let sj = d.join("stats.json");
        if !step(
            fake_env(d, &sm.stats_link, &SlotShell::Fixed, self.kind).arg("--json"),
            Some(&sj),
            None,
        )? || !schema_ok(&sj)
        {
            return Ok(Err(format!("cannot read {} JSON", names::STATS_BIN)));
        }
        log_line(log, "== plugin hooks.json commands")?;
        // every hook in the staged plugin (the real HOME) is the absolute path of bin/bnt after the install
        if let Err(why) = hook_paths(
            &self
                .stage
                .join("plugin")
                .join(agent::profile(self.kind).plugin_hooks_json),
            &self.p.link,
        ) {
            return Ok(Err(why));
        }
        let cmds = match hook_paths(
            &sm.plugin_dir
                .join(agent::profile(self.kind).plugin_hooks_json),
            &sm.link,
        ) {
            Ok(c) => c,
            Err(why) => return Ok(Err(why)),
        };
        // run each command of the throwaway HOME's hooks.json as it is (no role variables; it reads the ledger only)
        let input = d.join("hook.json");
        fs::write(
            &input,
            r#"{"session_id":"smoke","source":"startup","tool_name":"Bash","tool_input":{"command":"true"}}"#,
        )?;
        let mut uniq = cmds;
        uniq.sort();
        uniq.dedup();
        for c in &uniq {
            log_line(log, &format!("-- {c}"))?;
            if !step(
                fake_env(d, Path::new("/bin/sh"), &SlotShell::Fixed, self.kind).args(["-c", c]),
                None,
                Some(&input),
            )? {
                return Ok(Err(format!("hook exited non-zero: {c}")));
            }
        }
        // the slot runs one command through the chosen shell with -lic, as SETUP and VERIFY do
        let login = self.env.get(names::LOGIN_SHELL_VAR).unwrap_or_default();
        for (shell, what) in [
            (SlotShell::Fixed, "BANTO_SHELL=/bin/sh".to_string()),
            (
                SlotShell::Login(login),
                format!("no BANTO_SHELL, SHELL={login}"),
            ),
        ] {
            log_line(log, &format!("== slot ({what})"))?;
            if !step(
                fake_env(d, &sm.link, &shell, self.kind).args([
                    "slot",
                    "--",
                    r#"echo "shell: $0""#,
                ]),
                None,
                None,
            )? {
                return Ok(Err(format!("slot failed ({what})")));
            }
        }
        Ok(Ok(()))
    }

    /// Step 5: With a ledger: copy it (the real one is only read), check the approval and the major on the copy and open
    /// the copy with the new version. Without one: only a first install goes on. Returns the note and the folder of
    /// the fakes for the post-install checks.
    fn ledger_gates(&mut self) -> Res<(String, PathBuf)> {
        if !self.p.db.exists() {
            if matches!(self.opts.approval, Approval::Answer { .. }) {
                return Err(self.fail(
                    "ng-approval",
                    &format!(
                        "no ledger ({}); for a first install without a ledger, use {INSTALL_FIRST}",
                        self.p.db.display()
                    ),
                ));
            }
            let post = self.tmp.join("post");
            fake_dir(&post, &self.files)?;
            return Ok(("no ledger (skipped the copy check)".into(), post));
        }
        let (id, job) = match &self.opts.approval {
            Approval::First => {
                return Err(self.fail(
                    "ng-approval",
                    &format!(
                        "{INSTALL_FIRST} although a ledger exists (pass the approval answer as {INSTALL_APPROVED} \
                         <message ID> {INSTALL_JOB} <job>)"
                    ),
                ));
            }
            Approval::Answer { id, job } => (*id, job.clone()),
        };
        let copy = self.tmp.join("copy");
        fake_dir(&copy, &self.files)?;
        let db = copy.join("root").join(names::DB_FILE);
        if let Err(why) = copy_ledger(&self.p.db, &db, &self.tmp.join("lc")) {
            eprintln!("{why}");
            return Err(self.fail("ng-ledger", "cannot make a copy of the ledger"));
        }
        let commit = match &self.opts.source {
            Source::Commit { repo, sha, .. } => Some((repo.as_path(), sha.as_str())),
            Source::Release => None,
        };
        if let Err(why) = gate_check(&db, id, &job, commit) {
            return Err(self.fail(
                "ng-approval",
                &format!("cannot confirm install approval: {why}"),
            ));
        }
        let note = format!("ledger, approval {id} (job {job})");
        self.hist_job.clone_from(&job);
        self.major_check(&db, &job)?;
        let log = self.tmp.join("ledger.log");
        let (o, e) = to_log(&log)?;
        if !run_until(
            fake_env(&copy, &self.stage.join(BIN), &SlotShell::Fixed, self.kind).arg("status"),
            None,
            o,
            e,
            Instant::now() + LIMIT,
        )? {
            tail(&log, 30);
            return Err(self.fail("ng-ledger", "the new version cannot open the ledger copy"));
        }
        Ok((note, copy))
    }

    /// The major gate: when the ledger major of this version is higher than that of the copy and the copy has jobs
    /// other than `job` that are not done, refuse with ng-major and exit 6 (no switch, no waiting).
    fn major_check(&self, db: &Path, job: &str) -> Res<()> {
        let read = || -> rusqlite::Result<(String, Vec<String>)> {
            let c = rusqlite::Connection::open(db)?;
            let v: String = c.query_row(
                "SELECT value FROM meta WHERE key=?1",
                [crate::ledger::META_SCHEMA_VERSION],
                |r| r.get(0),
            )?;
            let mut st = c.prepare(
                "SELECT name || ' (' || state || ')' FROM jobs WHERE state <> 'done' AND name <> ?1 ORDER BY name",
            )?;
            let left = st
                .query_map([job], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            Ok((v, left))
        };
        let Ok((v, left)) = read() else {
            return Err(self.fail(
                "ng-major",
                "cannot read schema_version or the jobs of the ledger copy",
            ));
        };
        let Some(cur) = v
            .split_once('.')
            .and_then(|(m, n)| n.parse::<u32>().ok().and(m.parse::<u32>().ok()))
        else {
            return Err(self.fail(
                "ng-major",
                &format!("schema_version of the ledger copy is not M.N: {v}"),
            ));
        };
        // the ledger major of the version placed (the schema of its version --json)
        let Some(new) = version_json(&self.stage.join(BIN), &self.tmp).and_then(|v| {
            v.get("schema")?
                .as_str()?
                .split_once('.')?
                .0
                .parse::<u32>()
                .ok()
        }) else {
            return Err(self.fail(
                "ng-major",
                "cannot read the ledger version (schema) of the new version",
            ));
        };
        if new <= cur || left.is_empty() {
            return Ok(());
        }
        let n = left.len();
        self.record(
            "ng-major",
            &format!("ledger major {cur} to {new}, jobs not done: {n}"),
        )?;
        Err(Fail::new(
            exit_code(INSTALL_EXIT_MAJOR),
            format!(
                "the ledger major goes up ({cur} to {new}), but {n} jobs other than {job} are not done: {}. Not \
                 switched (current version: {}). Wrote ng-major to history",
                left.join(", "),
                self.cur_or("none")
            ),
            "run the same command again after those jobs end",
        ))
    }

    /// The environment of bnt when it runs the agents (HOME, PATH, LANG, and the place override and settings folder of each
    /// agent).
    fn agent_env(&self, prog: &Path) -> Command {
        let mut c = Command::new(prog);
        c.env_clear()
            .env("HOME", &self.p.home)
            .env("PATH", self.env.get("PATH").unwrap_or("/usr/bin:/bin"));
        // the places and settings folders of every agent: the Codex plugin goes in too when codex is found
        for k in std::iter::once("LANG".to_string()).chain(agent::tool_vars()) {
            if let Some(v) = self.env.get(&k) {
                c.env(&k, v);
            }
        }
        c
    }

    /// Step 5': Put the plugin at ~/PLUGIN_DIR_REL and install it in the user scope with the new version (the plugin before
    /// is moved aside and comes back on failure). Returns whether its hooks.json changed.
    fn place_plugin(&self, guard: &mut Cleanup, moved: bool) -> Res<bool> {
        let staged = self.stage.join("plugin");
        let hooks = agent::profile(self.kind).plugin_hooks_json;
        let changed =
            fs::read(self.p.plugin_dir.join(hooks)).ok() != fs::read(staged.join(hooks)).ok();
        let _ = fs::remove_dir_all(&guard.plugin_new);
        self.files
            .write(bundle::PLUGIN_DIR, &guard.plugin_new, &self.p.home)?;
        if self.p.plugin_dir.exists() {
            let old = PathBuf::from(format!(
                "{}.old.{}",
                self.p.plugin_dir.display(),
                std::process::id()
            ));
            fs::rename(&self.p.plugin_dir, &old)?;
            guard.plugin_old = Some(old);
        }
        fs::rename(&guard.plugin_new, &self.p.plugin_dir)?;
        let mut c = self.agent_env(&self.stage.join(BIN));
        c.args(["hook", names::HOOK_INSTALL_PLUGIN]);
        if moved {
            c.arg(names::HOOK_PLUGIN_MOVED);
        }
        let ok = c.stdin(Stdio::null()).status().is_ok_and(|s| s.success());
        if !ok {
            let _ = fs::remove_dir_all(&self.p.plugin_dir);
            if let Some(old) = guard.plugin_old.take() {
                fs::rename(old, &self.p.plugin_dir)?;
            }
            return Err(self.fail(
                "ng-plugin",
                &format!(
                    "cannot install the {BIN} plugin at user scope ({} hook {})",
                    self.stage.join(BIN).display(),
                    names::HOOK_INSTALL_PLUGIN
                ),
            ));
        }
        if let Some(old) = guard.plugin_old.take() {
            fs::remove_dir_all(old)?;
        }
        Ok(changed)
    }

    /// Step 6: Move the version into releases/<hash>/, switch the symlinks, the guides, bnt-rollback and the sdk-host
    /// entry, then remove the bnt hooks from settings.json with the new version. Returns the failed check, if any.
    fn switch(&self) -> Res<Option<String>> {
        let to = self.p.rel.join(&self.hash);
        fs::create_dir_all(&to)?;
        for part in [BIN, names::STATS_BIN] {
            fs::rename(self.stage.join(part), to.join(part))?;
        }
        for part in ["plugin", "docs", "sdk-host"] {
            let _ = fs::remove_dir_all(to.join(part));
            fs::rename(self.stage.join(part), to.join(part))?;
        }
        fs::File::open(&to)?.set_modified(std::time::SystemTime::now())?;
        relink(&to.join(BIN), &self.p.link)?;
        relink(&to.join(names::STATS_BIN), &self.p.stats_link)?;
        // the guides come from the version's copy
        let mine: Vec<String> = fs::read_dir(to.join("docs"))?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        for n in &mine {
            replace_file(
                &self.p.docs.join(n),
                &fs::read(to.join("docs").join(n))?,
                false,
            )?;
        }
        // only after they are in place, remove the guides this version does not have that some version shipped
        for e in fs::read_dir(&self.p.rel)? {
            let Ok(docs) = e.map(|e| e.path().join("docs")) else {
                continue;
            };
            let Ok(list) = fs::read_dir(&docs) else {
                continue;
            };
            for f in list.flatten() {
                let n = f.file_name().to_string_lossy().into_owned();
                if n.ends_with(".md") && !mine.contains(&n) && self.p.docs.join(&n).is_file() {
                    fs::remove_file(self.p.docs.join(&n))?;
                }
            }
        }
        replace_file(
            &self.p.rollback,
            self.files.text(bundle::ROLLBACK.path)?.as_bytes(),
            true,
        )?;
        // the source install script that earlier versions placed next to bnt-rollback is gone: an old copy would
        // install without the checks of this version
        let retired = self.p.rollback.with_file_name(format!("{BIN}-install"));
        if retired.is_file() {
            fs::remove_file(&retired)?;
        }
        let launcher = to.join("sdk-host/launcher/bnt-sdk-host");
        if let Some(d) = self.p.sdk_entry.parent() {
            fs::create_dir_all(d)?;
        }
        replace_file(&self.p.sdk_entry, &fs::read(launcher)?, true)?;
        let ok = self
            .agent_env(&self.p.link)
            .args(["hook", names::HOOK_SYNC_SETTINGS])
            .stdin(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return Ok(None);
        }
        eprintln!(
            "{BIN} {WORD} install: Warning: could not remove the {BIN} hooks from settings.json ({} hook {})",
            self.p.link.display(),
            names::HOOK_SYNC_SETTINGS
        );
        Ok(Some(names::HOOK_SYNC_SETTINGS.to_string()))
    }

    /// What bnt made in its place before the move ([`names::OLD_PLACE_REL`]), relative to that place: the binary links,
    /// bnt-rollback, the plugin's files, the sdk-host entry and the guides some version shipped.
    fn old_parts(&self) -> Res<OldParts> {
        // the parts, relative to the place (the same names as in the new place)
        let rel = |p: &Path| -> PathBuf {
            p.strip_prefix(self.p.home.join(names::DOCS_DIR_REL))
                .map(Path::to_path_buf)
                .unwrap_or_default()
        };
        let mut files: Vec<PathBuf> = [
            &self.p.link,
            &self.p.stats_link,
            &self.p.rollback,
            &self.p.sdk_entry,
        ]
        .iter()
        .map(|p| rel(p))
        .collect();
        files.push(rel(&self.p.rollback).with_file_name(format!("{BIN}-install")));
        // the plugin, file by file (a file the user put in the folder is not bnt's)
        let plugin = rel(&self.p.plugin_dir);
        files.extend(
            self.files
                .under(bundle::PLUGIN_DIR)
                .map(|(r, _)| plugin.join(r)),
        );
        // the guides of this version and those that some version shipped (releases/*/docs/)
        let mut guides: Vec<String> = self
            .files
            .under(bundle::DOCS_DIR)
            .map(|(n, _)| n.to_string())
            .collect();
        for e in fs::read_dir(&self.p.rel)?.flatten() {
            for f in fs::read_dir(e.path().join("docs"))
                .into_iter()
                .flatten()
                .flatten()
            {
                guides.push(f.file_name().to_string_lossy().into_owned());
            }
        }
        files.extend(
            guides
                .iter()
                .filter(|n| n.ends_with(".md"))
                .map(PathBuf::from),
        );
        // what a stopped install leaves next to a part: <file>.tmp.<pid>, <plugin>.new.<pid>, <plugin>.old.<pid>
        let mut heads = files.clone();
        heads.push(plugin);
        Ok(OldParts { files, heads })
    }

    /// Step 6': Removes from the old place ([`names::OLD_PLACE_REL`]) only what bnt made there (`parts`), then the
    /// folders that became empty by it. Returns what is left: bnt did not make it, so it is not removed. A symlink or a
    /// file at the old path is left as it is.
    fn retire_old_place(&self, parts: &OldParts) -> Res<Vec<PathBuf>> {
        let old = &self.p.old;
        if !fs::symlink_metadata(old)?.is_dir() {
            return Ok(vec![old.clone()]);
        }
        let mut left = Vec::new();
        if retire_walk(old, Path::new(""), parts, &mut left)? && fs::read_dir(old)?.next().is_none()
        {
            fs::remove_dir(old)?;
        }
        Ok(left)
    }

    /// Step 7: Keep the 5 newest (mtime order), this version, the recent versions of history (the 5 last ok install and
    /// seed lines) and those that a running process has in its command line (no pruning when ps cannot be read).
    fn prune(&self) -> Res<()> {
        let mut keep: Vec<String> = Vec::new();
        let text = fs::read_to_string(&self.p.history).unwrap_or_default();
        for l in text.lines().rev().filter(|l| !l.starts_with('#')) {
            let f: Vec<&str> = l.split('\t').collect();
            if f.len() >= 5
                && (f[1] == "install" || f[1] == "seed")
                && f[4] == "ok"
                && !keep.iter().any(|k| k == f[2])
            {
                keep.push(f[2].to_string());
                if keep.len() == 5 {
                    break;
                }
            }
        }
        let procs = crate::sys::tool("ps")
            .and_then(|mut c| c.args(["-axww", "-o", "command="]).output().ok())
            .filter(|o| o.status.success() && !o.stdout.is_empty())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        if procs.is_none() {
            eprintln!(
                "{BIN} {WORD} install: Warning: cannot read processes with ps, so old versions are not pruned"
            );
        }
        let mut dirs: Vec<(std::time::SystemTime, String)> = fs::read_dir(&self.p.rel)?
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                let n = e.file_name().into_string().ok()?;
                (!n.starts_with('.')).then_some((e.metadata().ok()?.modified().ok()?, n))
            })
            .collect();
        dirs.sort_by(|a, b| b.cmp(a));
        for (_, d) in dirs.iter().skip(5) {
            if *d == self.hash || keep.contains(d) {
                continue;
            }
            let Some(ps) = &procs else { continue };
            if ps.contains(&format!("{}/{d}/", self.p.rel.display())) {
                println!("Kept (in use): {d}");
                continue;
            }
            fs::remove_dir_all(self.p.rel.join(d))?;
        }
        Ok(())
    }

    /// Step 6'': `bnt banto home` of the new version writes the banto home (`<state root>/banto/home`): only the agent's
    /// instructions file and the copy of the banto guide; other files there are not touched. The projects come from the
    /// ledger copy of step 5 (the real ledger is not opened). Some(the NG word) when it fails.
    fn banto_home(&self, post: &Path) -> Option<String> {
        let shown = format!("{} banto {}", self.p.link.display(), names::BANTO_HOME_CMD);
        let mut c = self.agent_env(&self.p.link);
        c.args([
            "banto",
            names::BANTO_HOME_CMD,
            &format!("--{}", names::BANTO_HOME_LEDGER_FLAG),
        ])
        .arg(post.join("root").join(names::DB_FILE));
        let ok = to_stdout()
            .and_then(|(o, e)| run_until(&mut c, None, o, e, Instant::now() + LIMIT))
            .unwrap_or(false);
        if ok {
            return None;
        }
        eprintln!("Warning: could not create or refresh the banto home ({shown})");
        Some(format!("banto {}", names::BANTO_HOME_CMD))
    }

    /// Step 8: version, doctor and status --brief of the installed version and bnt-stats --json, in the real HOME on the
    /// ledger copy (the real one is not opened) with the fakes. A nonzero one does not undo the switch: exit 5.
    fn post_checks(&self, post: &Path, sync_ng: Option<String>) -> Res<()> {
        let mut ng: Vec<String> = sync_ng.into_iter().collect();
        let checks: [(&Path, &[&str]); 4] = [
            (&self.p.link, &["version"]),
            (&self.p.link, &["doctor"]),
            (&self.p.link, &["status", "--brief"]),
            (&self.p.stats_link, &["--json"]),
        ];
        for (prog, args) in checks {
            let shown = format!("{} {}", prog.display(), args.join(" "));
            println!("== check: {shown}");
            let mut c = self.agent_env(prog);
            c.args(args)
                .env(env_var(names::ROOT), post.join("root"))
                .env(env_var(names::HC_BIN), post.join("hc"))
                .env(env_var(names::HC_CHECK_TIMEOUT_MS), FAKE_HC_CHECK_MS)
                .env(env_var("GH_BIN"), post.join("no-gh"))
                .env(env_var("HERDR_APP_BIN"), post.join("no-herdr-app"));
            // on a ledger copy, doctor compares the banto home of the root it was copied from (only the path)
            if self.p.db.exists()
                && let Some(real) = self.p.db.parent()
            {
                c.env(env_var(names::LEDGER_COPY_OF), real);
            }
            let (o, e) = if prog == self.p.stats_link {
                (Stdio::null(), Stdio::null())
            } else {
                to_stdout()?
            };
            if !run_until(&mut c, None, o, e, Instant::now() + LIMIT)? {
                ng.push(if prog == self.p.stats_link {
                    format!("{} {}", names::STATS_BIN, args.join(" "))
                } else {
                    args.join(" ")
                });
            }
        }
        if ng.is_empty() {
            return Ok(());
        }
        Err(Fail::new(
            exit_code(INSTALL_EXIT_CHECK),
            format!(
                "Warning: a post-install check exited non-zero: {}. The switch was not undone (current version: {})",
                ng.join(", "),
                self.hash
            ),
            format!(
                "read the output above and decide whether to fix it or go back to the previous version with {}",
                self.p.rollback.display()
            ),
        ))
    }
}

/// What bnt made in its old place, relative to it ([`Run::old_parts`]).
struct OldParts {
    /// The files bnt wrote
    files: Vec<PathBuf>,
    /// The parts a stopped install leaves copies next to (`<part>.tmp.<pid>`, `.new.<pid>`, `.old.<pid>`)
    heads: Vec<PathBuf>,
}

impl OldParts {
    fn is_made(&self, r: &Path) -> bool {
        self.files.iter().any(|m| r == m)
            || self.heads.iter().any(|m| {
                r.parent() == m.parent()
                    && r.file_name().zip(m.file_name()).is_some_and(|(a, b)| {
                        let (a, b) = (a.to_string_lossy(), b.to_string_lossy());
                        [".tmp.", ".new.", ".old."]
                            .iter()
                            .any(|s| a.starts_with(&format!("{b}{s}")))
                    })
            })
    }
}

/// Whether `dir` (at `rel` under the old place) holds anything bnt made.
fn holds_made(dir: &Path, rel: &Path, parts: &OldParts) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().any(|e| {
        let r = rel.join(e.file_name());
        parts.is_made(&r)
            || (e.file_type().is_ok_and(|t| t.is_dir()) && holds_made(&e.path(), &r, parts))
    })
}

/// Removes the entries of `dir` (at `rel` under the old place) that bnt made, goes into the other folders, and removes
/// a folder that became empty because something was removed from it (an empty folder of the user stays). What is kept
/// goes to `left`. Returns whether it removed anything.
fn retire_walk(dir: &Path, rel: &Path, parts: &OldParts, left: &mut Vec<PathBuf>) -> Res<bool> {
    let mut names: Vec<_> = fs::read_dir(dir)?
        .flatten()
        .map(|e| e.file_name())
        .collect();
    names.sort();
    let mut removed = false;
    for n in names {
        let p = dir.join(&n);
        let r = rel.join(&n);
        let meta = fs::symlink_metadata(&p)?;
        if parts.is_made(&r) {
            if meta.is_dir() {
                fs::remove_dir_all(&p)?;
            } else {
                fs::remove_file(&p)?;
            }
            removed = true;
        } else if meta.is_dir() {
            if retire_walk(&p, &r, parts, left)? && fs::read_dir(&p)?.next().is_none() {
                fs::remove_dir(&p)?;
                removed = true;
            } else if fs::read_dir(&p)?.next().is_none() {
                left.push(p);
            }
        } else {
            left.push(p);
        }
    }
    Ok(removed)
}

/// Points the symlink `link` at `to` (a new link renamed over the old one).
fn relink(to: &Path, link: &Path) -> Res<()> {
    let tmp = PathBuf::from(format!("{}.tmp.{}", link.display(), std::process::id()));
    let _ = fs::remove_file(&tmp);
    std::os::unix::fs::symlink(to, &tmp)?;
    fs::rename(&tmp, link)?;
    Ok(())
}

/// Copies the real ledger (banto.db and banto.db-wal if present) to `dst` with plain reads, twice, until both copies
/// are the same (a writer between them would make them differ). The real one is never opened by sqlite: as the last
/// connection it would checkpoint the WAL when it closes. `scratch` is a throwaway folder.
fn copy_ledger(db: &Path, dst: &Path, scratch: &Path) -> Result<(), String> {
    let wal = |p: &Path| PathBuf::from(format!("{}-wal", p.display()));
    let io = |e: std::io::Error| e.to_string();
    for _ in 0..5 {
        let _ = fs::remove_dir_all(scratch);
        let (a, b) = (scratch.join("a"), scratch.join("b"));
        for s in [&a, &b] {
            fs::create_dir_all(s).map_err(io)?;
            fs::copy(db, s.join(names::DB_FILE)).map_err(io)?;
            if wal(db).is_file() {
                fs::copy(wal(db), wal(&s.join(names::DB_FILE))).map_err(io)?;
            }
        }
        let same = |x: &Path, y: &Path| fs::read(x).ok() == fs::read(y).ok();
        let (ad, bd) = (a.join(names::DB_FILE), b.join(names::DB_FILE));
        if !same(&ad, &bd) || !same(&wal(&ad), &wal(&bd)) {
            continue;
        }
        if let Some(d) = dst.parent() {
            fs::create_dir_all(d).map_err(io)?;
        }
        if wal(&ad).is_file() {
            fs::rename(wal(&ad), wal(dst)).map_err(io)?;
        }
        fs::rename(&ad, dst).map_err(io)?;
        let _ = fs::remove_dir_all(scratch);
        return Ok(());
    }
    Err("writes kept coming, so 5 copies did not match".into())
}

/// The approval gate on the ledger copy: message `id` is an answer, not withdrawn, of job `job`, has install in
/// approve, and is not older than the job's merge approval; for a source install (`commit`: the repo and the SHA), the
/// job's repo is the same git as the repo, and the SHA is the job's merged head ([`crate::approval::merged_head`]) or a
/// commit on the job's base that contains it. Otherwise the reason.
fn gate_check(db: &Path, id: i64, job: &str, commit: Option<(&Path, &str)>) -> Result<(), String> {
    let c =
        rusqlite::Connection::open(db).map_err(|e| format!("cannot open the ledger copy: {e}"))?;
    let row = c.query_row(
        "SELECT kind, superseded, job, coalesce(approve, '') FROM messages WHERE id=?1",
        [id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        },
    );
    let (kind, superseded, of_job, approve) = match row {
        Ok(r) => r,
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            return Err(format!("message {id} is not in the ledger"));
        }
        Err(e) => return Err(format!("cannot read the message in the ledger copy: {e}")),
    };
    if kind != "answer" {
        return Err(format!("message {id} is not an answer ({kind})"));
    }
    if superseded != 0 {
        return Err(format!("message {id} is withdrawn"));
    }
    if of_job != job {
        return Err(format!(
            "message {id} is an answer for job {of_job} (installing {job})"
        ));
    }
    if !crate::approval::kinds(&approve)
        .iter()
        .any(|a| a == "install")
    {
        let shown = if approve.is_empty() { "none" } else { &approve };
        return Err(format!(
            "message {id} is not install approval (approve={shown}; a text answer is not read as approval)"
        ));
    }
    // as bnt next does (the same query), an install approval older than the job's merge approval does not count
    let newer = crate::approval::merge_after(&c, job, id).map_err(|e| {
        format!(
            "cannot read the merge approval in the ledger copy: {}",
            e.msg
        )
    })?;
    if let Some(merge) = newer {
        return Err(format!(
            "message {id} is install approval older than the merge approval {merge} of job {job}"
        ));
    }
    let Some((want, sha)) = commit else {
        return Ok(());
    };
    let (have, base): (String, Option<String>) = c
        .query_row(
            "SELECT coalesce(repo, ''), base FROM jobs WHERE name=?1",
            [job],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or_default();
    if have.is_empty() {
        return Err(format!("the repo of job {job} is not in the ledger"));
    }
    let common = |dir: &Path| {
        crate::ext::git::git(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .ok()
        .filter(|r| r.ok())
        .and_then(|r| fs::canonicalize(r.stdout.trim()).ok())
    };
    let w = common(want).ok_or_else(|| {
        format!(
            "cannot read the git of the repo to install: {}",
            want.display()
        )
    })?;
    let h = common(Path::new(&have))
        .ok_or_else(|| format!("cannot read the git of the repo of job {job}: {have}"))?;
    if w != h {
        return Err(format!(
            "the repo of job {job} ({have}) is a different git from the repo to install ({})",
            want.display()
        ));
    }
    let merged = crate::approval::merged_head(&c, job)
        .map_err(|e| format!("cannot read the merged head in the ledger copy: {}", e.msg))?
        .ok_or_else(|| format!("job {job} has no merged head in the ledger (installing {sha})"))?;
    if crate::ext::git::same_sha(sha, &merged) {
        return Ok(());
    }
    let base = base.unwrap_or_else(|| crate::ext::git::default_base(want).name().to_string());
    let ancestor = |a: &str, b: &str| crate::ext::git::is_ancestor(want, a, b).unwrap_or(false);
    let on_base = [
        format!("refs/heads/{base}"),
        format!("refs/remotes/{}/{base}", crate::sync::REMOTE),
    ]
    .iter()
    .any(|r| ancestor(sha, r));
    if !(on_base && ancestor(&merged, sha)) {
        return Err(format!(
            "{sha} is not the merged head {} of job {job} or a commit on {base} that contains it",
            crate::flow::short(&merged)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_reads_the_three_numbers() {
        assert_eq!(semver("0.10.2"), Some((0, 10, 2)));
        assert_eq!(semver("1.2.3-rc.1"), Some((1, 2, 3)));
        assert_eq!(semver("1.2"), None);
        assert_eq!(semver("x.2.3"), None);
        assert!(semver("0.10.0") > semver("0.9.9"));
    }
}
