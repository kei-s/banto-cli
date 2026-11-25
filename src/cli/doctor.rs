//! `doctor`

use std::fs::{self};
use std::path::Path;

use crate::config::{self, Config, Level};
use crate::context;
use crate::ctx::no_args;
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::hc;
use crate::hook;
use crate::ledger::{self, Ledger};
use crate::names::{self, BIN};
use crate::report;
use crate::timefmt;
use crate::version_json;

pub(super) fn cmd_doctor(rest: &[String], env: &Env) -> Res<()> {
    no_args(rest, &format!("{BIN} doctor"))?;
    let mut ng: Vec<String> = Vec::new();
    let me = std::env::current_exe().and_then(fs::canonicalize).ok();
    println!(
        "Self: {}",
        me.as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "unknown".into())
    );
    println!("version: {}", version_json());
    match hook::path_banto(env) {
        hook::PathBanto::Missing => println!(
            "{BIN} on PATH: none (guides and hooks call ~/{})",
            names::BIN_LINK_REL
        ),
        hook::PathBanto::SameFile { path, against } => {
            println!("{BIN} on PATH: {} (same file as {against})", path.display())
        }
        hook::PathBanto::SameVersion { path, against } => {
            println!(
                "{BIN} on PATH: {} (same version as {against})",
                path.display()
            )
        }
        hook::PathBanto::Differs {
            path,
            against,
            path_ver,
            against_ver,
        } => println!(
            "{}",
            hook::path_version_warning(&path, &against, &path_ver, &against_ver)
        ),
        hook::PathBanto::Unknown { path, against } => println!(
            "Warning: cannot compare the version of the first {BIN} on PATH, {}, with {against} (cannot read version --json. Guides and hooks call the absolute path ~/{})",
            path.display(),
            names::BIN_LINK_REL
        ),
    }
    doctor_old_place(env, &mut ng);
    doctor_config(env, &mut ng);
    let cfg = Config::load(env);
    let agent = match cfg.agent_kind(env) {
        Ok(k) => k,
        Err(f) => {
            ng.push(format!("{} (fix: {})", f.msg, f.fix));
            crate::agent::DEFAULT
        }
    };
    println!(
        "Agent: {agent} ([{}] {})",
        names::AGENT_TABLE,
        names::AGENT_KEY_KIND
    );
    crate::agent::doctor(agent, env, &mut ng);
    hook::doctor_tools(&mut ng);
    crate::agent::guard_doctor(agent, env, cfg.guards(), cfg.guards_dropped(), &mut ng);
    let root = env.state_root()?;
    println!("Root: {}", root.display());
    let free = crate::space::free_bytes(&root);
    let need = crate::space::min_free_bytes();
    match free {
        Some(f) => {
            println!(
                "Free space: {} MB (writes need {} MB)",
                f / (1024 * 1024),
                need / (1024 * 1024)
            );
            if f < need {
                ng.push("not enough free space (commands that write exit 11)".into());
            }
        }
        None => println!("Free space: unreadable"),
    }
    match Ledger::open(&root) {
        Ok(mut l) => {
            // doctor only reads; the hc check record (meta) is small, so it is written without the free-space check
            l.space_guard = false;
            let r = l.read(|tx| {
                let mode: String = tx.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
                let check: String = tx.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
                let mut missing = Vec::new();
                for t in ledger::TABLES {
                    let n: i64 = tx.query_row(
                        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                        [t],
                        |r| r.get(0),
                    )?;
                    if n == 0 {
                        missing.push(*t);
                    }
                }
                let banto = context::banto_term(tx)?;
                Ok((
                    report::schema_line(tx)?,
                    mode,
                    check,
                    missing.join(","),
                    banto,
                ))
            });
            match r {
                Ok((schema, mode, check, missing, banto)) => {
                    println!("{schema}");
                    println!("journal_mode: {mode}");
                    println!("quick_check: {check}");
                    if !mode.eq_ignore_ascii_case("wal") {
                        ng.push("the ledger is not in WAL mode".into());
                    }
                    if check != "ok" {
                        ng.push(format!("quick_check is not ok ({check})"));
                    }
                    if !missing.is_empty() {
                        ng.push(format!("missing tables: {missing}"));
                    }
                    match banto {
                        Some(t) => println!("Banto: terminal {t}"),
                        None => println!("Banto: not registered ({BIN} banto register)"),
                    }
                }
                Err(f) => ng.push(format!("cannot read the ledger: {}", f.msg)),
            }
            let status = root.join(names::STATUS_FILE);
            match crate::sys::mtime_ms(&status) {
                Some(ms) => {
                    println!(
                        "{}: last updated {}",
                        names::STATUS_FILE,
                        timefmt::local_full(ms)
                    );
                }
                None => println!(
                    "{}: not yet (the first write creates it)",
                    names::STATUS_FILE
                ),
            }
            let backups = fs::read_dir(root.join(names::BACKUP_DIR))
                .map(|d| d.filter_map(Result::ok).count())
                .unwrap_or(0);
            println!("backup: {backups}");
            println!("{}", doctor_space_breakdown(&mut l, env, &root));
            let hc_from = hc::resolve(env, &config::Config::load(env))
                .map(|(_, o)| o.word())
                .unwrap_or_default();
            match hc::check(&mut l, env) {
                Ok(info) => println!(
                    "hc: ok {} ({}: {} → {}{})",
                    info.version,
                    hc_from,
                    info.path.display(),
                    info.real.display(),
                    if info.cached {
                        ". From the ledger record"
                    } else {
                        ""
                    }
                ),
                Err(f) => ng.push(format!("hc: {} (fix: {})", f.msg, f.fix)),
            }
        }
        Err(f) => ng.push(format!(
            "cannot open the ledger: {} (fix: {})",
            f.msg, f.fix
        )),
    }
    for n in &ng {
        println!("NG: {n}");
    }
    if ng.is_empty() {
        println!("{}nothing to do", names::NEXT_MARK);
        Ok(())
    } else {
        Err(Fail::new(
            Code::Guard,
            format!("doctor found {} NG", ng.len()),
            "follow the fix in each NG line",
        ))
    }
}

/// The free-space line of doctor (read only), in MB: what `cleanup --sweep-done` can remove (only the sweep_dirs of the
/// workspaces of closed jobs), the total of the backups, and the total of the releases (without the current one, the one
/// `~/BIN_LINK_REL` points to, and the history).
fn doctor_space_breakdown(l: &mut Ledger, env: &Env, root: &Path) -> String {
    let mb = |b: u64| crate::flow::mb(b).to_string();
    let sweep = crate::flow::sweep_done_bytes(l, env)
        .map(mb)
        .unwrap_or_else(|f| format!("unreadable ({})", f.msg));
    let backup = mb(crate::flow::disk_bytes(&root.join(names::BACKUP_DIR)));
    let releases = match env.home() {
        Ok(h) => {
            let rel = h.join(names::RELEASES_REL);
            let cur = fs::canonicalize(h.join(names::BIN_LINK_REL))
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf));
            let n: u64 = fs::read_dir(&rel)
                .map(|d| {
                    d.filter_map(Result::ok)
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                        .map(|e| e.path())
                        .filter(|p| {
                            cur.as_ref()
                                .is_none_or(|c| fs::canonicalize(p).ok().as_ref() != Some(c))
                        })
                        .map(|p| crate::flow::disk_bytes(&p))
                        .sum()
                })
                .unwrap_or(0);
            mb(n)
        }
        Err(f) => format!("unreadable ({})", f.msg),
    };
    format!(
        "Space breakdown: {sweep} MB removable by {BIN} cleanup --sweep-done (build output in closed jobs' workspaces), backup {backup} MB, releases {releases} MB (without the current version)"
    )
}

/// NG while bnt's place from before the move ([`names::OLD_PLACE_REL`]) is there: a session or a script that still names
/// it would run what is left there, and the move only removes what bnt made.
fn doctor_old_place(env: &Env, ng: &mut Vec<String>) {
    let Ok(home) = env.home() else { return };
    let old = home.join(names::OLD_PLACE_REL);
    if fs::symlink_metadata(&old).is_ok() {
        ng.push(format!(
            "{} is left from before {BIN} moved to ~/{} (fix: run {BIN} self install again, which removes what {BIN} \
             made there; then move what you need out of it and remove it, rm -r {})",
            old.display(),
            names::DOCS_DIR_REL,
            old.display()
        ));
    }
}

/// The config line of doctor. Unknown IDs and keys, a different schema and broken TOML are NG; removing an ID that
/// warns is a warning.
fn doctor_config(env: &Env, ng: &mut Vec<String>) {
    let cfg = Config::load(env);
    println!("Config: {}", cfg.where_line());
    if let config::Source::Broken { msg, fix } = &cfg.source {
        ng.push(format!("{msg} (fix: {fix})"));
    }
    for i in &cfg.issues {
        match i.level {
            Level::Warn => println!("Warning: {}", cfg.issue_line(i)),
            Level::Ng => ng.push(cfg.issue_line(i)),
        }
    }
    let ids = |v: Vec<&config::AskItem>| {
        if v.is_empty() {
            "none".to_string()
        } else {
            v.iter().map(|a| a.id).collect::<Vec<_>>().join(", ")
        }
    };
    println!("Always-ask: {}", ids(cfg.asks()));
    println!("Not asked: {}", ids(cfg.removed()));
    // the models of the roles on the agent kind (the banto runs on Claude Code whatever the kind)
    let agent = cfg.agent_kind(env).unwrap_or(crate::agent::DEFAULT);
    let model = |claude: &dyn Fn() -> String| crate::agent::role_model(agent, env, claude);
    println!(
        "Default models: worker {}, reviewer {}, lead {}",
        model(&|| cfg.worker_model(env, None)),
        model(&|| cfg.reviewer_model(env, None)),
        model(&|| cfg.lead_model(env))
    );
    let lang = cfg.user_lang(env);
    println!("User language: {} ({})", lang.lang, lang.from.word());
    print!("{}", cfg.user_lang_warning(env));
    println!("{}", crate::configview::limits_line(&cfg, env));
    println!(
        "Scratch Bash allowlist: {}",
        if cfg.scratch_allowlist(env) {
            "on"
        } else {
            "off"
        }
    );
    // features the current config does not reach, and the ties between settings; not NG
    for l in crate::reach::doctor_lines(&cfg, env) {
        println!("{l}");
    }
}
