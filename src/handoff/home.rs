//! The banto home: the folder the banto's agent starts in, `<state root>/<BANTO_DIR>/<BANTO_HOME_DIR>`. bnt owns two
//! files in it and rewrites only those: the generated instructions file of the agent (`CLAUDE.md` for Claude Code: a
//! header, the import of the guide and one line per project) and the copy of the installed banto guide. The agent does
//! not load an import of a file outside the folder in a non-interactive session, so the guide is copied in. Every other
//! file stays as it is.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use crate::agent::{self, HomeFiles};
use crate::ctx::Args;
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::names::{self, BIN};

/// The banto home under a state root.
pub fn dir(root: &Path) -> PathBuf {
    root.join(names::BANTO_DIR).join(names::BANTO_HOME_DIR)
}

/// Is `p` the banto home under `root` (both resolved when they exist).
pub fn is_home(root: &Path, p: &Path) -> bool {
    let canon = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(p) == canon(&dir(root))
}

/// The warning for a terminal banto whose agent the user started by hand outside the home (bnt starts only the SDK
/// banto, and starts it in the home). None when `cwd` is the home.
pub fn cwd_warning(root: &Path, cwd: &Path) -> Option<String> {
    if is_home(root, cwd) {
        return None;
    }
    Some(format!(
        "Warning: this banto's agent runs in {}, not in the banto home {} (it loads that folder's instructions and not the banto guide). Fix: end this agent, start it in {} and run {BIN} banto register",
        cwd.display(),
        dir(root).display(),
        dir(root).display()
    ))
}

/// The banto's home files ([`agent::BANTO`] has them).
fn files() -> Res<HomeFiles> {
    agent::profile(agent::BANTO)
        .home_files
        .ok_or_else(|| Fail::internal("the banto's agent has no home files"))
}

/// What [`ensure`] did.
pub struct Made {
    pub dir: PathBuf,
    /// The installed guide that was copied in (None: not installed, the home keeps the copy it had)
    pub guide: Option<PathBuf>,
    /// The files bnt rewrote because their content changed
    pub wrote: Vec<&'static str>,
    /// Projects listed in the instructions file
    pub projects: usize,
}

/// Creates the home if missing and (re)writes the files bnt owns when their content differs. Never deletes or touches
/// other files in the folder. The projects come from the state root's ledger.
pub fn ensure(env: &Env) -> Res<Made> {
    ensure_from(env, None)
}

/// [`ensure`], reading the projects from the ledger file `ledger` instead of the state root's (`bnt self install` passes
/// its copy, because it never opens the real one: even a read-only open can end the real WAL).
pub fn ensure_from(env: &Env, ledger: Option<&Path>) -> Res<Made> {
    let f = files()?;
    let root = env.state_root()?;
    let home = dir(&root);
    fs::create_dir_all(&home)?;
    let mut wrote = Vec::new();
    let src = env.home()?.join(names::DOCS_DIR_REL).join(names::BANTO_DOC);
    let guide = match fs::read(&src) {
        Ok(body) => {
            if put(&home.join(names::BANTO_DOC), &body)? {
                wrote.push(names::BANTO_DOC);
            }
            Some(src)
        }
        Err(_) => None,
    };
    let db = ledger.map_or_else(|| root.join(names::DB_FILE), Path::to_path_buf);
    let projects = projects(&db);
    if put(&home.join(f.main), instructions(&f, &projects).as_bytes())? {
        wrote.push(f.main);
    }
    Ok(Made {
        dir: home,
        guide,
        wrote,
        projects: projects.len(),
    })
}

/// Writes `body` to `path` through a temporary file and a rename, only when the content differs. True if written.
fn put(path: &Path, body: &[u8]) -> Res<bool> {
    if fs::read(path).ok().as_deref() == Some(body) {
        return Ok(false);
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.tmp.{}", std::process::id()));
    fs::write(&tmp, body)?;
    fs::rename(&tmp, path)?;
    Ok(true)
}

/// The projects bnt knows a local path for: from the ledger's jobs (read only; no ledger, no projects), the repo of each
/// project's latest job whose repo is the root of a git work tree now (a `.git` in it; a kind machine job may point at a
/// plain folder). A project with no such row is not listed. Sorted by name.
fn projects(db: &Path) -> Vec<(String, String)> {
    if !db.is_file() {
        return Vec::new();
    }
    let read = || -> rusqlite::Result<Vec<(String, String)>> {
        let c = Connection::open_with_flags(
            db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        c.busy_timeout(std::time::Duration::from_secs(5))?;
        let mut st = c.prepare(
            "SELECT project, repo FROM jobs WHERE repo IS NOT NULL AND repo <> ''
             ORDER BY created_at DESC, rowid DESC",
        )?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        rows.collect()
    };
    let rows = match read() {
        Ok(r) => r,
        Err(e) => {
            eprintln!(
                "Warning: cannot read the projects from the ledger ({e}); the banto home lists none"
            );
            return Vec::new();
        }
    };
    let mut out: Vec<(String, String)> = Vec::new();
    for (p, repo) in rows {
        if out.iter().any(|(q, _)| *q == p) || !Path::new(&repo).join(".git").exists() {
            continue;
        }
        out.push((p, repo));
    }
    out.sort();
    out
}

/// The generated instructions file.
fn instructions(f: &HomeFiles, projects: &[(String, String)]) -> String {
    let mut s = format!(
        "# Banto home\n\n\
         {BIN} writes this file (`{BIN} banto {cmd}`, run by every install and by `{BIN} banto start --sdk`) and \
         overwrites hand edits. Put your own additions in `{local}` in this folder (the agent loads it by itself).\n\n\
         This folder is the banto's home: the banto's agent starts here. The banto guide below is the copy of the \
         installed guide that {BIN} keeps in this folder.\n\n\
         {import}{doc}\n\n\
         ## Projects\n\n\
         One line per project with a local path in the ledger (name: path). Each project's own rules are in its folder; \
         a lead reads them, the banto does not need them.\n\n",
        cmd = names::BANTO_HOME_CMD,
        local = f.local,
        import = f.import,
        doc = names::BANTO_DOC,
    );
    if projects.is_empty() {
        s.push_str("- none yet\n");
    }
    for (p, r) in projects {
        s.push_str(&format!("- {p}: {r}\n"));
    }
    s
}

/// `bnt banto home [--ledger <file>]`: creates or refreshes the banto home and prints where it is (`--ledger`: the
/// ledger file to read the projects from; `bnt self install` passes its copy).
pub fn cmd_home(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} banto {} [--{} <ledger file>]",
        names::BANTO_HOME_CMD,
        names::BANTO_HOME_LEDGER_FLAG
    );
    let a = Args::parse(rest, &[names::BANTO_HOME_LEDGER_FLAG], &[], &usage)?;
    if !a.pos.is_empty() {
        return Err(Fail::usage(
            format!(
                "banto {} takes no positional arguments",
                names::BANTO_HOME_CMD
            ),
            usage,
        ));
    }
    let m = ensure_from(env, a.val(names::BANTO_HOME_LEDGER_FLAG).map(Path::new))?;
    print_made(&m);
    Ok(())
}

/// The line of [`ensure`]'s result (and the warning when the guide is not installed).
pub fn print_made(m: &Made) {
    if m.guide.is_none() {
        eprintln!(
            "Warning: the banto guide is not installed (~/{}/{}); the banto home keeps the copy it had. Fix: install {BIN} ({BIN} self install)",
            names::DOCS_DIR_REL,
            names::BANTO_DOC
        );
    }
    println!(
        "Banto home: {} ({}, {} project(s))",
        m.dir.display(),
        if m.wrote.is_empty() {
            "unchanged".to_string()
        } else {
            format!("wrote {}", m.wrote.join(", "))
        },
        m.projects
    );
}
