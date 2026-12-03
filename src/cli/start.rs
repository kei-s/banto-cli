//! `start`, `reopen`, `close` and `start_in`.

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::context::{self, Ctx, JobTerm, Role};
use crate::ctx::{Args, open_ctx, read_body, read_body_opt};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::external::{append_external, load_external_file, split_external_file};
use crate::flowcmd;
use crate::hc;
use crate::jobstate::{End, Rule};
use crate::launch::{self, Launch};
use crate::ledger::Ledger;
use crate::lifecycle::{self, Outcome, Route};
use crate::message;
use crate::names::{self, BIN};
use crate::records;
use crate::startargs::{StartArgs, parse_start, start_usage, valid_word};
use crate::timefmt;

use super::finish::route_word;

/// Checks a job name (`^[0-9]{8}-[a-z0-9-]{1,40}$`) and returns its theme.
pub(super) fn valid_job_name(name: &str) -> Res<String> {
    let max = names::START_THEME_MAX;
    let bad = || {
        Fail::usage(
            format!("bad job name: {name}"),
            format!(
                "a job name is YYYYmmdd-<theme> (theme: {}, up to {max})",
                names::START_WORD_CHARS
            ),
        )
    };
    let (date, theme) = name.split_once('-').ok_or_else(bad)?;
    if date.len() != 8
        || !date.chars().all(|c| c.is_ascii_digit())
        || theme.is_empty()
        || theme.len() > max
        || !theme
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(bad());
    }
    Ok(theme.to_string())
}

pub(super) fn cmd_start(rest: &[String], env: &Env) -> Res<()> {
    let usage = start_usage();
    // --force (go past the resource gates) is not stored with the queued arguments, so it is taken out here (queue add does
    // not take it)
    let force_arg = format!("--{}", names::FORCE_FLAG);
    let force = rest.contains(&force_arg);
    let rest: Vec<String> = rest.iter().filter(|x| **x != force_arg).cloned().collect();
    // --external-file (pasted text) is taken out before start parses its arguments, and read and wrapped before the ledger
    // is opened
    let (external, rest) = split_external_file(&rest, &usage)?;
    let rest = rest.as_slice();
    // --from-queue <ID>: start with the queued arguments and job text (no other arguments)
    let from_queue = match rest {
        [f, id] if f == "--from-queue" => Some(crate::queue::parse_qid(id)?),
        [f, ..] if f.starts_with("--from-queue") => {
            return Err(Fail::usage(
                "--from-queue takes exactly one id (other arguments come from the queued item)",
                usage,
            ));
        }
        _ if rest.iter().any(|x| x.starts_with("--from-queue")) => {
            return Err(Fail::usage(
                "--from-queue cannot be used with other arguments",
                usage,
            ));
        }
        _ => None,
    };
    if from_queue.is_some() && external.is_some() {
        return Err(Fail::usage(
            format!(
                "--from-queue cannot take --{} (the queued job text is used)",
                names::EXTERNAL_FILE_FLAG
            ),
            usage,
        ));
    }
    let from = match from_queue {
        Some(id) => StartFrom::Queue(id),
        None => {
            let mut sa = parse_start(rest)?;
            sa.external = external.map(|p| load_external_file(&p)).transpose()?;
            StartFrom::Args(Box::new(sa))
        }
    };
    // no new work with a broken config (refused before the ledger is opened)
    let cfg = Config::load(env);
    cfg.require_sound("start")?;
    let (mut l, ctx) = open_ctx(env)?;
    ctx.require_role(&[crate::context::RoleKind::Banto], &format!("{BIN} start"))?;
    let out = start_in(env, &mut l, &ctx, from, force)?;
    for x in &out.lines {
        println!("{x}");
    }
    println!("{}", out.next);
    Ok(())
}

/// How start begins: from arguments and the job text on stdin, or from a queue item.
enum StartFrom {
    Args(Box<StartArgs>),
    Queue(i64),
}

/// The started job (the lines start prints, without the `Next:` line).
pub(crate) struct Started {
    pub lines: Vec<String>,
    /// The last `Next:` line of the banto's start.
    pub next: String,
}

/// The body of start (`bnt start` and `start --from-queue` both go through it). The pause, the resource gates, the
/// number running at once and the overlap gates are checked here. The caller checks the role (`start_tx` also requires
/// the banto).
fn start_in(env: &Env, l: &mut Ledger, ctx: &Ctx, from: StartFrom, force: bool) -> Res<Started> {
    let cfg = Config::load(env);
    let from_queue = match &from {
        StartFrom::Queue(id) => Some(*id),
        StartFrom::Args(_) => None,
    };
    // while new starts are paused, refuse before any terminal or worktree is made (exit 12)
    l.read(|tx| crate::pause::refuse_start(tx))?;
    // the resource gates (load average exit 12 only when a load gate is set, worktree free space exit 11; unreadable
    // values pass; going past them with
    // --force is recorded in events)
    let gate_cmd = match from_queue {
        Some(id) => format!("start --from-queue {id}"),
        None => "start".to_string(),
    };
    let forced = crate::queue::enter_gate(
        l,
        env,
        from_queue,
        &format!(
            "{BIN} {gate_cmd}{}",
            if from_queue.is_some() { "" } else { " …" }
        ),
        force,
    )?;
    let (sa, body) = match from {
        StartFrom::Args(sa) => {
            let body = read_body()?;
            let body = append_external(&body, sa.external.as_deref());
            (*sa, body)
        }
        StartFrom::Queue(id) => {
            let q = l.read(|tx| crate::queue::get(tx, id))?;
            let q = crate::queue::must_unstarted(q, id)?;
            (parse_start(&q.args)?, q.body)
        }
    };
    let StartArgs {
        kind,
        project,
        model,
        repo,
        short,
        theme,
        base,
        wait_ok,
        declare,
        allow,
        rollback,
        surface,
        external: _,
    } = sa;
    // the lead's surface: --surface → BANTO_LAUNCH_SURFACE → [launch] surface → term
    let surface = match surface {
        Some(x) => x,
        None => cfg.launch_surface(env)?,
    };
    // the lead's model: --model → BANTO_LEAD_MODEL → [models] lead → the default
    let model = match model {
        Some(m) => m,
        None => {
            let cfg = Config::load(env);
            let m = crate::agent::role_model(cfg.agent_kind(env)?, env, || cfg.lead_model(env));
            if !valid_word(&m, 32, &['-', '.']) {
                return Err(Fail::usage(
                    format!("bad lead model: {m}"),
                    format!(
                        "fix {} or [models] {} in config.toml",
                        names::env_var(names::LEAD_MODEL),
                        names::MODELS_KEY_LEAD
                    ),
                ));
            }
            m
        }
    };
    if body.trim().is_empty() {
        return Err(Fail::usage(
            "empty job text",
            format!("pass the job text on stdin (e.g. cat job.md | {BIN} start …)"),
        ));
    }
    let hc_path = hc::check(l, env)?.path;
    let term = JobTerm::Lead.name(&short);
    // a live terminal with the same name (exit 2)
    match hc::is_live(&hc_path, &term) {
        Some(false) => {}
        Some(true) => {
            return Err(Fail::usage(
                format!("hc has a live terminal with the same name {term}"),
                "use another short name (check with hc ls)",
            ));
        }
        None => {
            return Err(Fail::new(
                Code::External,
                format!("hc get {term} does not answer"),
                format!("{}, then run it again", crate::hc::FIX_RUNNING),
            ));
        }
    }
    // how many run at once: hc's live lead terminals (bnt's labels only)
    let probe = lifecycle::probe_leads(l, &hc_path)?;
    let final_live = probe.final_live;
    let agent = crate::config::Config::load(env).agent_kind(env)?;
    crate::agent::may_run(
        agent,
        crate::agent::JobUse {
            sdk: surface == crate::limits::SURFACE_SDK,
            mcp: allow.mcp,
            artifact: allow.artifact,
        },
    )?;
    crate::agent::bin(agent, env)?;
    crate::agent::gate_ready(agent, env)?;
    let date: String = timefmt::local_compact(timefmt::now_ms())
        .chars()
        .take(8)
        .collect();
    let name = format!("{date}-{theme}");
    let bind = launch::new_bind()?;
    let spec = lifecycle::StartSpec {
        kind,
        repo: repo.clone(),
        short: short.clone(),
        theme,
        project,
        model: model.clone(),
        base,
        wait_ok,
        declare,
        allow,
        rollback,
        surface: surface.clone(),
        body,
    };
    let gate = lifecycle::Gate {
        limit: cfg.max_leads(env),
        new_root: 0,
        live_terms: probe.live_terms,
    };
    // when it starts from the queue, record that in the same transaction (so it cannot start twice)
    let out = l.write(|tx| {
        let out = lifecycle::start_tx(tx, ctx, &spec, &name, &bind, &final_live, gate)?;
        if let Some(id) = from_queue {
            crate::queue::mark_started(tx, id, &name)?;
        }
        if let Some((g, why)) = &forced {
            message::event(
                tx,
                Some(&name),
                "banto",
                "note",
                &g.forced_event(&gate_cmd, *why),
            )?;
        }
        Ok(out)
    })?;
    let dir = launch::make_job_dir(&l.root, &name)?;
    // record the pasted text added to the job text (the user-paste block), so the lead's copies of it in messages are
    // wrapped
    crate::external::record_wraps(&l.root, &name, &spec.body);
    let cwd = repo
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.clone());
    let home = env.home()?;
    let banto = l.read(|tx| context::banto_term(tx))?;
    let la = Launch {
        agent,
        term,
        role: Role::Lead,
        job: name.clone(),
        bind,
        cwd,
        model,
        prompt: launch::lead_prompt(env, "")?,
        add_dirs: vec![dir, home.join(names::DOCS_DIR_REL)],
        herdr: launch::lead_herdr(env, &hc_path, banto.as_deref(), &short),
        mcp: allow.mcp,
        web: allow.web,
        artifact: allow.artifact,
    };
    // a lead on surface sdk starts in the Agent SDK host (it shows no trust prompt, so there is nothing to wait for)
    let sdk = surface == crate::limits::SURFACE_SDK;
    let answered = if sdk {
        crate::sdk::launch_lead_host(l, env, &hc_path, &la)?;
        Vec::new()
    } else {
        launch::launch(env, &hc_path, &la)?;
        lead_wait_started(env, l, &hc_path, &la, repo.as_deref().map(Path::new))?.lines()
    };
    let mut lines = vec![format!(
        "Started: {name} (lead {}, {kind}{}). First request: {}",
        la.term,
        if sdk { ", Agent SDK host" } else { "" },
        out.message
    )];
    lines.extend(answered);
    lines.push(out.gate.line());
    lines.extend(records::overlap_notice(&out.overlaps));
    lines.extend(lifecycle::parallel_notice(&out.parallel));
    if let Some(id) = from_queue {
        lines.push(format!(
            "Recorded {name} as the job started from queue {id}"
        ));
    }
    if let Some((g, why)) = &forced {
        lines.push(g.forced_line(*why));
    }
    Ok(Started {
        lines,
        next: format!(
            "{}nothing to do (the lead reads it with {BIN} inbox)",
            names::NEXT_MARK
        ),
    })
}

/// Waits until the started lead runs. It answers the trust prompt only for the workspace or the job's repo (as for
/// workers).
fn lead_wait_started(
    env: &Env,
    l: &mut Ledger,
    hc_path: &Path,
    la: &Launch,
    repo: Option<&Path>,
) -> Res<crate::workers::Answered> {
    let allow = crate::workers::trust_allowed(&l.root, &la.cwd, repo);
    crate::workers::wait_started(env, l, hc_path, &la.boot(), allow, &la.add_dirs)
}

pub(super) fn cmd_reopen(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!("{BIN} reopen <job> (stdin, if any, is passed as a request)");
    let a = Args::parse(rest, &[], &[], &usage)?;
    let [target] = a.pos.as_slice() else {
        return Err(Fail::usage("one job", usage));
    };
    // do not start with a broken config, so the child does not run with a config other than the parent's (as in start)
    Config::load(env).require_sound("reopen")?;
    let (mut l, ctx) = open_ctx(env)?;
    ctx.require_role(&[crate::context::RoleKind::Banto], &format!("{BIN} reopen"))?;
    let body = read_body_opt()?;
    let r = l.read(|tx| message::resolve_job(tx, target))?;
    let term = l.read(|tx| context::job_term(tx, &r.name, &r.short, JobTerm::Lead))?;
    let hc_path = hc::check(&mut l, env)?.path;
    let agent = crate::config::Config::load(env).agent_kind(env)?;
    let job_use = l.read(|tx| {
        Ok(crate::agent::JobUse {
            sdk: records::surface_of(tx, &r.name)? == crate::limits::SURFACE_SDK,
            mcp: records::allowed(tx, &r.name, records::JobFlag::Mcp)?,
            artifact: records::allowed(tx, &r.name, records::JobFlag::Artifact)?,
        })
    })?;
    // live means the agent runs: a terminal with only the shell left is rebuilt. An Agent SDK host has no input box on
    // its screen, so for it a live terminal is live
    let seen = if job_use.sdk {
        hc::is_live(&hc_path, &term).map(|up| {
            if up {
                hc::Presence::Agent
            } else {
                hc::Presence::Gone
            }
        })
    } else {
        hc::presence(&hc_path, &term, agent)
    };
    let live = seen.map(|p| p == hc::Presence::Agent);
    crate::agent::may_run(agent, job_use)?;
    crate::agent::bin(agent, env)?;
    crate::agent::gate_ready(agent, env)?;
    let bind = launch::new_bind()?;
    let out =
        l.write(|tx| lifecycle::reopen_tx(tx, &ctx, &r.name, live, body.as_deref(), &bind))?;
    if seen == Some(hc::Presence::Shell) {
        hc::kill_and_rm(&hc_path, &term)?;
    }
    let dir = launch::make_job_dir(&l.root, &out.job.name)?;
    let cwd = out
        .job
        .repo
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.clone());
    let home = env.home()?;
    let banto = l.read(|tx| context::banto_term(tx))?;
    let mcp = l.read(|tx| records::allowed(tx, &out.job.name, records::JobFlag::Mcp))?;
    let web = l.read(|tx| records::allowed(tx, &out.job.name, records::JobFlag::Web))?;
    let artifact = l.read(|tx| records::allowed(tx, &out.job.name, records::JobFlag::Artifact))?;
    let la = Launch {
        agent,
        term: term.clone(),
        role: Role::Lead,
        job: out.job.name.clone(),
        bind,
        cwd,
        model: out.job.model.clone(),
        prompt: launch::lead_prompt(env, &lifecycle::reopen_extra(&out))?,
        add_dirs: vec![dir, home.join(names::DOCS_DIR_REL)],
        herdr: launch::lead_herdr(env, &hc_path, banto.as_deref(), &r.short),
        mcp,
        web,
        artifact,
    };
    // a job on surface sdk restarts its Agent SDK host by resuming the same conversation (no trust prompt to wait for)
    let sdk = l.read(|tx| records::surface_of(tx, &out.job.name))? == crate::limits::SURFACE_SDK;
    if sdk {
        crate::sdk::reopen_lead_host(&mut l, env, &hc_path, &la, &lifecycle::reopen_extra(&out))?;
    } else {
        launch::launch(env, &hc_path, &la)?;
    }
    let answered = if sdk {
        crate::workers::Answered::default()
    } else {
        lead_wait_started(
            env,
            &mut l,
            &hc_path,
            &la,
            out.job.repo.as_deref().map(Path::new),
        )?
    };
    let rule = match out.rule {
        Rule::T9 => "held → active",
        Rule::T10 => "down → active",
        Rule::T11 => "still closing (handed over the rest of finish)",
        // jobstate::next gives reopen only T9, T10 and T11
        r @ (Rule::T1
        | Rule::T2
        | Rule::T3
        | Rule::T4
        | Rule::T4Prime
        | Rule::T5
        | Rule::T6
        | Rule::T7
        | Rule::T8
        | Rule::T12
        | Rule::T13
        | Rule::T14) => unreachable!("reopen made {r}"),
    };
    println!("Restarted: {} (lead {term}. {rule})", out.job.name);
    for x in lifecycle::reopen_overlap_notice(&out.overlaps) {
        println!("{x}");
    }
    if let Some(id) = out.posted {
        println!("{}{id} (request)", names::POSTED_MARK);
    }
    for x in answered.lines() {
        println!("{x}");
    }
    println!("Unread handed over at start: {}", out.unread.len());
    println!(
        "{}nothing to do (the lead reads it with {BIN} inbox)",
        names::NEXT_MARK
    );
    Ok(())
}

pub(super) fn cmd_close(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} {} <job> --result {} --reason <reason> (held jobs only; does not start the lead)",
        names::CLOSE_CMD,
        lifecycle::CLOSE_RESULT.word()
    );
    let a = Args::parse(rest, &["result", "reason"], &[], &usage)?;
    let [target] = a.pos.as_slice() else {
        return Err(Fail::usage("one job", usage));
    };
    match a.val("result").map(Outcome::parse) {
        Some(Some(r)) if r == lifecycle::CLOSE_RESULT => {}
        Some(_) => {
            return Err(Fail::usage(
                format!("--result must be {}", lifecycle::CLOSE_RESULT.word()),
                usage,
            ));
        }
        None => {
            return Err(Fail::usage(
                format!("--result {} is required", lifecycle::CLOSE_RESULT.word()),
                usage,
            ));
        }
    }
    let Some(reason) = a.val("reason").filter(|r| !r.trim().is_empty()) else {
        return Err(Fail::usage("--reason is required", usage));
    };
    let (mut l, ctx) = open_ctx(env)?;
    ctx.require_role(
        &[crate::context::RoleKind::Banto],
        &format!("{BIN} {}", names::CLOSE_CMD),
    )?;
    let job = l.write(|tx| lifecycle::close_held_tx(tx, &ctx, target, reason))?;
    println!(
        "Closed: {job} ({}, {}). The lead was not started",
        route_word(Route::End(End::Done)),
        lifecycle::CLOSE_RESULT.word()
    );
    // the same cleanup as finish done: the worktrees and targets of finished tasks (a failure does not stop)
    flowcmd::print_finish_sweep(&mut l, env, &job);
    println!(
        "{}nothing to do (stray terminals, if any: {BIN} cleanup --stray)",
        names::NEXT_MARK
    );
    Ok(())
}
