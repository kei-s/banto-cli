//! `bnt perm answer p<N>`, `bnt perm list` and `bnt show p<N>`: the permission prompts of the agents (src/perm.rs).

use std::time::Duration;

use serde_json::{Value, json};

use crate::context::RoleKind;
use crate::ctx::{Args, no_args, open_ctx, read_body_opt};
use crate::env::Env;
use crate::error::{Code, Fail, Reason, Res};
use crate::jsonout;
use crate::ledger::Ledger;
use crate::names::{self, BIN};
use crate::perm::{self, Answer, AnsweredFrom, Decision, Perm, Scope};
use crate::timefmt;

/// How long `perm answer` waits for the hook to take the answer, so that one call can say whether it arrived.
const DELIVERED_WAIT: Duration = Duration::from_millis(2500);

fn usage() -> String {
    let c = names::PERM_CMD;
    format!(
        "{BIN} {c} answer p<N> --hash <hash> --allow|--deny [--scope once|job] [--from local|tailnet[:<login>]] [--json] (deny reason on stdin) | {BIN} {c} list [--all] [--since <ms>] [--json]"
    )
}

pub(super) fn cmd_perm(rest: &[String], env: &Env) -> Res<()> {
    match rest.first().map(String::as_str) {
        Some("answer") => cmd_answer(&rest[1..], env),
        Some("list") => cmd_list(&rest[1..], env),
        _ => Err(Fail::usage(
            format!("after {}: answer or list", names::PERM_CMD),
            usage(),
        )),
    }
}

fn row_line(p: &Perm) -> String {
    let mut s = format!(
        "{} {} job={} role={} {}",
        p.label(),
        p.state,
        p.job,
        p.role,
        p.summary
    );
    if let Some(w) = p.closed_why {
        s.push_str(&format!(" reason={w}"));
    }
    s
}

/// `--all`: every row; else the ones that wait for an answer now. `--since <ms>`: the ones that appeared at or after it.
fn cmd_list(rest: &[String], env: &Env) -> Res<()> {
    let a = Args::parse(rest, &["since"], &["all", "json"], &usage())?;
    no_args(&a.pos, &usage())?;
    let since = match a.val("since") {
        None => 0,
        Some(v) => v.parse::<i64>().ok().filter(|n| *n >= 0).ok_or_else(|| {
            Fail::usage(
                format!("--since takes a time in epoch ms (a non-negative integer): {v}"),
                usage(),
            )
        })?,
    };
    let (mut l, _ctx) = open_ctx(env)?;
    let rows = l.read(|tx| {
        if a.has("all") {
            return perm::all(tx, since);
        }
        let mut rows = perm::waiting(tx, None, timefmt::now_ms())?;
        rows.retain(|p| p.at >= since);
        rows.reverse();
        Ok(rows)
    })?;
    if a.has("json") {
        jsonout::print_with_head(
            Some(&mut l),
            [
                ("all", json!(a.has("all"))),
                (
                    "perms",
                    rows.iter().map(perm::perm_json).collect::<Vec<_>>().into(),
                ),
            ],
        );
        return Ok(());
    }
    if rows.is_empty() {
        println!("No permission prompts");
    }
    for p in &rows {
        println!("{}", row_line(p));
    }
    println!("{}nothing to do", names::NEXT_MARK);
    Ok(())
}

/// `bnt show p<N> [--json]` (reads only).
pub(super) fn show(env: &Env, id: i64, as_json: bool) -> Res<()> {
    let (mut l, _ctx) = open_ctx(env)?;
    let p = l
        .read(|tx| perm::get(tx, id))?
        .ok_or_else(|| perm::no_perm(id))?;
    let v = perm::show_json(&l.root, &p);
    if as_json {
        jsonout::print_with_head(Some(&mut l), [("perm", v)]);
        return Ok(());
    }
    println!("{}", row_line(&p));
    println!("Folder: {}", p.cwd);
    // printed as JSON: control characters in the text do not reach the terminal
    for (name, key) in [("Input", "input"), ("Screen", "screen")] {
        if !v[key].is_null() {
            println!("{name}: {:#}", v[key]);
        }
    }
    println!("{}nothing to do", names::NEXT_MARK);
    Ok(())
}

/// What an answer that was recorded (or was there already) gives back.
struct Posted {
    rerun: bool,
    perm: Perm,
}

/// One JSON line with `--json`, on success and on every failure: the head, `posted`, `delivered`, `rerun`, `reason` and
/// `perm` (null when it was not read).
fn print_answer(
    led: Option<&mut Ledger>,
    reason: Reason,
    posted: Option<bool>,
    perm: Option<&Perm>,
) {
    jsonout::print_with_head(
        led,
        [
            ("posted", json!(posted.is_some())),
            ("delivered", json!(reason == Reason::PermDelivered)),
            ("rerun", json!(posted == Some(true))),
            ("reason", json!(reason.as_str())),
            ("perm", perm.map_or(Value::Null, perm::perm_json)),
        ],
    );
    jsonout::mark_printed();
}

fn cmd_answer(rest: &[String], env: &Env) -> Res<()> {
    let as_json = rest.iter().any(|a| a == "--json");
    let mut led: Option<Ledger> = None;
    let out = answer_do(rest, env, &mut led);
    if let Some(l) = led.as_mut() {
        perm::clean_or_warn(l);
    }
    match out {
        Ok(Posted { rerun, perm }) => {
            let reason = if perm.delivered_at.is_some() {
                Reason::PermDelivered
            } else {
                Reason::PermRecorded
            };
            if as_json {
                print_answer(led.as_mut(), reason, Some(rerun), Some(&perm));
                return Ok(());
            }
            println!(
                "{} {} ({})",
                if rerun {
                    "Already answered the same:"
                } else {
                    "Answered"
                },
                perm.label(),
                if reason == Reason::PermDelivered {
                    "the agent has the answer"
                } else {
                    "the agent has not taken the answer yet"
                }
            );
            println!("{}nothing to do", names::NEXT_MARK);
            Ok(())
        }
        Err(f) => {
            if as_json {
                let id = rest.iter().find_map(|a| perm::parse_id(a));
                let perm = match (led.as_mut(), id) {
                    (Some(l), Some(id)) => l.read(|tx| perm::get(tx, id)).ok().flatten(),
                    _ => None,
                };
                print_answer(led.as_mut(), f.reason(), None, perm.as_ref());
            }
            Err(f)
        }
    }
}

fn answer_do(rest: &[String], env: &Env, led: &mut Option<Ledger>) -> Res<Posted> {
    let a = Args::parse(
        rest,
        &["hash", "scope", "from"],
        &["allow", "deny", "json"],
        &usage(),
    )?;
    let bad = |msg: String| Fail::usage(msg, usage());
    let id = match a.pos.as_slice() {
        [id] => perm::parse_id(id)
            .ok_or_else(|| bad(format!("cannot read the ID of the permission prompt: {id}")))?,
        _ => return Err(bad("answer takes one ID (p<N>)".into())),
    };
    let hash = a
        .val("hash")
        .ok_or_else(|| bad("--hash is required (hash of open_perms)".into()))?
        .to_string();
    let decision = match (a.has("allow"), a.has("deny")) {
        (true, false) => Decision::Allow,
        (false, true) => Decision::Deny,
        _ => return Err(bad("give one of --allow and --deny".into())),
    };
    let scope = match a.val("scope") {
        None => Scope::Once,
        Some(s) => Scope::parse(s).ok_or_else(|| bad("--scope is once or job".into()))?,
    };
    let from = a
        .val("from")
        .map(|f| {
            AnsweredFrom::parse(f).ok_or_else(|| {
                bad("--from is local or tailnet[:<login>], up to 100 characters".into())
            })
        })
        .transpose()?;
    let (l, ctx) = open_ctx(env)?;
    ctx.require_role(
        &[RoleKind::Ui],
        &format!("{BIN} {} answer", names::PERM_CMD),
    )?;
    // only now: a refused role writes nothing, so the cleaner does not run for it
    let l = led.insert(l);
    let reason = read_body_opt()?.map(|r| r.trim().to_string());
    if decision == Decision::Allow && reason.is_some() {
        return Err(bad(
            "--allow takes no text on stdin (only a deny reason reaches the agent)".into(),
        ));
    }
    if reason.as_ref().is_some_and(|r| r.len() > perm::REASON_MAX) {
        return Err(Fail::new(
            Code::TooLarge,
            format!("the deny reason is over {} bytes", perm::REASON_MAX),
            "make it shorter",
        ));
    }
    let root = l.root.clone();
    let answer = Answer {
        id,
        hash,
        decision,
        scope,
        from,
        reason,
    };
    let rerun = l.write(|tx| perm::answer(tx, &root, &answer, timefmt::now_ms()))??;
    let perm = perm::wait_delivered(l, id, DELIVERED_WAIT)?;
    Ok(Posted { rerun, perm })
}
