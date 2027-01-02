//! "Ask about everything" (`bnt go off [--job <job>] [--reason R]`, `bnt go on [--job <job>] --said '<words>'`, `bnt go`),
//! and the always-ask list with that state applied ([`Asks`]).
//!
//! - The state is the newest events row `ev=go` with op `off` or `on` of its scope: every job (job NULL) or one job. The
//!   go rows of the merges ([`crate::mergeask::note_go`]) have no op. A job is asked about everything while either of its two
//!   scopes is off
//! - While it is off, every item of the always-ask list counts as asked, whatever the config removes, and a delegated
//!   approval passes nothing ([`crate::delegate::check_answer`], [`crate::mergeask::MergeAsk::delegated_why`])
//! - Tightening is open to the banto, the ui and a lead (its own job). Loosening is for the banto only, with words that
//!   the user typed in the banto's session after the off ([`message::typed_words`])
//! - `off` writes the state first and turns off the auto-merges that no approval of the user covers after that
//!   ([`flow::sweep_unapproved`]). A merge step reads the state again in the transaction that writes its go row
//!   ([`crate::mergeask::note_go`]): it either comes before the off and the sweep sees it, or it undoes what it turned on

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::json;

use crate::config::{ASK_ITEMS, AskItem, Config};
use crate::context::{Ctx, Role, RoleKind};
use crate::ctx::{Args, no_args, open_ctx};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::flow::{self, AutoSwept};
use crate::ledger::Ledger;
use crate::mergeask::EV_GO;
use crate::message;
use crate::names::{BIN, NEXT_MARK};
use crate::records::{self, JobState};
use crate::timefmt;

/// The `why` of the automerge events when asking about everything stopped auto-merge.
pub const WHY: &str = "ask-all";

const OP_OFF: &str = "off";
const OP_ON: &str = "on";

/// One scope that is off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Off {
    /// None: every job
    pub job: Option<String>,
    /// epoch ms
    pub since: i64,
    pub reason: Option<String>,
}

fn scope(job: Option<&str>) -> String {
    job.map_or_else(|| "all jobs".to_string(), |j| format!("job {j}"))
}

/// ` --job <job>` for a command line (empty for every job).
fn job_flag(job: Option<&str>) -> String {
    job.map(|j| format!(" --job {j}")).unwrap_or_default()
}

impl Off {
    /// "all jobs since <time> (<reason>)".
    pub fn label(&self) -> String {
        let why = self
            .reason
            .as_deref()
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        format!(
            "{} since {}{why}",
            scope(self.job.as_deref()),
            timefmt::local_minute(self.since)
        )
    }
}

fn labels(offs: &[Off]) -> String {
    offs.iter().map(Off::label).collect::<Vec<_>>().join("; ")
}

/// The scope `job` (None: every job) when it is off by itself.
fn off_of(conn: &Connection, job: Option<&str>) -> Res<Option<Off>> {
    let read = |r: &Row<'_>| -> rusqlite::Result<(String, Off)> {
        Ok((
            r.get(0)?,
            Off {
                job: job.map(str::to_string),
                since: r.get(1)?,
                reason: r.get(2)?,
            },
        ))
    };
    let last = conn
        .query_row(
            "SELECT json_extract(data, '$.op'), at, json_extract(data, '$.reason') FROM events
             WHERE job IS ?1 AND ev=?2 AND json_extract(data, '$.op') IN (?3, ?4) ORDER BY seq DESC LIMIT 1",
            params![job, EV_GO, OP_OFF, OP_ON],
            read,
        )
        .optional()?;
    Ok(last.filter(|(op, _)| op == OP_OFF).map(|(_, off)| off))
}

/// What makes bnt ask about everything in job `job` (None: only what holds for every job); empty while the config alone
/// decides.
pub fn in_force(conn: &Connection, job: Option<&str>) -> Res<Vec<Off>> {
    let mut v: Vec<Off> = off_of(conn, None)?.into_iter().collect();
    if let Some(j) = job {
        v.extend(off_of(conn, Some(j))?);
    }
    Ok(v)
}

/// [`in_force`] of a job in words ([`Off::label`], separated by "; "). None when it is not.
pub fn everything(conn: &Connection, job: &str) -> Res<Option<String>> {
    let v = in_force(conn, Some(job))?;
    Ok((!v.is_empty()).then(|| labels(&v)))
}

/// Every scope that is off, jobs that are done left out.
fn live(conn: &Connection) -> Res<Vec<Off>> {
    let mut v = in_force(conn, None)?;
    let jobs = conn
        .prepare("SELECT name FROM jobs WHERE state != ?1 ORDER BY name")?
        .query_map(params![JobState::Done], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for j in jobs {
        v.extend(off_of(conn, Some(&j))?);
    }
    Ok(v)
}

/// The line for next (banto), status and `bnt go`: the scopes that are off and since when. None when none is.
pub fn notice(conn: &Connection) -> Res<Option<String>> {
    let v = live(conn)?;
    Ok((!v.is_empty()).then(|| {
        format!(
            "Asking about everything: {} (it ends with {BIN} go on, on the user's word)",
            labels(&v)
        )
    }))
}

/// The always-ask list that counts: the config's, with the state of `bnt go` applied. Every place that decides or shows
/// whether an item is asked about goes by it.
#[derive(Debug, Clone)]
pub struct Asks {
    list: Vec<&'static AskItem>,
    offs: Vec<Off>,
}

impl Asks {
    /// The list for job `job` (None: for no job in particular).
    pub fn read(conn: &Connection, cfg: &Config, job: Option<&str>) -> Res<Asks> {
        let offs = in_force(conn, job)?;
        let list = if offs.is_empty() {
            cfg.asks()
        } else {
            ASK_ITEMS.iter().collect()
        };
        Ok(Asks { list, offs })
    }

    /// The list of the config alone, for a place with no ledger.
    pub fn of_config(cfg: &Config) -> Asks {
        Asks {
            list: cfg.asks(),
            offs: Vec::new(),
        }
    }

    /// [`Asks::read`] where no ledger is open. Without a ledger, or with one that cannot be read, the config alone counts.
    pub fn open(env: &Env, cfg: &Config, job: Option<&str>) -> Asks {
        let read = || -> Res<Option<Asks>> {
            let Some(mut l) = Ledger::open_existing(&env.state_root()?)? else {
                return Ok(None);
            };
            l.read(|tx| Asks::read(tx, cfg, job)).map(Some)
        };
        read()
            .ok()
            .flatten()
            .unwrap_or_else(|| Asks::of_config(cfg))
    }

    /// What is asked about, in the order of [`ASK_ITEMS`].
    pub fn list(&self) -> &[&'static AskItem] {
        &self.list
    }

    /// What is not asked about.
    pub fn not_asked(&self) -> Vec<&'static AskItem> {
        ASK_ITEMS
            .iter()
            .filter(|a| !self.list.contains(a))
            .collect()
    }

    pub fn has(&self, id: &str) -> bool {
        self.list.iter().any(|a| a.id == id)
    }

    /// The scopes that are off ([`Off::label`]), separated by "; ". None while the config alone decides.
    pub fn everything(&self) -> Option<String> {
        (!self.offs.is_empty()).then(|| labels(&self.offs))
    }
}

/// Writes the off of a scope. When it is off already, nothing is written and that one is returned.
fn put_off(
    conn: &Connection,
    job: Option<&str>,
    reason: Option<&str>,
    by: &str,
) -> Res<Option<Off>> {
    let was = off_of(conn, job)?;
    if was.is_none() {
        message::event(
            conn,
            job,
            by,
            EV_GO,
            &json!({"op": OP_OFF, "reason": reason}),
        )?;
    }
    Ok(was)
}

/// Whether the role may turn the scope off: the banto, the ui, and a lead for its own job. Returns the actor.
fn may_turn_off(ctx: &Ctx, job: Option<&str>) -> Res<String> {
    let role = ctx.require_role(
        &[RoleKind::Banto, RoleKind::Ui, RoleKind::Lead],
        &format!("{BIN} go off"),
    )?;
    if *role == Role::Lead {
        let own = ctx.job_name()?;
        if job != Some(own) {
            return Err(Fail::context(
                format!(
                    "a lead can turn on asking about everything only for its own job, not for {}",
                    scope(job)
                ),
                format!("{BIN} go off --job {own}"),
            ));
        }
    }
    Ok(role.addr())
}

fn reopen_hint(job: &str, held: bool) -> String {
    if held {
        format!(". The job is held: {BIN} reopen {job} to have its lead ask for the merge")
    } else {
        String::new()
    }
}

fn cmd_off(
    l: &mut Ledger,
    env: &Env,
    ctx: &Ctx,
    job: Option<&str>,
    reason: Option<&str>,
) -> Res<()> {
    let was = l.write(|tx| {
        let by = may_turn_off(ctx, job)?;
        if let Some(j) = job {
            records::must_job_full(tx, j)?;
        }
        put_off(tx, job, reason, &by)
    })?;
    match was {
        Some(o) => println!("Already asking about everything: {} (unchanged)", o.label()),
        None => println!(
            "Asking about everything from now on: {}. Every item of the always-ask list counts as asked",
            scope(job)
        ),
    }
    // also when it was off already: a turn-off that failed the last time is finished
    let mut failed = Vec::new();
    for s in flow::sweep_unapproved(l, env, job)? {
        match s {
            AutoSwept::Off { job, pr, held } => {
                let next = reopen_hint(&job, held);
                println!(
                    "PR #{pr} (job {job}): auto-merge turned off (no approval of the user covers it){next}"
                );
            }
            AutoSwept::Closed { job, pr, state } => {
                println!("PR #{pr} (job {job}): already {state}, nothing to turn off");
            }
            AutoSwept::Approved { job, pr, message } => println!(
                "PR #{pr} (job {job}): goes on (the user approved the merge, message {message})"
            ),
            AutoSwept::Failed { job, pr, held, why } => {
                let next = reopen_hint(&job, held);
                println!("PR #{pr} (job {job}): auto-merge could NOT be turned off{next}");
                failed.push(format!("PR #{pr} (job {job}): {why}"));
            }
        }
    }
    if !failed.is_empty() {
        return Err(Fail::new(
            Code::External,
            format!(
                "{BIN} asks about everything now, but auto-merge is still on for {}",
                failed.join("; ")
            ),
            format!(
                "check gh auth status and the network, then run {BIN} go off{} again (GitHub may merge these until then; {BIN} also tries again by itself)",
                job_flag(job)
            ),
        ));
    }
    println!(
        "{NEXT_MARK}nothing to do ({BIN} go on{} --said '<words the user typed>' ends it)",
        job_flag(job)
    );
    Ok(())
}

fn cmd_on(l: &mut Ledger, env: &Env, ctx: &Ctx, job: Option<&str>, said: &str) -> Res<()> {
    let cmd = format!("{BIN} go on{}", job_flag(job));
    let session = crate::agent::session_id(crate::agent::running(env), env);
    let (was, rest) = l.write(|tx| {
        let by = ctx.require_role(&[RoleKind::Banto], &cmd)?.addr();
        if let Some(j) = job {
            records::must_job_full(tx, j)?;
        }
        let was = off_of(tx, job)?;
        if let Some(off) = &was {
            let after = message::After {
                at: off.since,
                what: format!("after {BIN} go off for {}", scope(job)),
            };
            let fix = format!(
                "it stays off. Only the user can end it: when they type it themselves, {cmd} --said '<a copy of those words>'"
            );
            let prompt = message::typed_words(tx, said, session, &after, job, &fix)?;
            message::event(
                tx,
                job,
                &by,
                EV_GO,
                &json!({"op": OP_ON, "said": said, "prompt": prompt}),
            )?;
        }
        Ok((was, live(tx)?))
    })?;
    match was {
        Some(_) => println!(
            "The config decides again what is asked about: {}",
            scope(job)
        ),
        None => println!("Not off by itself: {} (nothing changed)", scope(job)),
    }
    if !rest.is_empty() {
        println!("Still asking about everything: {}", labels(&rest));
    }
    println!("{NEXT_MARK}nothing to do ({BIN} go shows the state)");
    Ok(())
}

fn cmd_show(l: &mut Ledger, env: &Env, ctx: &Ctx) -> Res<()> {
    let cfg = Config::load(env);
    let (line, asks) = l.read(|tx| Ok((notice(tx)?, Asks::read(tx, &cfg, ctx.job.as_deref())?)))?;
    println!(
        "{}",
        line.unwrap_or_else(|| "The config decides what is asked about".to_string())
    );
    println!("Not asked: {}", crate::config::ids(&asks.not_asked()));
    println!("{NEXT_MARK}nothing to do ({BIN} go off asks about everything)");
    Ok(())
}

pub fn cmd_go(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} go | {BIN} go off [--job <job>] [--reason R] (banto, UI, lead for its own job) | {BIN} go on [--job <job>] --said '<words the user typed>' (banto)"
    );
    let Some((word, rest)) = rest.split_first() else {
        let (mut l, ctx) = open_ctx(env)?;
        return cmd_show(&mut l, env, &ctx);
    };
    match word.as_str() {
        OP_OFF => {
            let a = Args::parse(rest, &["job", "reason"], &[], &usage)?;
            no_args(&a.pos, &usage)?;
            let reason = crate::pause::reason_of(&a)?;
            let (mut l, ctx) = open_ctx(env)?;
            cmd_off(&mut l, env, &ctx, a.val("job"), reason.as_deref())
        }
        OP_ON => {
            let a = Args::parse(rest, &["job", "said"], &[], &usage)?;
            no_args(&a.pos, &usage)?;
            let Some(said) = a.val("said").map(str::trim).filter(|s| !s.is_empty()) else {
                return Err(Fail::usage(
                    format!("{BIN} go on needs --said '<words the user typed>'"),
                    usage,
                ));
            };
            let (mut l, ctx) = open_ctx(env)?;
            cmd_on(&mut l, env, &ctx, a.val("job"), said)
        }
        w => Err(Fail::usage(format!("unknown word: {w}"), usage)),
    }
}
