//! The hidden command `dev`.

use crate::context::{self, Role};
use crate::ctx::{Args, no_args, open};
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::message;
use crate::names::{self, BIN};
use crate::records::JobState;
use crate::timefmt;

use super::start::valid_job_name;

/// Hidden; only with `BANTO_DEV=1`. Tests and e2e make jobs and bindings with it.
pub(super) fn cmd_dev(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} dev seed-job <job-name> [--short S] [--kind K] [--state S] [--project P] | {BIN} dev bind --job R --role lead|worker|reviewer [--task T] --bind B [--term NAME] [--session SID] [--source startup] [--hc-term ID] | {BIN} dev seed-ask --job <job> --question '<question>' --option '<label>[=<description>]' … [--recommend N] [--json]"
    );
    let Some(sub) = rest.first().map(String::as_str) else {
        return Err(Fail::usage("after dev: seed-job, bind or seed-ask", usage));
    };
    match sub {
        "seed-job" => {
            let a = Args::parse(
                &rest[1..],
                &["short", "kind", "state", "project"],
                &[],
                &usage,
            )?;
            let [name] = a.pos.as_slice() else {
                return Err(Fail::usage("one job name", usage));
            };
            let theme = valid_job_name(name)?;
            let short = a
                .val("short")
                .map(str::to_string)
                .unwrap_or_else(|| theme.replace('-', "").chars().take(12).collect());
            let kind = a.val("kind").unwrap_or("scratch").to_string();
            let state = a.val("state").unwrap_or("active").to_string();
            let project = a.val("project").unwrap_or("none").to_string();
            let mut l = open(env)?;
            l.write(|tx| {
                tx.execute(
                    "INSERT INTO jobs(name, short, theme, project, kind, model, state, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'opus', ?6, ?7)",
                    rusqlite::params![name, short, theme, project, kind, state, timefmt::now_ms()],
                )
                .map_err(|e| Fail::usage(format!("cannot create the job: {e}"), usage.clone()))?;
                message::event(
                    tx,
                    Some(name),
                    "dev",
                    "transition",
                    &serde_json::json!({"from": null, "to": state, "rule": "dev seed-job"}),
                )?;
                Ok(())
            })?;
            println!(
                "Created the job: {name} (short {short}, {})",
                JobState::parse(&state).map_or(state.as_str(), |s| s.label())
            );
            println!(
                "{}{BIN} dev bind --job {name} --role lead --bind <B> --session <SID>",
                names::NEXT_MARK
            );
            Ok(())
        }
        "bind" => {
            let a = Args::parse(
                &rest[1..],
                &[
                    "job", "role", "task", "bind", "term", "session", "source", "hc-term",
                ],
                &[],
                &usage,
            )?;
            no_args(&a.pos, &usage)?;
            let need = |k: &str| {
                a.val(k)
                    .ok_or_else(|| Fail::usage(format!("--{k} is required"), usage.clone()))
            };
            let job = need("job")?;
            let role = Role::parse(need("role")?, a.val("task")).ok_or_else(|| {
                Fail::usage(
                    "--role is lead, worker or reviewer (worker and reviewer also need --task)",
                    usage.clone(),
                )
            })?;
            let bind = need("bind")?;
            let mut l = open(env)?;
            let short = l
                .read(|tx| message::get_job(tx, job))?
                .map(|r| r.short)
                .ok_or_else(|| Fail::usage(format!("no job {job}"), usage.clone()))?;
            let term = match (a.val("term"), role.job_term()) {
                (Some(t), _) => t.to_string(),
                (None, Some(t)) => t.name(&short),
                (None, None) => return Err(Fail::usage("--term is required", usage.clone())),
            };
            let outcome = l.write(|tx| {
                context::register_term(tx, &term, job, &role, bind)?;
                match a.val("session") {
                    Some(sid) => Ok(Some(context::bind_session(
                        tx,
                        bind,
                        sid,
                        a.val("source").unwrap_or("startup"),
                        a.val("hc-term"),
                        None,
                        context::ModeSeen::Unknown,
                    )?)),
                    None => Ok(None),
                }
            })?;
            println!(
                "Wrote terminal {term} to the ledger as the {} of {} (binding: {:?})",
                role.kind(),
                job,
                outcome
            );
            println!("{}nothing to do", names::NEXT_MARK);
            Ok(())
        }
        "seed-ask" => crate::ask::cmd_dev_seed(&rest[1..], env, &usage),
        other => Err(Fail::usage(format!("unknown dev kind: {other}"), usage)),
    }
}
