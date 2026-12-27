//! `show`, `status`, `banto` and `show --answer-line`.

use crate::ask::answer_line;
use crate::context::{self, Role};
use crate::ctx::{Args, no_args, open, open_ctx};
use crate::deliver;
use crate::env::{Env, HC_TERMINAL_VAR};
use crate::error::{Fail, Res};
use crate::follow::{HcLook, HcSeen};
use crate::hint;
use crate::ledger::Ledger;
use crate::message::{self};
use crate::names::{self, BIN};
use crate::records;
use crate::report;
use crate::timefmt;

use super::inbox::parse_id;

/// `show <message ID> --answer-line 1=2,…`: builds the banto's `post answer` line from the options chosen for the
/// decisions and prints it (read only). The approvals come from [`crate::decisions::answer_approvals`]. It does not
/// build the body (stdin), except for a declaration info, whose chosen answer is the body
/// ([`crate::ask::declare_answer_line`]).
fn show_answer_line(target: Option<&str>, sel: &str, json: bool, env: &Env) -> Res<()> {
    let fix = format!(
        "{BIN} show <message-id> --answer-line <decision>=<option>,… (e.g. --answer-line 1=1,2=2)"
    );
    let id = match target {
        Some(t) if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) => parse_id(t)?,
        _ => {
            return Err(Fail::usage("--answer-line needs a message id", fix));
        }
    };
    let choice = message::parse_choice(sel)?;
    let (mut l, _ctx) = open_ctx(env)?;
    let (m, head) = l.read(|tx| Ok((message::get_message(tx, id)?, crate::jsonout::head(tx)?)))?;
    let m = m.ok_or_else(|| {
        Fail::usage(format!("no message {id}"), fix.clone())
            .with_reason(crate::error::Reason::NoMessage)
    })?;
    if l.read(|tx| message::is_declare(tx, m.id, m.kind, &m.body))? {
        // a declaration info: one question whose options are names::DECLARE_ANSWERS, relayed as the body
        let word = match choice.iter().collect::<Vec<_>>().as_slice() {
            [(1, k)] => (**k as usize)
                .checked_sub(1)
                .and_then(|i| names::DECLARE_ANSWERS.get(i)),
            _ => None,
        }
        .ok_or_else(|| {
            Fail::usage(
                format!(
                    "message {id} is a declaration info: choose 1=1 ({}) or 1=2 ({})",
                    names::DECLARE_ANSWERS[0],
                    names::DECLARE_ANSWERS[1]
                ),
                format!("{BIN} show {id} --answer-line 1=1"),
            )
        })?;
        let line = crate::ask::declare_answer_line(id, word);
        if json {
            let mut v = head;
            v.insert("line".into(), serde_json::json!(line));
            println!("{}", serde_json::Value::Object(v));
        } else {
            println!("{}{line}", names::NEXT_MARK);
        }
        return Ok(());
    }
    if !m.kind.needs_answer() {
        return Err(Fail::usage(
            format!(
                "message {id} is a {} (--answer-line is only for a question, final or declaration info)",
                m.kind
            ),
            format!("find the id of a question or final with {BIN} inbox"),
        ));
    }
    let pts: Vec<crate::decisions::Decision> = m
        .decisions
        .as_deref()
        .and_then(|p| serde_json::from_str(p).ok())
        .filter(|p: &Vec<crate::decisions::Decision>| !p.is_empty())
        .ok_or_else(|| {
            Fail::usage(
                format!("message {id} has no decisions (--answer-line cannot build a line)"),
                format!(
                    "read the body with {BIN} show {id} and type {BIN} post answer {id} by hand"
                ),
            )
        })?;
    let line = answer_line(id, m.kind, &pts, &choice)?;
    if json {
        let mut v = head;
        v.insert("line".into(), serde_json::json!(line));
        println!("{}", serde_json::Value::Object(v));
    } else {
        println!("{line}");
        println!("{}printf '%s' '<answer text>' | {line}", names::NEXT_MARK);
    }
    Ok(())
}

pub(super) fn cmd_show(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} show [<job>|<message-id>] [--full] [--all] [--page N] [--json] [--no-hc] | show <message-id> --answer-line 1=2,… [--json]"
    );
    let a = Args::parse(
        rest,
        &["page", "answer-line"],
        &["all", "full", "json", "no-hc"],
        &usage,
    )?;
    if a.pos.len() > 1 {
        return Err(Fail::usage("at most one argument", usage));
    }
    let json = a.has("json");
    if let Some(sel) = a.val("answer-line") {
        return show_answer_line(a.pos.first().map(String::as_str), sel, json, env);
    }
    if json && a.val("page").is_some() {
        return Err(Fail::usage(
            "--page is only for text output (--json prints the whole body)",
            usage,
        ));
    }
    // a question (a<N>) and a permission prompt (p<N>) are looked up before a job whose lead name (short) has the same
    // form
    if let Some(t) = a.pos.first().filter(|t| crate::ask::looks_like_id(t)) {
        return crate::ask::show(env, crate::ask::parse_id(t)?, json);
    }
    if let Some(id) = a.pos.first().and_then(|t| crate::perm::parse_id(t)) {
        return super::perm::show(env, id, json);
    }
    let (mut l, ctx) = open_ctx(env)?;
    let target = a.pos.first().cloned().or_else(|| ctx.job.clone());
    match target {
        Some(t) if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) => {
            let id = parse_id(&t)?;
            if json {
                let v = l.read(|tx| {
                    let m = message::get_message(tx, id)?.ok_or_else(|| {
                        Fail::usage(format!("no message {id}"), usage.clone())
                            .with_reason(crate::error::Reason::NoMessage)
                    })?;
                    crate::jsonout::show_message(tx, &m)
                })?;
                println!("{}", serde_json::to_string(&v)?);
                return Ok(());
            }
            let page: usize = match a.val("page") {
                Some(p) => p.parse().ok().filter(|p| *p > 0).ok_or_else(|| {
                    Fail::usage("--page takes a number of 1 or more", usage.clone())
                })?,
                None => 1,
            };
            let m = l
                .read(|tx| message::get_message(tx, id))?
                .ok_or_else(|| Fail::usage(format!("no message {id}"), usage.clone()))?;
            let (chunk, total) = message::page_of(&m.body, page);
            println!("{}", message::render_header(&m));
            if let Some(p) = &m.decisions {
                println!("decisions: {p}");
            }
            print!("{chunk}");
            if !chunk.ends_with('\n') {
                println!();
            }
            let home = env.home().ok();
            if let Some(h) = l.read(|tx| hint::user_hint(tx, home.as_deref(), &m))? {
                println!("{h}");
            }
            if total > 1 {
                println!("(page {page}/{total})");
            }
            if page < total {
                println!("{}{BIN} show {id} --page {}", names::NEXT_MARK, page + 1);
            } else {
                println!("{}nothing to do", names::NEXT_MARK);
            }
        }
        Some(t) => {
            let r = l.read(|tx| message::resolve_job(tx, &t))?;
            // terminal state: a terminal that hc says has finished is not shown as working (as the ledger says when hc does not
            // answer or with --no-hc; the ledger is not written)
            let gone = if a.has("no-hc") {
                Default::default()
            } else {
                deliver::gone_terms(&mut l, env, Some(&r.name), None)
            };
            if json {
                let root = l.root.clone();
                let mut v =
                    l.read(|tx| crate::jsonout::show_job(tx, &root, &r.name, a.has("all")))?;
                crate::jsonout::mark_gone(&mut v, &gone);
                println!("{}", serde_json::to_string(&v)?);
                return Ok(());
            }
            // a summary by default; declarations, terminals, done messages and events need --full (--all shows every event, so it
            // includes --full)
            let all_out = a.has("full") || a.has("all");
            let (text, full) = l.read(|tx| {
                Ok((
                    if all_out {
                        report::render_job(tx, &r.name, a.has("all"), &gone)?
                    } else {
                        report::render_job_summary(tx, &r.name)?
                    },
                    records::must_job_full(tx, &r.name)?,
                ))
            })?;
            print!("{text}");
            // the project records: bnt does not create them, it only says whether they are there
            if let Some(p) = records::ProjectRecords::of(&l.root, &full.project) {
                println!("project record ({}): {}", full.project, p.paths_text());
            }
            if all_out {
                println!("{}see everything with {BIN} status", names::NEXT_MARK);
            } else {
                println!(
                    "{}see everything with {BIN} status (declarations, terminals, all messages and events: {BIN} show {} --full)",
                    names::NEXT_MARK,
                    r.name
                );
            }
        }
        None if json => {
            return Err(Fail::usage(
                "--json needs one job or message id (for everything: status --json)",
                usage,
            ));
        }
        None => {
            let s = l.read(|tx| report::summary(tx, None, false))?;
            print!("{}", report::render_status(&s, false));
            println!("{}{BIN} show <job> for details of one", names::NEXT_MARK);
        }
    }
    Ok(())
}

/// Elapsed milliseconds (rounded down).
fn ms_of(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Marks SDK conversations as lost, before status reads. When the lock is held it writes nothing and returns the
/// conversations it could not write. A failure warns and gives an empty result (status does not stop).
fn scan_lost(l: &mut Ledger, env: &Env) -> crate::sdk::LostScan {
    let r = crate::sdk::mark_lost_hosts_nowait(l, env).unwrap_or_else(|f| {
        eprintln!("{BIN}: cannot write the conversation host state: {}", f.msg);
        Default::default()
    });
    if !r.unwritten.is_empty() {
        eprintln!(
            "{BIN}: the ledger was busy, so the next status writes the {} lost",
            r.unwritten.len()
        );
    }
    r
}

/// What one read of the state gives, for the text and the JSON of status alike.
struct Gathered {
    summary: report::Summary,
    paused: Option<crate::pause::Paused>,
    /// the line of asking about everything ([`crate::askall::notice`])
    asking: Option<String>,
    backlog: crate::backlog::Counts,
    gate_waits: Vec<crate::loadgate::GateWait>,
    watcher: crate::hook::WatcherState,
    alarms: Vec<crate::alarm::Alarm>,
    /// what hc said (nothing with --no-hc)
    hc: HcSeen,
    /// the JSON of the ledger part (None for the text)
    json: Option<serde_json::Value>,
}

/// What a status shows.
struct StatusQuery {
    /// build the JSON (None: the text)
    json: Option<crate::jsonout::StatusOpts>,
    /// a lead or a worker sees only its own job
    only: Option<String>,
    /// role ui asks (its read mark is written)
    ui: bool,
}

/// The time per section (timing_ms of status --json), to see where a slow status spent its time.
struct Laps {
    start: std::time::Instant,
    last: std::time::Instant,
    ms: serde_json::Map<String, serde_json::Value>,
}

impl Laps {
    fn start() -> Laps {
        let now = std::time::Instant::now();
        Laps {
            start: now,
            last: now,
            ms: serde_json::Map::new(),
        }
    }

    fn lap(&mut self, k: &str) {
        let now = std::time::Instant::now();
        self.ms
            .insert(k.into(), serde_json::json!(ms_of(now - self.last)));
        self.last = now;
    }

    fn total(mut self) -> serde_json::Value {
        self.ms.insert(
            "total".into(),
            serde_json::json!(ms_of(self.start.elapsed())),
        );
        serde_json::Value::Object(self.ms)
    }
}

/// Reads everything a status shows.
fn gather(
    l: &mut Ledger,
    env: &Env,
    q: &StatusQuery,
    look: HcLook,
    laps: &mut Laps,
) -> Res<Gathered> {
    let only = q.only.as_deref();
    let root = l.root.clone();
    // when the screen (role ui) read it: a file under the root, not the ledger; the banto's status reads it for ui-stale
    if q.ui {
        crate::alarm::mark_ui_seen(&root);
    }
    // the alarms, before reading (this is also where conversations whose Agent SDK host died become lost); always for the
    // whole ledger, even when the role narrows the rest
    let lost = scan_lost(l, env);
    laps.lap("sdk");
    let alarms = crate::alarm::collect(l, env, &lost);
    laps.lap("alarms");
    // terms[].status of the JSON: a terminal that hc says has finished is not shown with an old state from the ledger
    // (the ledger is not written). The text status does not show terminal states, so it does not call hc. With --no-hc, as
    // the ledger says
    let gone = match look {
        HcLook::Ask if q.json.is_some() => deliver::gone_terms(l, env, None, only),
        HcLook::Ask | HcLook::Skip => Default::default(),
        HcLook::Keep(seen) => seen.gone.clone(),
    };
    laps.lap("hc");
    let (done_limit, done_since) = match q.json {
        Some(o) if o.all => (crate::jsonout::DONE_LIMIT, o.done_since),
        _ => (0, None),
    };
    // the banto's turn state when no watcher runs (one hc get, only then; none with --no-hc)
    let watcher_hc = match look {
        HcLook::Skip => None,
        HcLook::Ask | HcLook::Keep(_) => crate::hc::hc_path(env).ok(),
    };
    let (summary, paused, asking, json, backlog, gate_waits, watcher) = l.read(|tx| {
        let paused = crate::pause::get(tx)?;
        let asking = crate::askall::notice(tx)?;
        let watcher = crate::hook::watcher_state(tx, &root, watcher_hc.as_deref())?;
        // moves refused at a gate and not run again yet
        let gate_waits = crate::loadgate::pending_refusals(tx, only)?;
        let backlog = crate::backlog::counts(tx)?;
        let s = report::summary_scoped(tx, only, done_limit, done_since)?;
        let v = match q.json {
            Some(opts) => {
                let mut v = crate::jsonout::status(tx, &root, &s, opts)?;
                // the owners of the conversations
                v["convs"] = crate::sdk::convs_json(tx, only, &lost.unwritten)?;
                // the permission prompts that wait for an answer
                v["open_perms"] = crate::perm::open_json(tx, &root, only, timefmt::now_ms())?;
                Some(v)
            }
            None => None,
        };
        Ok((s, paused, asking, v, backlog, gate_waits, watcher))
    })?;
    laps.lap("summary");
    // workers and reviewers left behind (banto only; None without a warning when hc does not answer; with --no-hc hc is
    // not called)
    let strays = match look {
        HcLook::Ask if only.is_none() => crate::workers::find_strays(l, env),
        HcLook::Ask | HcLook::Skip => None,
        HcLook::Keep(seen) => seen.strays.clone(),
    };
    laps.lap("strays");
    Ok(Gathered {
        summary,
        paused,
        asking,
        backlog,
        gate_waits,
        watcher,
        alarms,
        hc: HcSeen { gone, strays },
        json,
    })
}

/// The JSON of one status (`status --json` prints it once, `--follow` each time it changes), and what hc said for it.
fn status_json(
    l: &mut Ledger,
    env: &Env,
    q: &StatusQuery,
    look: HcLook,
    mut laps: Laps,
) -> Res<(serde_json::Value, HcSeen)> {
    let g = gather(l, env, q, look, &mut laps)?;
    let mut v = g.json.unwrap_or_default();
    crate::jsonout::mark_gone(&mut v, &g.hc.gone);
    v["hc_skipped"] = serde_json::json!(matches!(look, HcLook::Skip));
    // the terminal banto's watcher: {"state": "running" | "in-turn" | "not-applicable"} or {"state": "down", "why": ...}
    v["banto_watcher"] = serde_json::to_value(g.watcher)?;
    // the number of open backlog items
    v["backlog"] = g.backlog.json();
    v["stray_workers"] = serde_json::to_value(&g.hc.strays)?;
    // the alarms ([] when there are none)
    v["alarms"] = serde_json::to_value(&g.alarms)?;
    // the VERIFY slot queue, in order
    v["verify_queue"] = crate::slotq::status_json(&l.root)?;
    // gate waits, oldest first
    v["gate_waits"] = serde_json::to_value(&g.gate_waits)?;
    laps.lap("slots");
    // Nothing reads declares.exclusive any more; the key stays []. Drop it at the next JSON version bump.
    v["exclusive"] = serde_json::json!([]);
    // ms per section; a rough guide that does not include writing the output
    v["timing_ms"] = laps.total();
    Ok((v, g.hc))
}

pub(super) fn cmd_status(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} status [--brief] [--json [--follow] [--all [--done-since <ms>]] [--with-body]] [--no-hc]"
    );
    let a = Args::parse(
        rest,
        &["done-since"],
        &[
            "brief",
            "json",
            "all",
            "no-hc",
            "with-body",
            names::FOLLOW_FLAG,
        ],
        &usage,
    )?;
    no_args(&a.pos, &usage)?;
    if a.has("all") && !a.has("json") {
        return Err(Fail::usage("--all goes with --json", usage));
    }
    if a.has("with-body") && !a.has("json") {
        return Err(Fail::usage("--with-body goes with --json", usage));
    }
    let follow = a.has(names::FOLLOW_FLAG);
    if follow && !a.has("json") {
        return Err(Fail::usage("--follow goes with --json", usage));
    }
    let done_since = match a.val("done-since") {
        None => None,
        Some(_) if !a.has("json") || !a.has("all") => {
            return Err(Fail::usage("--done-since goes with --json --all", usage));
        }
        Some(x) => Some(x.parse::<i64>().ok().filter(|n| *n >= 0).ok_or_else(|| {
            Fail::usage(
                format!("--done-since is not epoch ms (an integer of 0 or more): {x}"),
                format!("{BIN} status --json --all --done-since <epoch ms> (e.g. 1763305200000)"),
            )
        })?),
    };
    let look = if a.has("no-hc") {
        HcLook::Skip
    } else {
        HcLook::Ask
    };
    let mut laps = Laps::start();
    let (mut l, ctx) = open_ctx(env)?;
    laps.lap("open");
    let q = StatusQuery {
        json: a.has("json").then(|| crate::jsonout::StatusOpts {
            all: a.has("all"),
            with_body: a.has("with-body"),
            done_since,
        }),
        only: match &ctx.role {
            Some(Role::Banto) | None => None,
            Some(_) => ctx.job.clone(),
        },
        ui: ctx.role == Some(Role::Ui),
    };
    if follow {
        return crate::follow::run(&mut l, env, look, q.only.as_deref(), |l, look| {
            let mut laps = Laps::start();
            laps.lap("open");
            status_json(l, env, &q, look, laps)
        });
    }
    if q.json.is_some() {
        let (v, _) = status_json(&mut l, env, &q, look, laps)?;
        println!("{}", serde_json::to_string(&v)?);
        return Ok(());
    }
    let g = gather(&mut l, env, &q, look, &mut laps)?;
    let root = l.root.clone();
    print!("{}", report::render_status(&g.summary, a.has("brief")));
    // a registration problem (banto_watch) has its own line and fix
    if let crate::hook::WatcherState::Down(why) = g.watcher
        && g.summary.banto_watch.is_none()
    {
        println!("{}", why.line());
    }
    println!(
        "{}",
        crate::slot::usage_line(&root, crate::slot::slots_of(env))?
    );
    for line in crate::slotq::status_lines(&root)? {
        println!("{line}");
    }
    for w in &g.gate_waits {
        println!("{}", w.line());
    }
    if let Some(line) = g.backlog.line() {
        println!("{line}");
    }
    if let Some(p) = &g.paused {
        println!(
            "{}. {BIN} start is refused (lift it with {BIN} resume)",
            p.label(timefmt::now_ms())
        );
    }
    if let Some(line) = &g.asking {
        println!("{line}");
    }
    if let Some(st) = g.hc.strays.as_ref().filter(|v| !v.is_empty()) {
        println!(
            "Stray workers: {} (terminal still live after the job closed. Cleanup: {BIN} cleanup --stray)",
            st.len()
        );
        for x in st {
            println!(
                "  {}: job {} ({}), task {}, {}",
                x.term,
                x.job,
                x.state.label(),
                x.task,
                x.role
            );
        }
    }
    for line in crate::alarm::lines(&g.alarms) {
        println!("{line}");
    }
    println!("{}{BIN} show <job> for details of one", names::NEXT_MARK);
    Ok(())
}

pub(super) fn cmd_banto(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} banto register [--{}] | {BIN} banto start [--sdk [--{}]] | {BIN} banto {} --file <path> | {BIN} banto {}",
        names::TAKE_OVER_FLAG,
        names::TAKE_OVER_FLAG,
        names::HANDOFF_CMD,
        names::BANTO_HOME_CMD
    );
    let take_over = match rest {
        [s, more @ ..] if s == "register" => {
            let a = Args::parse(more, &[], &[names::TAKE_OVER_FLAG], &usage)?;
            if !a.pos.is_empty() {
                return Err(Fail::usage(
                    "banto register takes no positional arguments",
                    usage,
                ));
            }
            a.has(names::TAKE_OVER_FLAG)
        }
        [s, more @ ..] if s == "start" => return crate::sdk::cmd_banto_start(more, env),
        [s, more @ ..] if s == names::HANDOFF_CMD => {
            return crate::handoff::cmd_handoff(more, env);
        }
        // `banto home` does not come here: cli::main runs it before it opens anything
        _ => {
            return Err(Fail::usage(
                format!(
                    "after banto: register, start [--sdk], handoff --file <path> or {}",
                    names::BANTO_HOME_CMD
                ),
                usage,
            ));
        }
    };
    if env.banto("ROLE").is_some() {
        return Err(Fail::context(
            format!(
                "a terminal with {} (lead or worker) cannot register as the banto",
                names::env_var("ROLE")
            ),
            "run it from the banto's terminal",
        ));
    }
    let hc = env.get(HC_TERMINAL_VAR);
    let sdk_surface = env.banto(names::SURFACE) == Some(crate::limits::SURFACE_SDK);
    let mut l = open(env)?;
    // register even when free space is short, or the banto could not set up its watcher again after the agent restarts. It
    // writes only a few lines of terms and meta; the backup is skipped when space is short
    l.space_guard = false;
    let env_sid = crate::agent::session_id(crate::agent::BANTO, env);
    let pid = crate::agent::caller_pid(crate::agent::running(env), env);
    // an SDK banto registers under the terminal name of its conversation: agent's HC_TERMINAL_ID is the hc address, and
    // delivery cannot find the conversation by the address. A conversation already registered is not overwritten
    let (term, prev) = l.write(|tx| {
        let conv = crate::sdk::banto_conv_for(tx, env_sid, hc, sdk_surface)?;
        let Some(term) = conv
            .as_ref()
            .map(|c| c.term.clone())
            .or(hc.map(str::to_string))
        else {
            return Err(Fail::context(
                format!("no {HC_TERMINAL_VAR}"),
                "run it from the banto's hc terminal",
            ));
        };
        let sid = conv.as_ref().map(|c| c.session_id.as_str()).or(env_sid);
        if let Some(c) = &conv
            && context::banto_term(tx)?.as_deref() == Some(c.term.as_str())
            && context::banto_session(tx)?.as_deref() == Some(c.session_id.as_str())
        {
            return Ok((term, None::<Option<String>>));
        }
        if !take_over {
            context::refuse_live_other_banto(tx, pid, sid)?;
        }
        let prev = context::register_banto(tx, &term, sid, pid, take_over)?;
        Ok((term, Some(prev)))
    })?;
    let Some(prev) = prev else {
        println!(
            "Already registered: terminal {term} (the SDK banto conversation; no need to run it again. Check with {BIN} whoami)"
        );
        return Ok(());
    };
    let sid = env_sid;
    let (n, _) = l.read(|tx| message::unanswered(tx, None))?;
    println!("Registered as the banto: terminal {term}. Unanswered: {n}");
    if sid.is_none() || pid.is_none() {
        println!(
            "Note: no {} or agent pid, so the watcher ({BIN} hook watch) does not run. Run it again from the agent's Bash",
            crate::agent::profile(crate::agent::BANTO)
                .session_id_var
                .unwrap_or_default()
        );
    }
    if let Some(p) = prev {
        println!("Unregistered the previous banto terminal {p}");
    }
    // a terminal banto's agent started by hand (not by banto start) lacks the agent's variables
    if !sdk_surface && let Some(w) = crate::agent::terminal_banto_warning(crate::agent::BANTO, env)
    {
        println!("{w}");
    }
    // a terminal banto's agent is started by the user: say when it is not in the banto home (the register runs in the
    // agent's Bash, whose cwd is the agent's)
    if !sdk_surface
        && let Ok(here) = std::env::current_dir()
        && let Some(w) = crate::handoff::home::cwd_warning(&l.root, &here)
    {
        println!("{w}");
    }
    println!("{}{BIN} inbox", names::NEXT_MARK);
    Ok(())
}
