//! `task`, `task drop`, `note` and `declare`.

use std::fs::{self};

use crate::config::Config;
use crate::context::{Ctx, Role};
use crate::ctx::{Args, no_args, open_ctx};
use crate::deliver::{self, Delivery};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::message;
use crate::names::{self, BIN};
use crate::records::{self, Declare, TaskPatch};
use crate::repocheck;
use crate::startargs::split_list;
use crate::timefmt;

pub(super) fn cmd_task(rest: &[String], env: &Env) -> Res<()> {
    // `bnt task drop <task>`; a bare `bnt task drop` writes the task named drop
    if rest.first().map(String::as_str) == Some(names::TASK_DROP) && rest.len() > 1 {
        return cmd_task_drop(&rest[1..], env);
    }
    let usage = format!(
        "{BIN} task [<task> [--verify V] [--wave N] [--setup S] [--review yes|no] [--allow A]] (to drop a brief: {BIN} task {} <task> [--why W])",
        names::TASK_DROP
    );
    let a = Args::parse(
        rest,
        &["verify", "wave", "setup", "review", "allow"],
        &[],
        &usage,
    )?;
    let (mut l, ctx) = open_ctx(env)?;
    match a.pos.as_slice() {
        [] => {
            if !a.flags.is_empty() {
                return Err(Fail::usage("no task name", usage));
            }
            let job = ctx.job.clone().ok_or_else(|| {
                Fail::context("the job is not resolved", "run it from the lead's terminal")
            })?;
            let tasks = l.read(|tx| records::list_tasks(tx, &job))?;
            for t in &tasks {
                println!("{}", task_line(t));
            }
            println!("Tasks: {}", tasks.len());
            println!(
                "{}add one with {BIN} task <task> --verify '<test>'",
                names::NEXT_MARK
            );
            Ok(())
        }
        [task] => {
            let wave = a
                .val("wave")
                .map(|w| {
                    w.parse::<i64>().ok().filter(|n| *n >= 0).ok_or_else(|| {
                        Fail::usage("--wave takes a number of 0 or more", usage.clone())
                    })
                })
                .transpose()?;
            let review = match a.val("review") {
                None => None,
                Some("yes") => Some(true),
                Some("no") => Some(false),
                Some(o) => return Err(Fail::usage(format!("--review {o}: use yes or no"), usage)),
            };
            let p = TaskPatch {
                wave,
                verify: a.val("verify").map(str::to_string),
                setup: a.val("setup").map(str::to_string),
                review,
                allow: a.val("allow").map(str::to_string),
            };
            if review == Some(false) {
                let r = l.read(|tx| {
                    ctx.require_role(&[crate::context::RoleKind::Lead], &format!("{BIN} task"))?;
                    records::must_job_full(tx, ctx.job_name()?)
                })?;
                // git and gh, so outside the ledger transaction
                let cfg = Config::load(env);
                if let Some((why, fix)) = repocheck::refuse_no_review(&cfg, env, &r, task)? {
                    return Err(Fail::new(
                        Code::Guard,
                        format!("--review no is refused: {why}"),
                        fix,
                    ));
                }
            }
            let created = l.write(|tx| {
                ctx.require_role(&[crate::context::RoleKind::Lead], &format!("{BIN} task"))?;
                records::upsert_task(tx, ctx.job_name()?, task, &p, "lead")
            })?;
            println!("{} task {task}", if created { "Added" } else { "Updated" });
            println!("{}see the job with {BIN} show", names::NEXT_MARK);
            Ok(())
        }
        _ => Err(Fail::usage("one task name", usage)),
    }
}

/// `bnt task drop <task> [--why W]`: throws away an unstarted brief in briefs/ on purpose (one [`names::OP_BRIEF_DROP`]
/// line in events; the ledger's shape is not changed). From then on next does not count that brief. Only the lead.
/// Refuses a name with no brief and a task that `bnt worker` already started (clean those up with `bnt cleanup`).
/// Dropping again does nothing.
fn cmd_task_drop(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!("{BIN} task {} <task> [--why W]", names::TASK_DROP);
    let a = Args::parse(rest, &["why"], &[], &usage)?;
    let [task] = a.pos.as_slice() else {
        return Err(Fail::usage("one task", usage));
    };
    if !records::valid_task_name(task) {
        return Err(Fail::usage(
            format!("bad task name: {task}"),
            "a task name is lower-case letters, digits and hyphens, up to 24 (the brief is briefs/<task>.md)",
        ));
    }
    let why = a.val("why").unwrap_or("").to_string();
    let (mut l, ctx) = open_ctx(env)?;
    let root = l.root.clone();
    let job = ctx.job.clone().ok_or_else(|| {
        Fail::context("the job is not resolved", "run it from the lead's terminal")
    })?;
    let path = crate::workers::brief_path(&root, &job, task);
    let text = fs::read(&path).map_err(|_| {
        Fail::new(
            Code::Guard,
            format!("no brief: {}", path.display()),
            format!("only briefs in briefs/ that have not started can be dropped. Check the name in the {BIN} next list"),
        )
    })?;
    let brief_sha = crate::sha::hex(&text);
    let dropped = l.write(|tx| {
        ctx.require_role(&[crate::context::RoleKind::Lead], &format!("{BIN} task {}", names::TASK_DROP))?;
        if records::get_task(tx, &job, task)?.is_some() {
            return Err(Fail::new(
                Code::Guard,
                format!("task {task} already ran {BIN} worker (it is in the ledger's tasks)"),
                format!("to clean up without merging: {BIN} cleanup {task}"),
            ));
        }
        if crate::guide::brief_dropped(tx, &job, task)? {
            return Ok(false);
        }
        message::event(
            tx,
            Some(&job),
            "lead",
            "note",
            &serde_json::json!({"op": names::OP_BRIEF_DROP, "task": task, "brief_sha": brief_sha, "why": why}),
        )?;
        Ok(true)
    })?;
    if dropped {
        println!(
            "Dropped brief {task} ({}. {BIN} next no longer counts it)",
            path.display()
        );
    } else {
        println!("Brief {task} is already dropped (nothing done)");
    }
    println!(
        "{}{BIN} next (to use it after all, {BIN} worker {task} adds it to tasks and it counts again)",
        names::NEXT_MARK
    );
    Ok(())
}

fn task_line(t: &records::TaskRow) -> String {
    let mut s = format!(
        "{} wave={} review={} verify={}",
        t.task,
        t.wave.map(|w| w.to_string()).unwrap_or_else(|| "-".into()),
        if t.review { "yes" } else { "no" },
        t.verify
    );
    if let Some(x) = &t.setup {
        s.push_str(&format!(" setup={x}"));
    }
    if let Some(x) = &t.allow {
        s.push_str(&format!(" allow={x}"));
    }
    if let Some(x) = &t.worker {
        s.push_str(&format!(" terminal={x}"));
    }
    if let Some(x) = t.verify_rc {
        s.push_str(&format!(" verify_rc={x}"));
    }
    if t.merged_at.is_some() {
        s.push_str(" merged");
    }
    s
}

pub(super) fn cmd_note(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} note <text> (a one-line note on the job, up to {} bytes)",
        records::NOTE_MAX
    );
    if rest.is_empty() || rest.iter().all(|s| s.trim().is_empty()) {
        return Err(Fail::usage("no text", usage));
    }
    let text = rest.join(" ");
    if text.len() > records::NOTE_MAX {
        return Err(Fail::new(
            Code::TooLarge,
            format!(
                "the note is {} bytes, over the limit of {}",
                text.len(),
                records::NOTE_MAX
            ),
            "make it shorter. Put long content in post info or a report",
        ));
    }
    let (mut l, ctx) = open_ctx(env)?;
    l.write(|tx| {
        ctx.require_role(&[crate::context::RoleKind::Lead], &format!("{BIN} note"))?;
        records::set_note(tx, ctx.job_name()?, &text, "lead")
    })?;
    println!("Wrote the note: {text}");
    println!("{}nothing to do", names::NEXT_MARK);
    Ok(())
}

pub(super) fn cmd_declare(rest: &[String], env: &Env) -> Res<()> {
    let usage =
        format!("{BIN} declare [--paths a,b] [--shared c,d] [--replace] [--repo R] [--base B]");
    let a = Args::parse(
        rest,
        &["paths", "shared", "repo", "base"],
        &["replace"],
        &usage,
    )?;
    no_args(&a.pos, &usage)?;
    let (mut l, ctx) = open_ctx(env)?;
    if a.flags.is_empty() {
        let job = ctx.job.clone().ok_or_else(|| {
            Fail::context("the job is not resolved", "run it from the lead's terminal")
        })?;
        match l.read(|tx| records::get_declare(tx, &job))? {
            Some(d) => println!("{}", declare_line(&d)),
            None => println!("No declaration"),
        }
        println!(
            "{}write one with {BIN} declare --paths <path,…>",
            names::NEXT_MARK
        );
        return Ok(());
    }
    let paths = split_list(a.val("paths"));
    let shared = split_list(a.val("shared"));
    let replace = a.has("replace");
    if paths.is_empty() && shared.is_empty() {
        return Err(Fail::usage(
            "--paths or --shared is required (--replace alone writes nothing)",
            usage,
        ));
    }
    let given = Declare {
        repo: a.val("repo").map(str::to_string),
        paths,
        shared,
        base_branch: a.val("base").map(str::to_string),
    };
    let (d, overlaps, info) = l.write(|tx| declare_write(tx, &ctx, &given, replace))?;
    println!("Declared: {}", declare_line(&d));
    for x in records::overlap_notice(&overlaps) {
        println!("{x}");
    }
    if let Some(id) = info {
        // the post is recorded; a failed delivery record is reported as deferred (declare does not fail on it)
        let dl = deliver::deliver_posted(&mut l, env, id).unwrap_or_else(|f| {
            Delivery::Deferred(format!("failed to record the delivery: {}", f.msg))
        });
        println!(
            "{}{id} (declaration info to the banto because the scope widened. info → banto)",
            names::POSTED_MARK
        );
        println!("{}", dl.line());
    }
    println!("{}nothing to do", names::NEXT_MARK);
    Ok(())
}

/// The write of `bnt declare` (lead). Adds to the current declaration (`replace` replaces it), checks the overlaps,
/// writes it, and when the scope widens posts a declare info to the banto (returns its ID; the caller delivers it).
fn declare_write(
    tx: &rusqlite::Connection,
    ctx: &Ctx,
    given: &Declare,
    replace: bool,
) -> Res<(Declare, Vec<records::Overlap>, Option<i64>)> {
    ctx.require_role(&[crate::context::RoleKind::Lead], &format!("{BIN} declare"))?;
    let job = ctx.job_name()?;
    let r = records::must_job_full(tx, job)?;
    let before = records::get_declare(tx, job)?;
    // by default add to the current declaration; --replace keeps only the items given. With no declaration, and with
    // --replace, start from an empty one with only the job's repo and base
    let empty = Declare {
        repo: r.repo.clone(),
        base_branch: r.base.clone(),
        ..Declare::default()
    };
    let old = match (&before, replace) {
        (Some(old), false) => old,
        _ => &empty,
    };
    let d = records::merge_declare(old, given);
    // a refusal (exit 12) posts nothing: check_declare returns first
    let overlaps = records::check_declare(tx, job, r.kind, &d)?;
    // with no declaration, compare with the empty one (only the job's repo and base)
    let widened = records::declare_widening(before.as_ref().unwrap_or(&empty), &d);
    records::put_declare(tx, job, &d, "lead")?;
    // only when the scope widens: one declare info to the banto
    let info = if widened.is_empty() {
        None
    } else {
        let body = declare_info_body(job, &widened, before.as_ref(), &d, &overlaps);
        let id = message::insert_message(
            tx,
            &message::NewMessage {
                job,
                kind: crate::message::MessageKind::Info,
                sender: "lead",
                recipient: "banto",
                ref_: None,
                body: &body,
                decisions: None,
                approve: None,
                wait_ok: false,
                dedup: true,
                head: None,
            },
            timefmt::now_ms(),
        )?
        .id();
        message::put_mark(tx, job, &Role::Lead.addr(), id, message::Mark::Declare)?;
        Some(id)
    };
    Ok((d, overlaps, info))
}

/// The body of the info of a declare that widened the scope. The first line is `Declare: <job> <what was added>`
/// ([`names::DECLARE_INFO_MARK`]), then the declaration before and after, and the overlaps that were reported and let
/// through.
fn declare_info_body(
    job: &str,
    widened: &[String],
    before: Option<&Declare>,
    after: &Declare,
    overlaps: &[records::Overlap],
) -> String {
    let mut b = format!(
        "{} {job} {}\n\nBefore: {}\nAfter: {}\n",
        names::DECLARE_INFO_MARK,
        widened.join(" "),
        before
            .map(declare_line)
            .unwrap_or_else(|| "no declaration".into()),
        declare_line(after)
    );
    let lines = records::overlap_notice_parts(overlaps).overlaps;
    if lines.is_empty() {
        b.push_str("Overlaps: none\n");
    } else {
        for x in lines {
            b.push_str(&format!("{x}\n"));
        }
    }
    b
}

fn declare_line(d: &Declare) -> String {
    format!(
        "repo={} paths={} shared={} base={}",
        d.repo.as_deref().unwrap_or("-"),
        if d.paths.is_empty() {
            "-".into()
        } else {
            d.paths.join(",")
        },
        if d.shared.is_empty() {
            "-".into()
        } else {
            d.shared.join(",")
        },
        d.base_branch.as_deref().unwrap_or("-"),
    )
}
