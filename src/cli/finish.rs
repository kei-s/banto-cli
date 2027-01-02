//! `finish` and its routes.

use crate::ctx::{Args, open_ctx, read_body_opt};
use crate::deliver::{self, Delivery};
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::flow;
use crate::flowcmd;
use crate::ground;
use crate::hc;
use crate::jobstate::End;
use crate::ledger::Ledger;
use crate::lifecycle::{self, Begin, Outcome, Route};
use crate::message;
use crate::names::{self, BIN};
use crate::records;

/// The English word of a finish route (the input word that `Route::parse` reads).
pub(super) fn route_word(r: Route) -> &'static str {
    match r {
        Route::End(End::Done) => "done",
        Route::End(End::Hold) => "hold",
        Route::Wait => "wait",
    }
}

/// Sends the info of a finish right after its write and prints the `Delivery:` line. The finish is recorded, so a failed
/// send changes neither its result nor its exit code (an SDK banto's next tick sends it again).
fn send_info(l: &mut Ledger, env: &Env, id: i64) {
    let d = deliver::deliver_posted(l, env, id).unwrap_or_else(|f| {
        Delivery::Deferred(format!("failed to record the delivery: {}", f.msg))
    });
    println!("{}", d.line());
}

pub(super) fn cmd_finish(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} finish done|hold|wait [--result success|failure|abort] (done and hold need --result. Body for the banto on stdin)"
    );
    let a = Args::parse(rest, &["result"], &[], &usage)?;
    let [route] = a.pos.as_slice() else {
        return Err(Fail::usage("one route (done, hold or wait)", usage));
    };
    let route = Route::parse(route)
        .ok_or_else(|| Fail::usage(format!("bad route: {route}"), usage.clone()))?;
    // None: wait. Every other route ends through closing and needs --result
    let close = match (route, a.val("result")) {
        (Route::Wait, Some(_)) => {
            return Err(Fail::usage("wait does not take --result", usage));
        }
        (Route::Wait, None) => None,
        (Route::End(_), None) => {
            return Err(Fail::usage(
                format!("{} needs --result success|failure|abort", route_word(route)),
                usage,
            ));
        }
        (Route::End(end), Some(r)) => Some((
            end,
            Outcome::parse(r).ok_or_else(|| {
                Fail::usage(format!("--result {r} is not allowed"), usage.clone())
            })?,
        )),
    };
    let (mut l, ctx) = open_ctx(env)?;
    ctx.require_role(&[crate::context::RoleKind::Lead], &format!("{BIN} finish"))?;
    let body = read_body_opt()?.unwrap_or_default();
    let job = ctx.job_name()?.to_string();
    l.read(|tx| lifecycle::refuse_repeated_body(tx, &ctx, &body))?;
    let Some((end, result)) = close else {
        let p = l.write(|tx| lifecycle::finish_wait(tx, &ctx, &body))?;
        println!("Waiting: {job}. Info {} to the banto", p.id());
        send_info(&mut l, env, p.id());
        println!(
            "{}{} (it returns on a request or answer from the banto, which makes the job active again)",
            names::NEXT_MARK,
            crate::wait::bg_step("--message")
        );
        return Ok(());
    };
    // what the body does besides telling the result, as that of a final: its next candidates, and the MCP line when no
    // final was answered
    let mut cands = Vec::new();
    let mut work = None;
    if end == End::Hold {
        let r = l.read(|tx| records::must_job_full(tx, &job))?;
        if !r.state.is_closed() {
            work = ground::hold_left_on(&mut l, &r)?;
        }
    } else {
        cands = crate::backlog::parse_cands(&body).map_err(|m| {
            Fail::usage(
                format!("next candidates format error: {m}"),
                crate::backlog::cands_fix(),
            )
        })?;
        let (r, answered) = l.read(|tx| {
            Ok((
                records::must_job_full(tx, &job)?,
                message::final_answered(tx, &job)?,
            ))
        })?;
        if !answered && !r.state.is_closed() {
            records::mcp_cli_final(&mut l, &job, &body, "finish done")?;
        }
        if result == Outcome::Success && !r.state.is_closed() {
            work = flow::unfinished(&mut l, env, &r)?;
        }
    }
    // (1)
    let begin = l.write(|tx| lifecycle::finish_begin(tx, &ctx, end, result, work))?;
    let hc_path = hc::check(&mut l, env).ok().map(|i| i.path);
    match &begin {
        Begin::Closed { state } => {
            println!("Already closed: {job} ({})", state.label());
        }
        Begin::Closing { again } => {
            if *again {
                println!("Continuing from closing: {job}");
            }
            // (2) stop the worker and reviewer terminals, before the unread messages are counted again (any left over are picked up
            // again by the cleanup in (4))
            flowcmd::print_stop_workers(&mut l, env, &job);
            // records not written, when closing with success or failure: printed only, it does not stop
            if crate::recordcheck::result_checks_records(result) {
                let root = l.root.clone();
                let warn = l.read(|tx| {
                    let r = records::must_job_full(tx, &job)?;
                    crate::recordcheck::stale_lines(tx, &root, &r)
                });
                for line in warn.unwrap_or_default() {
                    println!("{line}");
                }
            }
            // (3)
            let lifecycle::Closed {
                info,
                closed,
                maybe,
                added,
            } = l.write(|tx| lifecycle::finish_close(tx, &ctx, end, result, &body, &cands))?;
            println!(
                "Closed: {job} ({}, {}). Info {info} to the banto",
                route_word(route),
                result.word()
            );
            // before the worktrees go and this terminal closes: either can take long or cut the command off
            send_info(&mut l, env, info);
            if !closed.is_empty() {
                println!(
                    "Closed backlog items: {} ({})",
                    closed.len(),
                    closed
                        .iter()
                        .map(|id| crate::backlog::fmt_id(*id))
                        .collect::<Vec<_>>()
                        .join(",")
                );
            }
            if !added.is_empty() {
                println!("{}", crate::backlog::added_line(&added));
            }
            crate::perm::clean_or_warn(&mut l);
            for line in maybe {
                println!("{line}");
            }
        }
    }
    // (4) remove the worktrees and targets of finished tasks (a failure does not stop)
    flowcmd::print_finish_sweep(&mut l, env, &job);
    // a job that ends takes an auto-merge without a ground with it. The job is closed, so a failure ends the command only
    // after the rest
    let mut left = Ok(());
    if end == End::Done {
        match ground::end_of_job(&mut l, env, &job, "finish") {
            Ok(line) => line.iter().for_each(|x| println!("{x}")),
            Err(f) => {
                println!("{}", f.msg);
                left = Err(f);
            }
        }
    }
    // (5) fold the WAL before closing, then close the own terminal
    let _ = l.checkpoint();
    println!("{}nothing to do (this terminal closes)", names::NEXT_MARK);
    use std::io::Write as _;
    let _ = std::io::stdout().flush();
    // an SDK lead runs inside the agent, so a detached child removes the terminal after it has seen the host's POST /close and
    // the end of the agent (the child must not stop when the agent closes)
    if let Some(t) = ctx.term.as_deref()
        && l.read(|tx| crate::sdk::is_sdk_term(tx, t, &job))
            .unwrap_or(false)
    {
        if let Err(e) = crate::sdk::spawn_close(env, t) {
            eprintln!(
                "{BIN}: Warning: cannot start the host cleanup: {e} (run {BIN} {} close {t})",
                names::SDK_CMD
            );
        }
        return left;
    }
    if let (Some(p), Some(t)) = (&hc_path, ctx.term.as_deref()) {
        let _ = hc::kill(p, t);
    }
    left
}
