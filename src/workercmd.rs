//! The entries of the commands of workers and reviewers (`worker`, `reviewer`, `report`, `post rework`, `verify`,
//! `wait`). The work is in `src/workers.rs`, `src/verify.rs` and `src/wait.rs`. The output rules are those of
//! `src/cli.rs` (the first line is the result, the last is `Next: …`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;

use crate::basesha::{self, Via};
use crate::brief;
use crate::briefcheck;
use crate::config::Config;
use crate::context::Role;
use crate::context::{self, Ctx, JobTerm};
use crate::ctx::{Args, no_args, open_ctx, read_body, read_body_opt};
use crate::deliver::{self, Delivery};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::external::{append_external, load_external_file};
use crate::flow;
use crate::hc;
use crate::launch::{self, Launch};
use crate::ledger::Ledger;
use crate::message::{self, MessageKind, Posted};
use crate::messageview::{inbox_bodies, inbox_tail, print_post};
use crate::names::{self, BIN, NEXT_MARK};
use crate::records;
use crate::reportdoc;
use crate::sha;
use crate::steps;
use crate::verify;
use crate::wait::{self, Came, Want};
use crate::workers::{self, INTEGRATION};

fn model_ok(m: &str, from: &str) -> Res<()> {
    if brief::valid_model(m) {
        return Ok(());
    }
    Err(Fail::usage(
        format!("wrong model form: {m} ({from})"),
        "lower-case letters, digits, - and ., up to 32 characters",
    ))
}

/// Makes the fix of a failed launch fit worker and reviewer (the default of launch suggests reopen).
fn relaunch_fix(f: Fail, again: &str) -> Fail {
    Fail::new(
        f.code,
        f.msg,
        format!(
            "written to the ledger; {}, then {again} again",
            crate::hc::FIX_RUNNING
        ),
    )
}

/// The state of the terminal and its agent (exit 13 when hc does not answer). `agent`: the agent pid in the ledger, so
/// a live terminal whose agent died is [`hc::Peer::Dead`], not awake.
fn peer_of(hc_path: &Path, term: &str, agent: Option<u32>) -> Res<hc::Peer> {
    hc::get_peer(hc_path, term, agent).ok_or_else(|| {
        Fail::new(
            Code::External,
            format!("hc get {term} does not answer"),
            format!("{}, then run again", crate::hc::FIX_RUNNING),
        )
    })
}

/// The wave check. Exit 5 when a task of a lower wave than this task's is not finished (a task's wave is the WAVE of its
/// brief, else tasks.wave, else 0; tasks with no wave are 0). "Finished" is the same as in bnt next
/// ([`crate::guide::open_earlier_waves`]: merged when there is an integration branch, else verified; cleaned up and
/// discarded do not count). A task launched before (with tasks.worker) is not checked when it is launched again.
fn wave_gate(
    conn: &rusqlite::Connection,
    root: &Path,
    r: &records::JobFull,
    task: &str,
    brief_wave: Option<i64>,
) -> Res<()> {
    let row = records::get_task(conn, &r.name, task)?;
    if row.as_ref().is_some_and(|t| t.worker.is_some()) {
        return Ok(());
    }
    let wave = brief_wave.or(row.and_then(|t| t.wave)).unwrap_or(0);
    let open = crate::guide::open_earlier_waves(conn, root, r, task, wave)?;
    let Some(first) = open.first() else {
        return Ok(());
    };
    let list = open
        .iter()
        .map(|t| format!("{} (wave {})", t.task, t.wave.unwrap_or(0)))
        .collect::<Vec<_>>()
        .join(", ");
    let (what, how) = if r.branch.is_some() {
        (
            "unmerged",
            format!("{BIN} merge (to clean up: {BIN} cleanup)"),
        )
    } else {
        (
            "unverified",
            format!("{BIN} verify (to clean up: {BIN} cleanup)"),
        )
    };
    let first = &first.task;
    Err(Fail::new(
        Code::Guard,
        format!(
            "task {task} is in wave {wave}. Earlier waves are {what}: {list} (no worktree or terminal made)"
        ),
        format!(
            "follow {BIN} next and finish the earlier waves with {how}, then {BIN} worker {task}. If the waves are wrong, {BIN} task {first} --wave {wave} (same wave) or fix the WAVE line in the brief of {task} (if none, {BIN} task {task} --wave N)"
        ),
    ))
}

/// Prints the warnings about the brief on stderr (pitfalls.md of the project records is compared only when it is there).
fn brief_warnings(root: &Path, r: &records::JobFull, task: &str) {
    let p = workers::brief_path(root, &r.name, task);
    let Ok(text) = std::fs::read_to_string(&p) else {
        return;
    };
    let pit = records::ProjectRecords::of(root, &r.project)
        .map(|x| x.pitfalls)
        .filter(|x| x.is_file());
    for w in briefcheck::warnings(&text, &p, pit.as_deref()) {
        eprintln!("{w}");
    }
}

pub fn cmd_worker(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} worker <task> [--force] [--{fresh}] [--{ext} <path>] (brief: <root>/{}/<job>/briefs/<task>.md. --{ext}: text the user pasted, wrapped as external text and given to the worker right after the brief; the brief file does not change. --{fresh}: a worker whose agent died starts a new session instead of resuming its saved one)",
        names::JOBS_DIR,
        ext = names::EXTERNAL_FILE_FLAG,
        fresh = names::FRESH_FLAG
    );
    let a = Args::parse(
        rest,
        &[names::EXTERNAL_FILE_FLAG],
        &[names::FORCE_FLAG, names::FRESH_FLAG],
        &usage,
    )?;
    let [task] = a.pos.as_slice() else {
        return Err(Fail::usage("give one task", usage));
    };
    // read and wrap the pasted text before the ledger is opened (nothing is written if it cannot be read)
    let external = a
        .val(names::EXTERNAL_FILE_FLAG)
        .map(load_external_file)
        .transpose()?;
    let (mut l, ctx) = open_ctx(env)?;
    let s = worker_spec(&mut l, &ctx, task)?;
    steps::cli_guarded(
        &mut l,
        &ctx.actor(),
        &s,
        &format!("{BIN} worker {task}"),
        |l| {
            run_worker(
                l,
                &ctx,
                env,
                task,
                a.has(names::FORCE_FLAG),
                if a.has(names::FRESH_FLAG) {
                    launch::Restart::Fresh
                } else {
                    launch::Restart::Resume
                },
                external.as_deref(),
            )
        },
    )
}

/// The step name of `bnt worker <task>`, after the role check (attempt is the number of reworks).
fn worker_spec(l: &mut Ledger, ctx: &Ctx, task: &str) -> Res<steps::Spec> {
    let (r, _) = l.read(|tx| workers::worker_precheck(tx, ctx, task, false))?;
    let rework = l
        .read(|tx| records::get_task(tx, &r.name, task))?
        .map_or(0, |t| t.rework);
    Ok(steps::Spec::new(
        &r.name,
        task,
        steps::StepKind::Worker,
        u32::try_from(rework).unwrap_or(0),
        None,
    ))
}

/// The key of the running worker step this pid holds (the row [`steps::guarded`] took; None when called outside it).
fn held_worker_key(conn: &rusqlite::Connection, job: &str, task: &str) -> Res<Option<String>> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row(
            "SELECT key FROM steps WHERE job=?1 AND task=?2 AND kind=?3 AND state=?4 AND owner_pid=?5
              ORDER BY id DESC LIMIT 1",
            rusqlite::params![
                job,
                task,
                steps::StepKind::Worker,
                steps::StepState::Running,
                std::process::id()
            ],
            |x| x.get(0),
        )
        .optional()?)
}

/// The body of `bnt worker <task>` (the caller takes the lock).
fn run_worker(
    l: &mut Ledger,
    ctx: &Ctx,
    env: &Env,
    task: &String,
    force: bool,
    restart: launch::Restart,
    external: Option<&str>,
) -> Res<()> {
    let (r, term) = l.read(|tx| workers::worker_precheck(tx, ctx, task, false))?;
    // a name held by another live (job, role) is refused before hc is asked about it (not reported as this worker)
    l.read(|tx| context::refuse_held_name(tx, &term, &r.name, &Role::Worker(task.clone())))?;
    let root = l.root.clone();
    let cfg = Config::load(env);
    cfg.require_sound("worker")?;
    // a job with --mcp launches nothing until the MCP check (bnt mcp check) has passed
    // what the agent cannot run stops before the MCP check (which cannot pass on an agent whose MCP state bnt cannot read)
    let agent = crate::config::Config::load(env).agent_kind(env)?;
    let mcp = l.read(|tx| records::allowed(tx, &r.name, records::JobFlag::Mcp))?;
    crate::agent::may_run(
        agent,
        crate::agent::JobUse {
            mcp,
            ..crate::agent::JobUse::default()
        },
    )?;
    l.read(|tx| crate::mcpcheck::require_pass(tx, &r.name, &format!("{BIN} worker {task}")))?;
    let (mut b, brief_sha) = workers::load_brief(&root, &r.name, task)?;
    // warnings about how the brief is written (one per line on stderr; the exit code and the launch do not change)
    brief_warnings(&root, &r, task);
    // a VERIFY whose pipe hides the exit code (no pipefail) is refused without a launch (exit 5, as a brief format error)
    if let Some((msg, fix)) = briefcheck::verify_pipe_refusal(&b.verify) {
        return Err(Fail::new(Code::Guard, msg, fix));
    }
    l.read(|tx| wave_gate(tx, &root, &r, task, b.wave))?;
    let model = crate::agent::role_model(cfg.agent_kind(env)?, env, || {
        cfg.worker_model(env, b.model.as_deref())
    });
    model_ok(
        &model,
        "the brief MODEL line, BANTO_WORKER_MODEL or [models] worker in the config",
    )?;
    let hc_path = hc::check(l, env)?.path;
    let agent_pid = l.read(|tx| crate::context::term_pid(tx, &term))?;
    let role = Role::Worker(task.clone());
    // the session of a worker whose agent died, read before the launch registers the terminal again
    let mut saved = None;
    match peer_of(&hc_path, &term, agent_pid)? {
        hc::Peer::Gone => {}
        // only the shell is left in the terminal: remove it, so the launch below takes its name
        hc::Peer::Dead => {
            if restart == launch::Restart::Resume {
                saved = l.read(|tx| context::saved_session(tx, &term, &r.name, &role))?;
            }
            hc::kill_and_rm(&hc_path, &term)?;
            println!("Stopped and removed: worker {term} (its agent was not running)");
        }
        hc::Peer::Idle
        | hc::Peer::Working
        | hc::Peer::Blocked
        | hc::Peer::Done
        | hc::Peer::Other => {
            println!("Already awake: worker {term} (nothing done)");
            println!(
                "{NEXT_MARK}{} and wait for the report (to ask for fixes: {BIN} post rework {task})",
                wait::bg_step("")
            );
            return Ok(());
        }
    }
    // the resource gates (load average exit 12, worktree free space exit 11; unreadable values pass; going past them with
    // --force is recorded in events)
    let gate_cmd = format!("worker {task}");
    let mut refused = None;
    let gated = crate::loadgate::enter_noted(
        env,
        &crate::launch::job_dir(&root, &r.name),
        &format!("{BIN} {gate_cmd}"),
        force,
        |g, why| refused = Some((g.clone(), why)),
    );
    // a step refused at a gate is kept in events (the key is that of the row the surrounding steps::guarded took)
    if let Some((g, why)) = refused {
        let _ = l.write_quiet(|tx| {
            let key = held_worker_key(tx, &r.name, task)?;
            let d = g.refused_event(crate::loadgate::CMD_WORKER, why, Some(task), key.as_deref());
            message::event(tx, Some(&r.name), &ctx.actor(), "note", &d).map(|_| ())
        });
    }
    // the lead need not watch the gate: a background wait runs this worker again when the gate opens
    let forced = gated.map_err(|mut f| {
        f.fix = format!(
            "{}. Or {} once: when the gate opens and your turn comes, it runs {BIN} {gate_cmd} again (a foreground wait does not run it; it returns Got: the gate opened)",
            f.fix,
            wait::bg_step("")
        );
        f
    })?;
    crate::agent::bin(agent, env)?;
    crate::agent::gate_ready(agent, env)?;
    if let Some((g, why)) = &forced {
        let mut d = g.forced_event(&gate_cmd, *why);
        d["task"] = json!(task);
        l.write(|tx| message::event(tx, Some(&r.name), "lead", "note", &d.clone()).map(|_| ()))?;
        println!("{}", g.forced_line(*why));
    }
    launch::make_job_dir(&root, &r.name)?;
    let stored = l.read(|tx| crate::records::get_task(tx, &r.name, task))?;
    let stored = stored.as_ref().and_then(crate::flow::task_branch);
    let wt = workers::ensure_worktree(&root, &r, task, stored)?;
    // the report template, not overwritten when it is there (a relaunch or a rework does not erase the worker's report)
    let report_file = workers::worker_report_path(&root, &r.name, task);
    if !report_file.exists() {
        let step = worker_report_step(env, &root, &r.name, task, &b.verify)?;
        let head = workers::head_of(&wt.path);
        let t = reportdoc::template(wt.branch.as_deref(), head.as_deref(), &step);
        if let Some(d) = report_file.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&report_file, t)?;
    }
    // a machine job outside git: the worker changes the repo directly, so prepare the place for the copies taken before
    // the change and let it touch the repo
    let nogit = flow::is_nogit_machine(&r);
    let backup = flow::nogit_backup_dir(&root, &r.name, task);
    let mut backup_line = None;
    if nogit {
        std::fs::create_dir_all(&backup)?;
        // before the worker changes anything, copy the files that match the globs of the first SCOPE line (existing copies are
        // not overwritten)
        if let Some(repo) = &r.repo {
            let max = env
                .banto(names::NOGIT_BACKUP_MAX)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(crate::limits::NOGIT_BACKUP_MAX_BYTES);
            let rule = b.scope_paths();
            let got = briefcheck::backup_scope(Path::new(repo), &rule, &backup, max)?;
            if !got.over.is_empty() {
                eprintln!(
                    "Warning: not copied to backup, over the total limit of {max} bytes: {}: {} (copy them by hand if the worker changes them)",
                    got.over.len(),
                    briefcheck::few(&got.over, briefcheck::LIST_MAX)
                );
            }
            l.write(|tx| {
                message::event(
                    tx,
                    Some(&r.name),
                    "lead",
                    "note",
                    &json!({"op": briefcheck::OP_NOGIT_BACKUP, "task": task, "copied": got.copied,
                           "kept": got.kept, "over": got.over.len(), "bytes": got.bytes}),
                )
                .map(|_| ())
            })?;
            backup_line = Some(if rule.globs.is_empty() {
                format!(
                    "Backup: the brief SCOPE has no paths:, so nothing was copied to {} (copy before the worker changes things)",
                    backup.display()
                )
            } else {
                format!(
                    "Backup: copied {} files matching SCOPE to {} (already there, not overwritten: {}; over the limit, not copied: {})",
                    got.copied,
                    backup.display(),
                    got.kept,
                    got.over.len()
                )
            });
        }
    }
    let mut setup_line = None;
    if let Some(s) = &b.setup
        && !l.read(|tx| workers::setup_done(tx, &r.name, task))?
    {
        let log = workers::reports_dir(&root, &r.name).join(format!("{task}.setup.log"));
        workers::run_setup(env, &wt.path, s, &log)?;
        l.write(|tx| {
            message::event(
                tx,
                Some(&r.name),
                "lead",
                "note",
                &json!({"op": "setup-ok", "task": task}),
            )
            .map(|_| ())
        })?;
        setup_line = Some(format!("SETUP done (log {})", log.display()));
    }
    if let Some(w) = external {
        crate::external::record_wraps(&root, &r.name, w);
    }
    let bind = launch::new_bind()?;
    // the saved session goes on only in the same worktree (one made just now is not the one it ran in)
    let resume =
        saved.filter(|sid| !wt.created && crate::agent::can_resume(agent, env, &wt.path, sid));
    // the origin/<base> this attempt starts from (the fetch runs outside the ledger transaction; when it cannot be read it is
    // recorded as unknown, not dropped)
    let declare = l.read(|tx| records::get_declare(tx, &r.name))?;
    let base = basesha::reading(&r, declare.as_ref());
    // REVIEW: no counts only where something other than the task's VERIFY checks the change (git and gh, so outside the
    // ledger transaction)
    if !b.review
        && let Some((why, fix)) = crate::repocheck::refuse_no_review(&cfg, env, &r, task)?
    {
        b.review = true;
        println!("REVIEW: no of the brief has no effect: {why}. To change it, {fix}");
    }
    l.write(|tx| {
        workers::worker_tx(tx, ctx, task, &b, &brief_sha, &term, &bind, &wt, &model)?;
        if let Some(sid) = &resume {
            context::mark_resume(tx, &bind, sid)?;
        }
        basesha::record(tx, &r.name, task, Via::Worker, Some(&term), None, &base)
    })?;
    let home = env.home()?;
    let lead_term = l.read(|tx| context::job_term(tx, &r.name, &r.short, JobTerm::Lead))?;
    let mut la = Launch {
        agent,
        term: term.clone(),
        role,
        job: r.name.clone(),
        bind,
        cwd: wt.path.clone(),
        model: model.clone(),
        prompt: {
            let steps = l.read(|tx| crate::guide::worker_wake(tx, &root, &r.name, task))?;
            workers::worker_prompt(env, &root, &r.name, task, &steps, external)?
        },
        add_dirs: {
            let mut v = vec![
                crate::launch::job_dir(&root, &r.name),
                home.join(names::DOCS_DIR_REL),
            ];
            if nogit && let Some(repo) = &r.repo {
                v.push(PathBuf::from(repo));
            }
            v
        },
        herdr: launch::worker_herdr(&hc_path, &lead_term, &r.short),
        mcp: l.read(|tx| records::allowed(tx, &r.name, records::JobFlag::Mcp))?,
        web: l.read(|tx| records::allowed(tx, &r.name, records::JobFlag::Web))?,
        // only the lead gets --artifact (not workers and reviewers)
        artifact: false,
        resume: resume
            .map(|sid| {
                Ok::<_, Fail>(launch::Resume {
                    sid,
                    prompt: launch::resume_prompt(env, "")?,
                })
            })
            .transpose()?,
    };
    let allow_trust = la.cwd.starts_with(root.join(names::JOBS_DIR));
    let again = format!("{BIN} worker {task}");
    let (answered, started) = launch::start_role(env, l, &hc_path, &mut la, allow_trust, &|f| {
        relaunch_fix(f, &again)
    })?;
    println!(
        "Launched: worker {term} (model {model}). Worktree {} (branch {})",
        wt.path.display(),
        wt.branch.as_deref().unwrap_or("none")
    );
    if let Some(x) = started.line() {
        println!("{x}");
    }
    if wt.created {
        println!(
            "Made the worktree (copied {} from .worktreeinclude)",
            wt.included
        );
    } else {
        println!("Reused the earlier worktree");
    }
    if let Some(s) = setup_line {
        println!("{s}");
    }
    println!("{}", base.line());
    if nogit {
        println!(
            "Not under git: repo {} is not a git repository (no branch, no integration). The worker changes the repo directly and keeps copies from before the change in {}",
            r.repo.as_deref().unwrap_or("-"),
            backup.display()
        );
    }
    if let Some(x) = backup_line {
        println!("{x}");
    }
    for x in answered.lines() {
        println!("{x}");
    }
    println!(
        "Copied the brief to tasks: verify={} review={} (nonzero={} is not copied to tasks; it shows in the verify summary)",
        b.verify,
        if b.review { "yes" } else { "no" },
        b.nonzero.word()
    );
    println!("{NEXT_MARK}{} and wait for the report", wait::bg_step(""));
    Ok(())
}

pub fn cmd_reviewer(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!("{BIN} reviewer <task> [--again] (only tasks with REVIEW: yes)");
    let a = Args::parse(rest, &[], &["again"], &usage)?;
    let [task] = a.pos.as_slice() else {
        return Err(Fail::usage("give one task", usage));
    };
    let (mut l, ctx) = open_ctx(env)?;
    let (r, term) = l.read(|tx| workers::worker_precheck(tx, &ctx, task, true))?;
    // a name held by another live (job, role) is refused before its terminal can be stopped
    l.read(|tx| context::refuse_held_name(tx, &term, &r.name, &Role::Reviewer(task.clone())))?;
    let t = l.read(|tx| workers::reviewer_task(tx, &r.name, task))?;
    let cfg = Config::load(env);
    cfg.require_sound("reviewer")?;
    // what the agent cannot run stops before the MCP check (which cannot pass on an agent whose MCP state bnt cannot read)
    let agent = crate::config::Config::load(env).agent_kind(env)?;
    let mcp = l.read(|tx| records::allowed(tx, &r.name, records::JobFlag::Mcp))?;
    crate::agent::may_run(
        agent,
        crate::agent::JobUse {
            mcp,
            ..crate::agent::JobUse::default()
        },
    )?;
    l.read(|tx| crate::mcpcheck::require_pass(tx, &r.name, &format!("{BIN} reviewer {task}")))?;
    let model =
        crate::agent::role_model(cfg.agent_kind(env)?, env, || cfg.reviewer_model(env, None));
    model_ok(
        &model,
        "BANTO_REVIEWER_MODEL or [models] reviewer in the config",
    )?;
    let hc_path = hc::check(&mut l, env)?.path;
    let agent_pid = l.read(|tx| crate::context::term_pid(tx, &term))?;
    let peer = peer_of(&hc_path, &term, agent_pid)?;
    let role = Role::Reviewer(task.clone());
    // the session of a reviewer of this round whose agent died, read before the launch registers the terminal again
    let mut saved = None;
    if peer != hc::Peer::Gone {
        // a reviewer from an earlier round (the worker's report came after it was launched) is stopped and removed even at
        // work, and one with --again (say, a reviewer whose permission wait was cancelled) when not at work; then a new one is
        // launched. A reviewer at work that is not from an earlier round is left alone. A terminal whose agent died is
        // removed and launched again
        let stale = l
            .read(|tx| workers::reviewer_older_than_report(tx, &r.name, task))?
            .is_some();
        let why = match peer {
            _ if stale => {
                Some("reviewer of an earlier round (a worker report came after it was launched)")
            }
            hc::Peer::Dead => Some("its agent was not running"),
            hc::Peer::Working => None,
            hc::Peer::Idle
            | hc::Peer::Blocked
            | hc::Peer::Done
            | hc::Peer::Other
            | hc::Peer::Gone
                if a.has("again") =>
            {
                Some("--again")
            }
            hc::Peer::Idle
            | hc::Peer::Blocked
            | hc::Peer::Done
            | hc::Peer::Other
            | hc::Peer::Gone => None,
        };
        if peer == hc::Peer::Dead && !stale {
            saved = l.read(|tx| context::saved_session(tx, &term, &r.name, &role))?;
        }
        let Some(why) = why else {
            let state = match peer {
                hc::Peer::Working => "working",
                hc::Peer::Blocked => "waiting for permission",
                hc::Peer::Idle
                | hc::Peer::Done
                | hc::Peer::Other
                | hc::Peer::Gone
                | hc::Peer::Dead => "awake",
            };
            println!("Already awake: reviewer {term} ({state}; nothing done)");
            println!(
                "{NEXT_MARK}{} and wait for the reviewer report (to review again with a cancelled or stopped reviewer: {BIN} reviewer {task} --again. If it is working, do nothing)",
                wait::bg_step("")
            );
            return Ok(());
        };
        hc::kill_and_rm(&hc_path, &term)?;
        println!("Stopped and removed: reviewer {term} ({why})");
    }
    crate::agent::bin(agent, env)?;
    crate::agent::gate_ready(agent, env)?;
    let root = l.root.clone();
    let bind = launch::new_bind()?;
    let cwd = PathBuf::from(t.wt.clone().unwrap_or_default());
    let resume = saved.filter(|sid| crate::agent::can_resume(agent, env, &cwd, sid));
    l.write(|tx| {
        workers::reviewer_tx(tx, &ctx, task, &term, &bind, &model)?;
        match &resume {
            Some(sid) => context::mark_resume(tx, &bind, sid),
            None => Ok(()),
        }
    })?;
    let home = env.home()?;
    let lead_term = l.read(|tx| context::job_term(tx, &r.name, &r.short, JobTerm::Lead))?;
    let mut la = Launch {
        agent,
        term: term.clone(),
        role,
        job: r.name.clone(),
        bind,
        cwd: cwd.clone(),
        model: model.clone(),
        prompt: {
            let steps = l.read(|tx| crate::guide::reviewer_wake(tx, &root, &r.name, task))?;
            workers::reviewer_prompt(env, &root, &r, &t, &steps)?
        },
        add_dirs: vec![
            crate::launch::job_dir(&root, &r.name),
            home.join(names::DOCS_DIR_REL),
        ],
        herdr: launch::worker_herdr(&hc_path, &lead_term, &r.short),
        mcp: l.read(|tx| records::allowed(tx, &r.name, records::JobFlag::Mcp))?,
        web: l.read(|tx| records::allowed(tx, &r.name, records::JobFlag::Web))?,
        // only the lead gets --artifact (not workers and reviewers)
        artifact: false,
        resume: resume
            .map(|sid| {
                Ok::<_, Fail>(launch::Resume {
                    sid,
                    prompt: launch::resume_prompt(env, "")?,
                })
            })
            .transpose()?,
    };
    let again = format!("{BIN} reviewer {task}");
    let (answered, started) = launch::start_role(
        env,
        &mut l,
        &hc_path,
        &mut la,
        cwd.starts_with(root.join(names::JOBS_DIR)),
        &|f| relaunch_fix(f, &again),
    )?;
    println!(
        "Launched: reviewer {term} (model {model}). Report: {}",
        workers::reviewer_report_path(&root, &r.name, task).display()
    );
    if let Some(x) = started.line() {
        println!("{x}");
    }
    for x in answered.lines() {
        println!("{x}");
    }
    println!(
        "{NEXT_MARK}{} and wait for the reviewer report",
        wait::bg_step("")
    );
    Ok(())
}

fn resolve_file(p: &str) -> PathBuf {
    let p = PathBuf::from(p);
    if p.is_absolute() {
        return p;
    }
    std::env::current_dir().map(|d| d.join(&p)).unwrap_or(p)
}

/// The worker's report step line (`bnt slot -- <VERIFY> > <log> 2>&1; bnt report --verify-log <log>`, with bnt as an
/// absolute path).
fn worker_report_step(env: &Env, root: &Path, job: &str, task: &str, verify: &str) -> Res<String> {
    let bin = env.home()?.join(names::BIN_LINK_REL);
    let log = reportdoc::verify_log_path(&workers::reports_dir(root, job), task);
    Ok(reportdoc::report_step(
        &bin.display().to_string(),
        verify,
        &log,
    ))
}

/// Refuses a report of STATUS: DONE whose VERIFY log is nonzero while the brief's NONZERO is a failure (a missing or
/// unreadable brief counts as a failure): exit 5. BLOCKED, NEEDS_CONTEXT and NONZERO: artifact pass.
fn refuse_failed_done(
    root: &Path,
    job: &str,
    task: &str,
    text: &str,
    v: &reportdoc::VerifyLog,
    log: &Path,
) -> Res<()> {
    if v.code == 0 || workers::report_status(text).as_deref() != Some("DONE") {
        return Ok(());
    }
    let nonzero =
        workers::load_brief(root, job, task).map_or(brief::NonZero::Fail, |(b, _)| b.nonzero);
    match nonzero {
        brief::NonZero::Artifact => Ok(()),
        brief::NonZero::Fail => Err(Fail::new(
            Code::Guard,
            format!(
                "STATUS: DONE with a failed VERIFY (exit {}, brief NONZERO: {}): {}",
                v.code,
                nonzero.word(),
                log.display()
            ),
            format!(
                "fix it so VERIFY passes, commit, and run the report step again. If you cannot fix it, or the failure is \
                 outside SCOPE, write STATUS: BLOCKED (or NEEDS_CONTEXT) with the reason in ## QUESTION and run {BIN} \
                 report again"
            ),
        )),
    }
}

pub fn cmd_report(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} report [--file <path>] [--{} <VERIFY log>] (worker, reviewer. Default: reports/<task>.md, reports/<task>.reviewer.md. --{} is for the worker only)",
        names::VERIFY_LOG_FLAG,
        names::VERIFY_LOG_FLAG
    );
    let a = Args::parse(rest, &["file", names::VERIFY_LOG_FLAG], &[], &usage)?;
    no_args(&a.pos, &usage)?;
    let (mut l, ctx) = open_ctx(env)?;
    // a terminal from before a relaunch (an earlier attempt) is refused as such, before it is told it has no binding
    if let Some(f) = l.read(|tx| workers::superseded_attempt(tx, &ctx, env.banto("BIND")))? {
        return Err(f);
    }
    let role = ctx
        .require_role(
            &[
                crate::context::RoleKind::Worker,
                crate::context::RoleKind::Reviewer,
            ],
            &format!("{BIN} report"),
        )?
        .clone();
    let job = ctx.job_name()?.to_string();
    let task = role.task().unwrap_or_default().to_string();
    let path = match a.val("file") {
        Some(f) => resolve_file(f),
        None => match role {
            Role::Reviewer(_) => workers::reviewer_report_path(&l.root, &job, &task),
            _ => workers::worker_report_path(&l.root, &job, &task),
        },
    };
    let text = std::fs::read_to_string(&path).map_err(|_| {
        Fail::new(
            Code::Guard,
            format!("no report file, or cannot read it: {}", path.display()),
            format!(
                "write the report to {}, then {BIN} report again",
                path.display()
            ),
        )
    })?;
    if text.trim().is_empty() {
        return Err(Fail::new(
            Code::Guard,
            format!("the report file is empty: {}", path.display()),
            "write STATUS: and the rest, then run again",
        ));
    }
    let is_worker = matches!(role, Role::Worker(_));
    let vlog = a.val(names::VERIFY_LOG_FLAG).map(resolve_file);
    if vlog.is_some() && !is_worker {
        return Err(Fail::usage(
            format!("--{} is for worker reports only", names::VERIFY_LOG_FLAG),
            usage,
        ));
    }
    // worker: put the result of the VERIFY log in ## VERIFY, and for a report started from the template, write the current
    // BRANCH and HEAD
    let text = if is_worker {
        let mut new = text.clone();
        if let Some(log) = &vlog {
            let verify = l
                .read(|tx| records::get_task(tx, &job, &task))?
                .map_or_else(|| "<VERIFY>".to_string(), |t| t.verify);
            let step = worker_report_step(env, &l.root, &job, &task, &verify)?;
            let v = reportdoc::read_verify_log(log, &step)?;
            refuse_failed_done(&l.root, &job, &task, &text, &v, log)?;
            new = reportdoc::set_verify(&new, &v, log);
        }
        if reportdoc::is_from_template(&new) {
            let wt = workers::wt_path(&l.root, &job, &task);
            new = reportdoc::fill_heads(
                &new,
                workers::branch_of(&wt).as_deref(),
                workers::head_of(&wt).as_deref(),
            );
        }
        if new != text {
            std::fs::write(&path, &new)?;
        }
        new
    } else {
        text
    };
    if let Some(f) = workers::report_format_problem(&role, &text) {
        return Err(f);
    }
    if is_worker && let Some(f) = reportdoc::template_gaps(&text, &path) {
        return Err(f);
    }
    let sha = sha::hex(text.as_bytes());
    let r = l.write(|tx| workers::report_tx(tx, &ctx, &path, &text, &sha))?;
    warn_strays(&mut l, env, &job, &role);
    let d = deliver::deliver_posted(&mut l, env, r.posted.id()).unwrap_or_else(|f| {
        Delivery::Deferred(format!("failed to record the delivery: {}", f.msg))
    });
    if let Some(m) = workers::report_mark(&text) {
        println!("Report: {} ({m})", path.display());
    }
    print_post(&r, &d);
    match d.as_fail(&r.job, &r.recipient) {
        Some(f) => Err(f),
        None => Ok(()),
    }
}

/// Reports the processes left under the reporter's agent (in another process group) on stderr and in events
/// (op=stray-proc). Not a gate: when it cannot read or write it goes on quietly, and the exit code does not change.
fn warn_strays(l: &mut crate::ledger::Ledger, env: &Env, job: &str, role: &Role) {
    let Ok(pids) = l.read(|tx| crate::context::worker_pids(tx)) else {
        return;
    };
    let found = crate::stray::find(&pids, job, role, env);
    if found.is_empty() {
        return;
    }
    let shown = &found[..found.len().min(crate::stray::SHOW_MAX)];
    eprintln!(
        "Warning: {} processes you started are still running (in another process group; the report was posted)",
        found.len()
    );
    for p in shown {
        eprintln!(
            "  pid {} elapsed {}: {}",
            p.pid,
            p.etime,
            crate::stray::short_cmd(&p.command)
        );
    }
    if found.len() > shown.len() {
        eprintln!("  and {} more", found.len() - shown.len());
    }
    eprintln!(
        "  If not needed, stop only your own group (kill -TERM -- -<pgid>). Do not stop by name with pkill or killall"
    );
    let task = role.task().unwrap_or_default().to_string();
    let actor = role.addr();
    let _ = l.write(|tx| {
        for p in shown {
            message::event(
                tx,
                Some(job),
                &actor,
                "note",
                &json!({
                    "op": names::OP_STRAY_PROC,
                    "task": task,
                    "pid": p.pid,
                    "pgid": p.pgid,
                    "cmd": crate::stray::short_cmd(&p.command),
                    "etime": p.etime,
                }),
            )?;
        }
        Ok(())
    });
}

pub fn cmd_post_rework(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} post rework <task> [--file <path>] [--answered <question ID>] [--{ext} <path>] (body from stdin or --file) | {BIN} post rework <task> --from-pr [--answered <question ID>] (--answered: one rework past the limit after the banto answered that question. --{ext}: text the user pasted, wrapped as external text and appended after the body)",
        ext = names::EXTERNAL_FILE_FLAG
    );
    let a = Args::parse(
        rest,
        &["file", "answered", names::EXTERNAL_FILE_FLAG],
        &["from-pr"],
        &usage,
    )?;
    let [task] = a.pos.as_slice() else {
        return Err(Fail::usage("rework takes one task", usage));
    };
    let answered = match a.val("answered") {
        None => None,
        Some(v) => Some(
            v.parse::<i64>()
                .ok()
                .filter(|i| *i > 0)
                .map(workers::QuestionId)
                .ok_or_else(|| {
                    Fail::usage(
                        format!("--answered is not a message id: {v}"),
                        usage.clone(),
                    )
                })?,
        ),
    };
    let from_pr = a.has("from-pr");
    if from_pr && a.val(names::EXTERNAL_FILE_FLAG).is_some() {
        return Err(Fail::usage(
            format!(
                "--from-pr and --{} cannot be used together",
                names::EXTERNAL_FILE_FLAG
            ),
            usage,
        ));
    }
    // read and wrap the pasted text before the ledger is opened (nothing is written if it cannot be read)
    let external = a
        .val(names::EXTERNAL_FILE_FLAG)
        .map(load_external_file)
        .transpose()?;
    if from_pr && a.val("file").is_some() {
        return Err(Fail::usage(
            "--from-pr and --file cannot be used together",
            usage,
        ));
    }
    // bnt builds the body of --from-pr; it is not combined with a body on stdin (so which one is sent is never unclear)
    if from_pr && read_body_opt()?.is_some() {
        return Err(Fail::usage(
            "--from-pr and a body on stdin cannot be used together",
            usage,
        ));
    }
    let (mut l, ctx) = open_ctx(env)?;
    ctx.require_role(
        &[crate::context::RoleKind::Lead],
        &format!("{BIN} post rework"),
    )?;
    let body = if from_pr {
        let job = ctx.job_name()?.to_string();
        let rf = l.read(|tx| {
            let rf = records::must_job_full(tx, &job)?;
            // check the recipient before the JSON is written (refused the same way as rework_tx)
            if records::get_task(tx, &job, task)?
                .filter(|t| t.worker.is_some())
                .is_none()
            {
                return Err(Fail::new(
                    Code::Guard,
                    format!("task {task} has no worker"),
                    format!("launch it first with {BIN} worker {task}"),
                ));
            }
            Ok(rf)
        })?;
        let w = crate::prfeedback::collect(env, &l.root, &rf, task)?;
        println!(
            "Wrote PR #{}: failed checks: {}, unresolved review threads: {}: {}",
            w.number,
            w.checks,
            w.threads,
            w.path.display()
        );
        w.body()
    } else {
        match a.val("file") {
            Some(f) => {
                let p = resolve_file(f);
                std::fs::read_to_string(&p).map_err(|_| {
                    Fail::usage(
                        format!("cannot read --file: {}", p.display()),
                        usage.clone(),
                    )
                })?
            }
            None => read_body()?,
        }
    };
    // a rework is the next attempt of the same worker; record the origin/<base> of that moment (unknown when it cannot be
    // read, not dropped)
    let job = ctx.job_name()?.to_string();
    let (rf, declare) = l.read(|tx| {
        Ok((
            records::must_job_full(tx, &job)?,
            records::get_declare(tx, &job)?,
        ))
    })?;
    let base = basesha::reading(&rf, declare.as_ref());
    // wrap the lines of the writer's body (stdin, --file) that copy outside text bnt printed; bnt builds the body of
    // --from-pr itself
    let (body, wrapped) = if from_pr {
        (body, Vec::new())
    } else {
        let (body, wrapped) = crate::external::rewrap_for(&l.root, &job, &body);
        (append_external(&body, external.as_deref()), wrapped)
    };
    if let Some(w) = &external {
        crate::external::record_wraps(&l.root, &job, w);
    }
    let r = l.write(|tx| {
        let r = workers::rework_tx(tx, &ctx, task, &body, answered)?;
        if let Posted::New(id) = r.posted {
            basesha::record(tx, &r.job, task, Via::Rework, None, Some(id), &base)?;
        }
        Ok(r)
    });
    let mut r = r?;
    r.notes
        .splice(0..0, wrapped.iter().map(crate::external::Rewrapped::note));
    let d = deliver::deliver_posted(&mut l, env, r.posted.id()).unwrap_or_else(|f| {
        Delivery::Deferred(format!("failed to record the delivery: {}", f.msg))
    });
    print_post(&r, &d);
    match d.as_fail(&r.job, &r.recipient) {
        Some(f) => Err(f),
        None => Ok(()),
    }
}

fn verify_arg(task: &str) -> String {
    if task == INTEGRATION {
        "--integration".into()
    } else {
        task.into()
    }
}

/// The argument of `wait` that waits for the end of a verify. For the integration the form is `--integration`
/// (`--verify --integration` is accepted but not suggested).
fn wait_arg(task: &str) -> String {
    if task == INTEGRATION {
        "--integration".into()
    } else {
        format!("--verify {task}")
    }
}

pub fn cmd_verify(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} verify [<task>|--integration] [--timeout <seconds>] [--again] (the worker gives no argument: its own task)"
    );
    let a = Args::parse(rest, &["timeout"], &["integration", "again"], &usage)?;
    let timeout_s = match a.val("timeout") {
        Some(t) => t
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| Fail::usage("--timeout takes seconds, 1 or more", usage.clone()))?,
        None => verify::TIMEOUT_S,
    };
    let (mut l, ctx) = open_ctx(env)?;
    let v = Verify {
        pos: &a.pos,
        integration: a.has("integration"),
        timeout_s,
        again: a.has("again"),
    };
    match verify_in(&mut l, &ctx, env, &v, &usage)? {
        steps::Guarded::Ran(()) => Ok(()),
        steps::Guarded::Busy | steps::Guarded::Ended => Err(Fail::new(
            Code::Already,
            "someone else is running verify (the same step is running)",
            format!("wait for it to end: {}", wait::bg_step("")),
        )),
    }
}

/// How `bnt verify` was called.
struct Verify<'a> {
    /// the task (empty for a worker)
    pos: &'a [String],
    integration: bool,
    timeout_s: u64,
    again: bool,
}

/// The body of `bnt verify` (for the CLI of the lead and the worker). A lead's verify takes the step lock (steps
/// `job/task/verify/<number of reworks>/<HEAD>`, or `integration`), and the child (`__verify-run`) writes its end. When
/// the lock cannot be taken it does not run and returns [`steps::Guarded::Busy`] or [`steps::Guarded::Ended`]. A verify
/// the worker runs itself is not a step.
fn verify_in(
    l: &mut Ledger,
    ctx: &Ctx,
    env: &Env,
    v: &Verify,
    usage: &str,
) -> Res<steps::Guarded<()>> {
    let usage = usage.to_string();
    let timeout_s = v.timeout_s;
    let role = ctx
        .require_role(
            &[
                crate::context::RoleKind::Lead,
                crate::context::RoleKind::Worker,
            ],
            &format!("{BIN} verify"),
        )?
        .clone();
    let task = match (&role, v.pos, v.integration) {
        (Role::Worker(t), [], false) => t.clone(),
        (Role::Worker(_), _, _) => {
            return Err(Fail::usage(
                "the worker's verify takes no argument (its own task)",
                usage,
            ));
        }
        (_, [t], false) => t.clone(),
        (_, [], true) => INTEGRATION.into(),
        _ => return Err(Fail::usage("give one of a task or --integration", usage)),
    };
    let root = l.root.clone();
    let job = l.read(|tx| records::must_job_full(tx, ctx.job_name()?))?;
    let mut phase = verify::Phase::of(&task);
    let (cmd, cwd, attempt) = if task == INTEGRATION {
        let tasks = l.read(|tx| records::list_tasks(tx, &job.name))?;
        let cfg = Config::load(env);
        let full = crate::repofile::integration_run(&cfg, &job)?;
        phase.full = full.is_some();
        let Some(cmd) = verify::integration_cmd(full.as_deref(), &tasks) else {
            return Err(Fail::new(
                Code::Guard,
                "no VERIFY to run for the integration (no tasks)",
                format!("copy a brief first with {BIN} worker <task>"),
            ));
        };
        // the integration worktree is the same as flow's (made when missing, after the free space for worktrees is checked)
        let iwt = match crate::flow::integration_wt(&root, &job, false) {
            Ok(p) => p,
            Err(f) if f.code == Code::Guard && job.branch.is_some() => {
                workers::check_worktree_space(env, &crate::launch::job_dir(&root, &job.name))?;
                crate::flow::integration_wt(&root, &job, true)?
            }
            Err(f) => return Err(f),
        };
        if let Some(line) = workers::prepare_integration(env, l, &job, &iwt)? {
            println!("{line}");
        }
        (cmd, iwt, 0)
    } else {
        let t = l
            .read(|tx| records::get_task(tx, &job.name, &task))?
            .ok_or_else(|| {
                Fail::new(
                    Code::Guard,
                    format!("no task {task}"),
                    format!("copy the brief first with {BIN} worker {task}"),
                )
            })?;
        let wt =
            t.wt.clone()
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .ok_or_else(|| {
                    Fail::new(
                        Code::Guard,
                        format!("task {task} has no worktree"),
                        format!("make the worktree first with {BIN} worker {task}"),
                    )
                })?;
        (
            t.verify,
            workers::verify_dir(&root, &job, wt),
            u32::try_from(t.rework).unwrap_or(0),
        )
    };
    let arg = verify_arg(&task);
    let wait = wait_arg(&task);
    if verify::is_running(&root, &job.name, &task)? {
        return Err(Fail::new(
            Code::Already,
            format!("verify {arg} is running"),
            format!("wait for it to end: {}", wait::bg_step(&wait)),
        ));
    }
    let state = workers::tree_state(&cwd);
    if let Some((_, false)) = &state {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "{} has uncommitted changes (verify was not run). {}",
                cwd.display(),
                verify::dirty_line(&cwd).unwrap_or_default()
            ),
            format!(
                "commit the changes, then {BIN} verify {arg} again (a pass with uncommitted changes cannot pass the merge guard)"
            ),
        ));
    }
    let head = state.map(|(h, _)| h);
    // the step lock (a verify the worker runs itself is not a step)
    let step = (!matches!(role, Role::Worker(_))).then(|| {
        let kind = if task == INTEGRATION {
            steps::StepKind::Integration
        } else {
            steps::StepKind::Verify
        };
        steps::Spec::new(&job.name, &task, kind, attempt, head.as_deref())
    });
    let actor = role.addr();
    if let Some(s) = &step {
        let pid = std::process::id();
        let t = l.write(|tx| {
            let t = steps::take(tx, s, &actor, pid, true)?;
            if t == steps::Take::Took {
                steps::event(tx, s, &actor, "start", json!({"pid": pid}))?;
            }
            Ok(t)
        })?;
        match t {
            steps::Take::Busy => return Ok(steps::Guarded::Busy),
            steps::Take::Ended(_) => return Ok(steps::Guarded::Ended),
            steps::Take::Took => {}
        }
    }
    let mut handed = false;
    let out = verify_go(
        l,
        env,
        &role,
        GoPlan {
            job: &job,
            task: &task,
            cmd,
            cwd,
            head,
            timeout_s,
            again: v.again,
            step: step.as_ref(),
            phase,
        },
        &mut handed,
    );
    // when it ended before handing over to the child (waiting for a slot, cannot start), end the step here (after the
    // handover the child ends it, and verify_go ends one that had already passed)
    if let (Some(s), false) = (&step, handed) {
        let k = s.key();
        let wrote = l.write_quiet(|tx| match &out {
            Ok(()) => steps::end(tx, s, &actor, 0, None),
            Err(f) if steps::is_later(f) => {
                if steps::apply(tx, &k, steps::Move::Release)? {
                    steps::event(tx, s, &actor, "release", json!({"exit": f.code.exit()}))?;
                }
                Ok(())
            }
            Err(f) => steps::end(tx, s, &actor, i64::from(f.code.exit()), None),
        });
        return steps::ended(out, wrote).map(steps::Guarded::Ran);
    }
    out.map(steps::Guarded::Ran)
}

/// What [`verify_go`] gets.
struct GoPlan<'a> {
    job: &'a records::JobFull,
    task: &'a str,
    cmd: String,
    cwd: PathBuf,
    head: Option<String>,
    timeout_s: u64,
    again: bool,
    step: Option<&'a steps::Spec>,
    /// the phase (scope and full of the verify-start note)
    phase: verify::Phase,
}

/// Runs verify and waits (not when it already passed). Sets `handed` to true when it handed the step to the child, or
/// ended the step because it had already passed.
fn verify_go(l: &mut Ledger, env: &Env, role: &Role, g: GoPlan, handed: &mut bool) -> Res<()> {
    let GoPlan {
        job,
        task,
        cmd,
        cwd,
        head,
        timeout_s,
        again,
        step,
        phase,
    } = g;
    let task = task.to_string();
    let root = l.root.clone();
    let arg = verify_arg(&task);
    let wait = wait_arg(&task);
    let log = verify::log_path(&root, &job.name, &task);
    // the lead checks a worker that owes its report: the run checks work in progress, so the Next is to wait for the report
    let unreported = !matches!(role, Role::Worker(_))
        && task != INTEGRATION
        && l.read(|tx| workers::report_due(tx, &job.name, &Role::Worker(task.clone())))?
            .is_some();
    // idempotent: the last run passed and the HEAD at its end (recorded only when the work tree stayed clean) is the same
    // as now
    if !again
        && head.is_some()
        && let Some(last) = l.read(|tx| verify::last_run(tx, &job.name, &task))?
        && let Some(d) = &last.done
        && d.rc == Some(0)
        && !d.timed_out
        && !d.dirty
        && d.head == head
    {
        // record the end of the step and (when the pass is older than the worker's latest report) the one run carried over, in
        // one write before anything is printed
        let plan = verify::Plan {
            job: job.name.clone(),
            task: task.clone(),
            cmd,
            cwd,
            head: head.clone(),
            timeout_s,
            step: step.map(steps::Spec::key),
        };
        let actor = role.addr();
        l.write(|tx| {
            let started: i64 =
                tx.query_row("SELECT at FROM events WHERE seq=?1", [last.run], |r| {
                    r.get(0)
                })?;
            if crate::guide::worker_report_at(tx, &job.name, &task)?.is_some_and(|r| started < r) {
                verify::reuse_tx(tx, &actor, &plan, &phase, d)?;
            }
            if let Some(s) = step {
                steps::end(tx, s, &actor, 0, None)?;
            }
            Ok(())
        })?;
        *handed = true;
        if unreported {
            print_unreported();
        }
        println!(
            "{}. Already passed at the same HEAD {} (not run)",
            verify::result_line(&task, d),
            head.as_deref().map(|h| &h[..h.len().min(12)]).unwrap_or("")
        );
        println!("Log: {}", log.display());
        if let Some(sum) = verify::log_summary(&log) {
            println!("{sum}");
        }
        if unreported {
            println!("{NEXT_MARK}{}", unreported_next());
        } else {
            println!("{NEXT_MARK}to run it again, {BIN} verify {arg} --again");
        }
        return Ok(());
    }
    let plan = verify::Plan {
        job: job.name.clone(),
        task: task.clone(),
        cmd,
        cwd,
        head,
        timeout_s,
        step: step.map(steps::Spec::key),
    };
    let actor = role.addr();
    // without a free VERIFY slot it does not run (one run that did not happen is recorded, so wait --verify can wait for a
    // free slot)
    if let Some(line) = verify::refuse_if_busy(l, env, job.kind, &actor, &plan, &phase)? {
        let again = if matches!(role, Role::Worker(_)) {
            format!("{BIN} verify")
        } else {
            format!("{BIN} verify {arg}")
        };
        let fix = format!(
            "join the VERIFY slot queue ({}), then {again} again once the reservation is taken",
            wait::bg_step(&wait)
        );
        println!("Not run: {line}");
        println!("{NEXT_MARK}{fix}");
        return Err(Fail::new(
            Code::Later,
            format!("no free VERIFY slot ({line}). verify {arg} was not run"),
            fix,
        ));
    }
    let run = l.write(|tx| verify::start_tx_in(tx, &actor, &plan, &phase))?;
    let mut child = verify::spawn(env, run)?;
    if let Some(s) = step {
        let pid = child.id();
        l.write_quiet(|tx| steps::set_owner(tx, &s.key(), pid))?;
        *handed = true;
    }
    verify::wait_spawned(l, &mut child, &job.name, &task, run)?;
    let max = Duration::from_millis(
        env.banto("VERIFY_RETURN_MS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(verify::RETURN_MS),
    );
    match verify::wait_done(l, &job.name, &task, run, max)? {
        None => {
            println!("Running: verify {arg} (run {run}). Log {}", log.display());
            let fix = format!("{} to wait for the rest", wait::bg_step(&wait));
            println!("{NEXT_MARK}{fix}");
            Err(Fail::new(
                Code::Later,
                format!(
                    "verify {arg} did not end in {} seconds (still running)",
                    max.as_secs()
                ),
                fix,
            ))
        }
        Some(d) => {
            if unreported {
                print_unreported();
            }
            println!("{}", verify::result_line(&task, &d));
            println!("Log: {} (last 10 lines)", log.display());
            println!("{}", verify::log_report(&log, 10));
            match verify::result_fail(&task, &d, &log) {
                Some(f) if unreported => {
                    println!("{NEXT_MARK}{}", unreported_next());
                    Err(Fail {
                        fix: unreported_next(),
                        ..f
                    })
                }
                Some(f) => {
                    println!("{NEXT_MARK}read the log and fix it");
                    Err(f)
                }
                None if unreported => {
                    println!("{NEXT_MARK}{}", unreported_next());
                    Ok(())
                }
                None => {
                    println!(
                        "{NEXT_MARK}{}",
                        if matches!(role, Role::Worker(_)) {
                            format!("write the report, then {BIN} report")
                        } else {
                            "go on as the result says".into()
                        }
                    );
                    Ok(())
                }
            }
        }
    }
}

/// The Next of a lead's verify whose worker owes its report ([`workers::report_due`]).
fn unreported_next() -> String {
    format!(
        "wait for the worker's report ({}), then verify again",
        wait::bg_step("")
    )
}

/// The line of a lead's verify whose worker owes its report (printed first, so the summary at the end stays the same
/// as the log's).
fn print_unreported() {
    println!(
        "The worker has not reported yet: this run checked work in progress, not a finished report"
    );
}

pub fn cmd_verify_run(rest: &[String], env: &Env) -> Res<()> {
    let [run] = rest else {
        return Err(Fail::usage(
            "give one run",
            format!("{BIN} __verify-run <run> ({BIN} verify calls it; not for people)"),
        ));
    };
    let run: i64 = run
        .parse()
        .map_err(|_| Fail::usage("run is not a number", "not for people"))?;
    verify::run_child(env, run)
}

/// The heading of one unread message (a report shows its task and STATUS).
fn message_item(id: i64, kind: MessageKind, sender: &str, mark: Option<&str>) -> String {
    let who = sender
        .strip_prefix("worker:")
        .map(str::to_string)
        .or_else(|| {
            sender
                .strip_prefix("reviewer:")
                .map(|t| format!("{t} reviewer"))
        });
    match (kind, who, mark) {
        (MessageKind::Report, Some(w), Some(m)) => format!("report {id} {w} ({m})"),
        (MessageKind::Report, Some(w), None) => format!("report {id} {w}"),
        _ => format!("{kind} {id}"),
    }
}

pub fn cmd_wait(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} wait [--message] [--pr] [--worker <task>] [--verify <task>|--integration] [--timeout <seconds>] (banto and worker: --message only)"
    );
    let a = Args::parse(
        rest,
        &["worker", "verify", "timeout"],
        &["message", "integration", "pr"],
        &usage,
    )?;
    no_args(&a.pos, &usage)?;
    let given = match a.val("timeout") {
        Some(t) => Some(
            t.parse::<f64>()
                .ok()
                .filter(|n| *n > 0.0 && *n <= 86_400.0)
                .ok_or_else(|| Fail::usage("--timeout takes positive seconds", usage.clone()))?,
        ),
        None => None,
    };
    let (mut l, ctx) = open_ctx(env)?;
    let role = ctx.require_writer()?.clone();
    let lead = role == Role::Lead;
    let worker = a.val("worker").is_some();
    // only a lead's background wait that gets the long limit (no --worker, --timeout at or above BG_TIMEOUT_S) runs a
    // refused step again from inside the wait
    let rerun = lead && wait::gets_long(&role, worker) && wait::is_bg(given);
    // `--verify --integration` (the form earlier sync and verify messages suggested; now `--integration`) reads
    // `--integration` as the value of --verify; take it as the integration, not as a task name
    let verify_v = a.val("verify").filter(|v| *v != "--integration");
    let integration = a.has("integration") || a.val("verify") == Some("--integration");
    let verify_t = match (verify_v, integration) {
        (Some(_), true) => return Err(Fail::usage("give one of --verify or --integration", usage)),
        (Some(t), false) => Some(t.to_string()),
        (None, true) => Some(INTEGRATION.to_string()),
        (None, false) => None,
    };
    let any = !a.has("message") && !a.has("pr") && a.val("worker").is_none() && verify_t.is_none();
    // a worker may also wait with --verify for its own task (when verify was refused for lack of a free slot)
    let own_verify = matches!((&role, &verify_t), (Role::Worker(t), Some(v)) if t == v);
    if role != Role::Lead
        && (a.val("worker").is_some() || (verify_t.is_some() && !own_verify) || a.has("pr"))
    {
        return Err(Fail::usage(
            format!(
                "wait for the {} takes --message only (the worker also takes --verify for its own task)",
                role.kind()
            ),
            usage,
        ));
    }
    let job = match role {
        Role::Banto => None,
        _ => Some(ctx.job_name()?.to_string()),
    };
    // a background wait (an explicit --timeout at or above BG_TIMEOUT_S) of a lead without --worker, a worker or a reviewer
    // does not return when the limit passes with nothing (only the long limit stays; wait::limit), except the lead's while
    // its job is in use: it returns at the cache limit (keep). Without --timeout (foreground, 100 seconds by default) and
    // with a short --timeout it waits as given
    let keep = match &job {
        Some(r) if rerun => l.read(|tx| wait::lead_keeps_cache(tx, r))?,
        _ => false,
    };
    let timeout = wait::limit(&role, worker, given, keep);
    let pr = match (&job, a.has("pr")) {
        (Some(r), true) => Some(pr_watch(&mut l, env, r)?),
        _ => None,
    };
    let base = match &job {
        Some(r) => l
            .read(|tx| records::must_job_full(tx, r))?
            .base
            .unwrap_or_else(|| crate::limits::BASE_DEFAULT.to_string()),
        None => crate::limits::BASE_DEFAULT.to_string(),
    };
    let want = Want {
        message: a.has("message") || (any && role != Role::Lead),
        pr,
        worker: a.val("worker").map(str::to_string),
        verify: verify_t.clone(),
        any: any && role == Role::Lead,
        verify_slots: crate::slot::slots_of(env),
        queue_times: crate::slotq::Times::of(env),
        // a lead's wait with nothing given also watches for a worker step refused at a gate to become free; the background wait
        // runs it again
        gate: match &job {
            Some(r) if any && lead => Some(wait::GateWatch {
                env: env.clone(),
                at: crate::launch::job_dir(&l.root, r),
                rerun,
                turn_ms: crate::loadgate::GATE_TURN_MS,
            }),
            _ => None,
        },
        perm_settle: wait::perm_settle(env),
        pass: Vec::new(),
    };
    if let (Some(r), Some(t)) = (&job, &verify_t)
        && l.read(|tx| verify::last_run(tx, r, t))?.is_none()
    {
        let arg = verify_arg(t);
        let again = if matches!(role, Role::Worker(_)) {
            format!("{BIN} verify")
        } else {
            format!("{BIN} verify {arg}")
        };
        return Err(Fail::new(
            Code::Guard,
            format!("verify {arg} has not started"),
            format!("start it with {again}"),
        ));
    }
    if let (Some(r), Some(t)) = (&job, &want.worker)
        && !l.read(|tx| wait::worker_terms(tx, r))?.contains_key(t)
    {
        return Err(Fail::new(
            Code::Guard,
            format!("task {t} has no worker"),
            format!("launch it with {BIN} worker {t}"),
        ));
    }
    let hc_path = hc::check(&mut l, env).ok().map(|i| i.path);
    let poll = Duration::from_millis(
        env.banto("WAIT_POLL_MS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(wait::POLL_MS),
    );
    let idle = wait::worker_idle_after(env);
    let ready = env
        .banto("DEV_WAIT_READY")
        .filter(|_| env.dev_enabled())
        .map(Path::new);
    let timeout_hold = env
        .banto(names::DEV_WAIT_TIMEOUT_HOLD)
        .filter(|_| env.dev_enabled())
        .map(Path::new);
    let reread_hold = env
        .banto(names::DEV_WAIT_REREAD_HOLD)
        .filter(|_| env.dev_enabled())
        .map(Path::new);
    let tell_hold = env
        .banto(names::DEV_WAIT_TELL_HOLD)
        .filter(|_| env.dev_enabled())
        .map(Path::new);
    let read_doors = wait::ReadDoors {
        ask: env
            .banto(names::DEV_WAIT_ASK_HOLD)
            .filter(|_| env.dev_enabled())
            .map(Path::new),
        read: env
            .banto(names::DEV_WAIT_READ_HOLD)
            .filter(|_| env.dev_enabled())
            .map(Path::new),
        verify: env
            .banto(names::DEV_WAIT_VERIFY_HOLD)
            .filter(|_| env.dev_enabled())
            .map(Path::new),
    };
    let started = std::time::Instant::now();
    // the lines of the verify run from inside the lead's wait (at the head of the output)
    let mut out: Vec<String> = Vec::new();
    // hold the message lock while it runs and while it waits after that (delivery does not hc send; it goes on even when
    // wait::wait cannot take the lock)
    let mut _hold = None;
    // a verify run from inside wait that is still running (when the limit is hit, show this, not "nothing came")
    let mut running: Option<String> = None;
    let came = loop {
        let left = Duration::from_secs_f64(timeout).saturating_sub(started.elapsed());
        let c = wait::wait(
            &mut l,
            hc_path.as_deref(),
            &role.addr(),
            job.as_deref(),
            &want,
            left,
            poll,
            // for tests: the mark file of entering the reread (only with `BANTO_DEV=1`)
            ready,
            timeout_hold,
            reread_hold,
            tell_hold,
            read_doors,
            idle,
        )?;
        // a lead's background wait: when a worker step was refused at a gate, and the gate opens and the turn is taken, run it
        // again from inside wait with the same arguments
        if let (Some(r), Some(Came::Gate(g))) = (job.as_deref(), &c)
            && want.gate.as_ref().is_some_and(|w| w.rerun)
        {
            if _hold.is_none() {
                _hold = wait::try_wait_lock(&l.root, r, &role.addr())?;
            }
            let (rc, text) = rerun_worker(env, &g.task)?;
            out.push(format!(
                "Ran: {BIN} worker {} (the gate opened, so the worker refused at the gate ran from inside wait with the same arguments; exit {rc})",
                g.task
            ));
            if rc == i32::from(Code::Gate.exit()) || rc == i32::from(Code::Full.exit()) {
                // refused at the gate again: a new refusal note was written (at the back of the line). Let the turn go and keep waiting
                crate::loadgate::release_turn(&mut l, g)?;
                continue;
            }
            if rc == 0 {
                // it started: no hand is needed, so keep waiting (the Ran: line goes at the head of the output of the next
                // return)
                continue;
            }
            crate::loadgate::release_turn(&mut l, g)?;
            out.push(format!(
                "Got: worker {} did not start (exit {rc}; output below)",
                g.task
            ));
            out.push(text.trim_end().to_string());
            push_lead_next(&mut out, &mut l, env, &ctx);
            emit_reason(&out)?;
            return Err(Fail::new(
                u8::try_from(rc).map_or(Code::Internal, Code::from_exit),
                format!(
                    "worker {} run from inside wait ended with exit {rc}",
                    g.task
                ),
                "follow the worker line and the next step in the output",
            ));
        }
        // a lead's background wait: when a bnt verify step was refused for lack of a slot and its turn in the line is reserved,
        // run it from inside wait with the same arguments (the rest of a sync, and a foreground wait whose limit is inside the
        // Bash foreground limit, still return on the reservation)
        let (Some(r), Some(Came::Verify(t, d))) = (job.as_deref(), &c) else {
            break c;
        };
        if !rerun || !d.busy || crate::slot::unlimited(want.verify_slots) {
            break c;
        }
        let Some(last) = l.read(|tx| verify::last_run(tx, r, t))? else {
            break c;
        };
        let Some(vt) = l.read(|tx| verify::by_verify_step(tx, r, last.run))? else {
            break c;
        };
        if _hold.is_none() && (want.message || want.any) {
            _hold = wait::try_wait_lock(&l.root, r, &role.addr())?;
        }
        let (rc, text) = rerun_verify(env, t, vt)?;
        out.push(format!(
            "Ran: {BIN} verify {} (the VERIFY slot reservation was taken, so the refused verify ran from inside wait with the same arguments; exit {rc})",
            verify_arg(t)
        ));
        if verify::is_running(&l.root, r, t)? {
            // still running: wait until it ends (the next wait picks up a running verify)
            running = Some(t.clone());
            continue;
        }
        match l.read(|tx| verify::last_run(tx, r, t))? {
            Some(n) if n.run != last.run => {
                break Some(Came::Verify(
                    t.clone(),
                    n.done.unwrap_or_else(verify::Done::lost),
                ));
            }
            // did not run (already passed, uncommitted changes, someone else runs it): return with the verify output as it is
            _ => {
                out.push(format!(
                    "Got: verify {} did not run (exit {rc}; output below)",
                    verify_arg(t)
                ));
                out.push(text.trim_end().to_string());
                push_lead_next(&mut out, &mut l, env, &ctx);
                emit_reason(&out)?;
                return match rc {
                    0 => Ok(()),
                    n => Err(Fail::new(
                        u8::try_from(n).map_or(Code::Internal, Code::from_exit),
                        format!(
                            "verify {} run from inside wait ended with exit {n}",
                            verify_arg(t)
                        ),
                        "follow the verify line and the next step in the output",
                    )),
                };
            }
        }
    };
    // every return prints at least one line of reason on stdout and ends only after it was written (no exit 0 without
    // output). For a lead, after the reason come the body of a message as inbox shows it (marked read at the same time),
    // then the phase and next step as next shows them (so it need not run next and inbox again). That is why a lead gets no
    // `Next:` line from wait
    let hand = |x: String| -> Option<String> {
        if lead {
            None
        } else {
            Some(format!("{NEXT_MARK}{x}"))
        }
    };
    let res = match came {
        None if running.is_some() => {
            let t = running.unwrap_or_default();
            out.push(format!(
                "Not yet: verify {} run from inside wait did not end in {timeout} seconds (still running)",
                verify_arg(&t)
            ));
            let fix = format!("{} to wait for the rest", wait::bg_step(&wait_arg(&t)));
            out.push(format!("{NEXT_MARK}{fix}"));
            emit_reason(&out)?;
            return Err(Fail::new(
                Code::Later,
                format!("verify {} is still running", verify_arg(&t)),
                fix,
            ));
        }
        None if keep => {
            // the same wait again in the background, without the phase and next of next (nothing came, so they did not
            // change): the turn stays short
            let args: Vec<String> = [
                a.has("pr").then(|| "--pr".to_string()),
                a.has("message").then(|| "--message".to_string()),
                verify_t.as_deref().map(wait_arg),
            ]
            .into_iter()
            .flatten()
            .collect();
            let cmd = std::iter::once("wait".to_string())
                .chain(args)
                .collect::<Vec<_>>()
                .join(" ");
            out.extend(wait::cache_return(&cmd, "nothing came"));
            emit_reason(&out)?;
            return Err(Fail::new(
                Code::Later,
                "nothing came while waiting (returned to keep the prompt cache)",
                format!(
                    "{BIN} {cmd} --timeout {} in the background",
                    wait::BG_TIMEOUT_S
                ),
            ));
        }
        None => {
            out.push(format!("Not yet: nothing came in {timeout} seconds"));
            // the background form only for a role whose background wait does not return empty
            out.extend(hand(if wait::gets_long(&role, false) {
                format!(
                    "{BIN} wait again (to wait in the background: {})",
                    wait::bg_step("")
                )
            } else {
                format!("{BIN} wait again")
            }));
            Err(Fail::new(
                Code::Later,
                "nothing came while waiting",
                format!("{BIN} wait again"),
            ))
        }
        Some(Came::Sending) => {
            out.push(format!("Not yet: {SENDING_NOW}"));
            let again = format!("read them with {BIN} inbox, then {BIN} wait again");
            out.push(if lead {
                format!(
                    "For these messages: {again} with the same arguments (in the background: --timeout {})",
                    wait::BG_TIMEOUT_S
                )
            } else {
                format!("{NEXT_MARK}{again}")
            });
            Err(Fail::new(
                Code::Later,
                "a delivery was handling messages when the wait began",
                format!("{BIN} inbox"),
            ))
        }
        Some(Came::Message(u)) => {
            let items: Vec<String> = u
                .iter()
                .map(|(id, k, s, m)| message_item(*id, *k, s, m.as_deref()))
                .collect();
            out.push(format!("Got: {} unread ({})", u.len(), items.join(", ")));
            if lead {
                emit_lead_messages(&mut l, &ctx, &mut out)?;
            }
            out.extend(hand(format!("read it with {BIN} inbox")));
            Ok(())
        }
        Some(Came::Term(k, p)) => {
            out.push(format!("Got: terminal {k} is {}", peer_label(p)));
            let next = match p {
                hc::Peer::Blocked => {
                    "hc read <terminal> to see the screen (waiting for permission; if unsure, question)".to_string()
                }
                hc::Peer::Gone | hc::Peer::Dead => format!(
                    "if there is no report, relaunch with {BIN} worker {} (the worktree is reused)",
                    k.trim_end_matches("-reviewer")
                ),
                hc::Peer::Idle | hc::Peer::Working | hc::Peer::Done | hc::Peer::Other => {
                    format!("check the report with {BIN} inbox")
                }
            };
            // a lead also keeps the terminal step (shown next to the phase of next)
            out.push(if lead {
                format!("For this terminal: {next}")
            } else {
                format!("{NEXT_MARK}{next}")
            });
            Ok(())
        }
        Some(Came::Stopped(who, term, p)) => {
            let n = wait::stopped_notice(&who, &term, p, idle);
            out.push(n.came);
            out.push(if lead {
                format!("For this worker: {}", n.hand)
            } else {
                format!("{NEXT_MARK}{}", n.hand)
            });
            Ok(())
        }
        Some(Came::Limited(who, term)) => {
            let n = wait::limited_notice(&who, &term);
            out.push(n.came);
            out.push(if lead {
                format!("For this worker: {}", n.hand)
            } else {
                format!("{NEXT_MARK}{}", n.hand)
            });
            Ok(())
        }
        Some(Came::Gate(g)) => {
            out.push(format!(
                "Got: the gate opened for {BIN} worker {} (refused for {}; not run from this wait)",
                g.task, g.why
            ));
            let again = format!("run {BIN} worker {} again", g.task);
            out.push(if lead {
                format!("For this worker: {again}")
            } else {
                format!("{NEXT_MARK}{again}")
            });
            Ok(())
        }
        Some(Came::Pr(c)) => {
            out.push(format!("Got: {}", c.line(&base)));
            out.extend(hand(format!("see the next step with {BIN} next")));
            Ok(())
        }
        Some(Came::Verify(t, d)) => {
            let log = verify::log_path(&l.root, job.as_deref().unwrap_or(""), &t);
            if d.busy {
                let again = if matches!(role, Role::Worker(_)) {
                    format!("{BIN} verify")
                } else if t == INTEGRATION {
                    format!("{BIN} verify --integration (to continue a sync: {BIN} sync)")
                } else {
                    format!("{BIN} verify {}", verify_arg(&t))
                };
                if crate::slot::unlimited(want.verify_slots) {
                    // no limit (0 slots): no line and no reservation; running it again runs at once
                    out.push(format!(
                        "Got: VERIFY slots are unlimited (the earlier verify {} was not run)",
                        verify_arg(&t)
                    ));
                    out.push(format!("{NEXT_MARK}{again} again"));
                } else {
                    let key = crate::slotq::verify_key(job.as_deref().unwrap_or(""), &t);
                    let left = crate::slotq::reserved_left(&l.root, &key)?
                        .map(|ms| (ms + 999) / 1000)
                        .unwrap_or(0);
                    out.push(format!(
                        "Got: a VERIFY slot is free (reserved for {key}, {left} seconds left; the earlier verify {} was not run)",
                        verify_arg(&t)
                    ));
                    out.push(format!(
                        "{NEXT_MARK}{again} again within {left} seconds (when the reservation ends, it goes to the next in the queue)"
                    ));
                }
                emit_reason(&out)?;
                return Ok(());
            }
            out.push(format!("Got: {}", verify::result_line(&t, &d)));
            out.push(format!("Log: {} (last 10 lines)", log.display()));
            out.push(verify::log_report(&log, 10));
            out.extend(hand("go on as the result says".to_string()));
            Ok(())
        }
    };
    if lead {
        push_lead_next(&mut out, &mut l, env, &ctx);
    }
    emit_reason(&out)?;
    res
}

/// Writes `out` and the bodies of the unread messages to the lead as inbox shows them, then marks them read, and leaves
/// in `out` (cleared first) the lines of what marking changed. Marked read only after the bodies were written: when
/// stdout fails, the messages stay unread for the next inbox, Stop and delivery. One that came after the peek is not
/// marked (it was not shown). The lead's wait and `bnt land` end with it.
pub(crate) fn emit_lead_messages(l: &mut Ledger, ctx: &Ctx, out: &mut Vec<String>) -> Res<()> {
    let mut res = l.read(|tx| message::inbox_peek(tx, ctx))?;
    out.push(format!(
        "Message bodies (same as {BIN} inbox; marked as read):"
    ));
    out.push(inbox_bodies(&res).trim_end().to_string());
    emit_reason(out)?;
    out.clear();
    match l.write(|tx| message::inbox_mark(tx, ctx, &res.shown)) {
        Ok(t) => {
            res.transitions = t;
            res.read_unrecorded = false;
        }
        Err(f) if f.code == Code::Full => {}
        Err(f) => return Err(f),
    }
    let tail = inbox_tail(&res, false);
    if !tail.is_empty() {
        out.push(tail.trim_end().to_string());
    }
    Ok(())
}

/// Adds the phase and next step that bnt next shows to the end of a lead's wait output (or one line that says it cannot).
fn push_lead_next(out: &mut Vec<String>, l: &mut Ledger, env: &Env, ctx: &Ctx) {
    match crate::guide::lead_next_text(l, env, ctx) {
        Ok(t) => {
            out.push(format!(
                "{NEXT_MARK}{BIN} next (the same phase and next step, below; do not run next or inbox again)"
            ));
            out.push(t.trim_end().to_string());
        }
        Err(f) => out.push(format!(
            "could not show the next step ({}). Check with {BIN} next",
            f.msg
        )),
    }
}

/// Runs a bnt verify that was refused for lack of a slot again, from inside the lead's wait with the same arguments
/// (like a foreground bnt verify, it returns when it ends or while it keeps running). Returns the exit code and stdout
/// and stderr joined.
fn rerun_verify(env: &Env, task: &str, timeout_s: u64) -> Res<(i32, String)> {
    let mut c = crate::sys::bnt_cmd(env)?;
    c.arg("verify");
    if task == INTEGRATION {
        c.arg("--integration");
    } else {
        c.arg(task);
    }
    if timeout_s != verify::TIMEOUT_S {
        c.args(["--timeout", &timeout_s.to_string()]);
    }
    run_joined(&mut c)
}

/// Runs a bnt worker that was refused at a gate again, from inside the lead's wait with the same arguments. Returns the
/// exit code and stdout and stderr joined.
fn rerun_worker(env: &Env, task: &str) -> Res<(i32, String)> {
    run_joined(crate::sys::bnt_cmd(env)?.args(["worker", task]))
}

/// Runs `c` with no stdin to its end and returns the exit code and stdout and stderr joined.
fn run_joined(c: &mut std::process::Command) -> Res<(i32, String)> {
    let o = c.stdin(std::process::Stdio::null()).output()?;
    let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&o.stderr));
    Ok((
        o.status.code().unwrap_or(i32::from(Code::Internal.exit())),
        text,
    ))
}

/// What bnt wait and bnt land print after `Not yet: ` when a delivery shared the wait lock as they began
/// ([`Came::Sending`], [`wait::Begin::Sending`]). The delivery may still not push (it finds nothing left to send, the
/// terminal is working or has a draft, hc is unavailable), so it does not promise a new prompt.
pub(crate) const SENDING_NOW: &str =
    "a delivery was handling your unread messages when this began; they are not lost";

/// Writes the reason of wait to stdout and flushes it. When it cannot be written (a pipe with no reader, …), returns
/// exit 13 with the first line of the reason (it does not end with 0 silently and does not panic).
pub(crate) fn emit_reason(lines: &[String]) -> Res<()> {
    use std::io::Write;
    let mut text = lines.join("\n");
    text.push('\n');
    let mut so = std::io::stdout().lock();
    so.write_all(text.as_bytes())
        .and_then(|()| so.flush())
        .map_err(|e| {
            Fail::new(
                Code::External,
                format!(
                    "could not write the wait result to stdout ({e}): {}",
                    lines.first().map(String::as_str).unwrap_or("")
                ),
                format!("check the next step with {BIN} next without closing stdout"),
            )
        })
}

/// The input of `wait --pr`. Exit 5 when auto-merge is not on (no pr_head).
pub(crate) fn pr_watch(l: &mut crate::ledger::Ledger, env: &Env, job: &str) -> Res<wait::PrWatch> {
    let (r, began) =
        l.read(|tx| Ok((records::must_job_full(tx, job)?, flow::watch_of(tx, job)?)))?;
    if began == flow::Watch::Off {
        return Err(Fail::new(
            Code::Guard,
            format!("job {job} has no auto-merge on (no PR to wait for)"),
            format!(
                "after the approval (--approve merge), turn it on with {BIN} automerge enable, then {}. The step for now: {BIN} next",
                wait::bg_step("--pr --message")
            ),
        ));
    }
    let number = flow::pr_number_of(&r)?;
    let gh = crate::ext::gh::gh_bin(env)?;
    let poll = Duration::from_millis(
        env.banto(names::WAIT_PR_POLL_MS)
            .and_then(|v| v.parse().ok())
            .unwrap_or(wait::PR_POLL_MS),
    );
    Ok(wait::PrWatch {
        cwd: flow::pr_cwd(&r, &l.root),
        gh,
        number,
        poll,
        began,
    })
}

fn peer_label(p: hc::Peer) -> &'static str {
    match p {
        hc::Peer::Idle => "waiting (idle)",
        hc::Peer::Working => "working",
        hc::Peer::Blocked => "waiting for permission (blocked)",
        hc::Peer::Gone => "ended or gone",
        hc::Peer::Dead => "not running its agent (only the shell is left)",
        hc::Peer::Done => "done with its turn (done)",
        hc::Peer::Other => "in an unknown state",
    }
}
