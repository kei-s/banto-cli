//! `version` and `whoami`.

use crate::context::{self, Binding, Ctx, Role};
use crate::ctx::{Args, no_args, open_ctx};
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::ledger::Ledger;
use crate::message::{self};
use crate::names::BIN;
use crate::{VERSION, version_json};

pub(super) fn cmd_version(rest: &[String]) -> Res<()> {
    let a = Args::parse(rest, &[], &["json"], &format!("{BIN} version [--json]"))?;
    no_args(&a.pos, &format!("{BIN} version [--json]"))?;
    if a.has("json") {
        println!("{}", version_json());
    } else {
        println!("{BIN} {VERSION}");
    }
    Ok(())
}

fn whoami_line(l: &mut Ledger, ctx: &Ctx) -> Res<String> {
    let bind = match &ctx.binding {
        Binding::Bound => "yes".to_string(),
        Binding::Unbound(r) => format!("no ({r})"),
    };
    Ok(match &ctx.role {
        Some(Role::Banto) => format!(
            "role=banto terminal={} binding={bind}",
            ctx.term.as_deref().unwrap_or("-")
        ),
        Some(Role::Ui) => format!(
            "role={} (can write only post answer, ask answer, perm answer, pause, resume, go off, reopen of a lead that does not run and backlog keep, drop, hold and unhold)",
            context::UI
        ),
        Some(role) => {
            let job = ctx.job_name()?;
            let r = l.read(|tx| message::get_job(tx, job))?;
            let (short, state) = r
                .map(|r| (r.short, r.state.label().to_string()))
                .unwrap_or_default();
            let mut s = format!("role={} job={job} short={short} state={state}", role.kind());
            if let Some(t) = role.task() {
                s.push_str(&format!(" task={t}"));
            }
            s.push_str(&format!(" binding={bind}"));
            s
        }
        None => String::new(),
    })
}

pub(super) fn cmd_whoami(rest: &[String], env: &Env) -> Res<()> {
    no_args(rest, &format!("{BIN} whoami"))?;
    let (mut l, ctx) = open_ctx(env)?;
    if ctx.role.is_none() {
        let why = match &ctx.binding {
            Binding::Unbound(r) => r.clone(),
            Binding::Bound => String::new(),
        };
        println!("role=none ({why})");
        return Err(Fail::context(
            "the role is not resolved",
            format!(
                "the banto runs {BIN} banto register; a lead or worker runs it from a terminal {BIN} started"
            ),
        ));
    }
    println!("{}", whoami_line(&mut l, &ctx)?);
    Ok(())
}
