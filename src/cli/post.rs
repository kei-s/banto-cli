//! `post`, `post answer` and the checks before a final.

use std::path::Path;

use crate::askall::Asks;
use crate::config::Config;
use crate::context::Role;
use crate::ctx::{Args, no_args, open_ctx, read_body};
use crate::decisions::Decision;
use crate::deliver::{self, Delivery};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::external::{append_external, load_external_file};
use crate::flow;
use crate::ledger::Ledger;
use crate::mergeask;
use crate::message::{self, MessageKind, Posted, QuestionWhy};
use crate::messageview::print_post;
use crate::names::{self, BIN};
use crate::records;

use super::inbox::parse_id;

/// The kind of `bnt post`, read once from its first argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PostKind {
    Question,
    Info,
    Final,
    Answer,
    Request,
    Stop,
    Rework,
}

impl PostKind {
    const ALL: [PostKind; 7] = [
        PostKind::Question,
        PostKind::Info,
        PostKind::Final,
        PostKind::Answer,
        PostKind::Request,
        PostKind::Stop,
        PostKind::Rework,
    ];

    fn parse(word: &str) -> Option<PostKind> {
        PostKind::ALL.into_iter().find(|k| k.as_str() == word)
    }

    /// The message kind it posts.
    fn kind(self) -> MessageKind {
        match self {
            PostKind::Question => MessageKind::Question,
            PostKind::Info => MessageKind::Info,
            PostKind::Final => MessageKind::Final,
            PostKind::Answer => MessageKind::Answer,
            PostKind::Request => MessageKind::Request,
            PostKind::Stop => MessageKind::Stop,
            PostKind::Rework => MessageKind::Rework,
        }
    }

    fn as_str(self) -> &'static str {
        self.kind().as_str()
    }
}

pub(super) fn cmd_post(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} post question [--why {why}] | final | info [--wake] [--declare|--decided [--defer]] | answer <ID> [--choice 1=2] [--approve {ap}[,…] [--via text --said '<words>'|delegated]] [--wait-ok|--no-wait (required for a final)] [--json] | request <job> [--wait-ok] [--external-file <path>] | stop <job> (body on stdin. --external-file: text the user pasted, wrapped as external text and appended after the body)",
        why = why_words(),
        ap = message::APPROVE_USAGE
    );
    let Some((word, rest)) = rest.split_first() else {
        return Err(Fail::usage("no post kind", usage));
    };
    let Some(kind) = PostKind::parse(word) else {
        return Err(Fail::usage(format!("unknown post kind: {word}"), usage));
    };
    let json = rest.iter().any(|x| x == "--json");
    if json && kind != PostKind::Answer {
        return Err(Fail::usage(
            format!("--json is only for post answer (not for post {word})"),
            format!("run it without --json (only {BIN} post answer <ID> … --json returns JSON)"),
        ));
    }
    let (mut l, r) = match kind {
        PostKind::Rework => return crate::workercmd::cmd_post_rework(rest, env),
        PostKind::Answer => return cmd_post_answer(rest, env, &usage, json),
        PostKind::Question | PostKind::Info | PostKind::Final => {
            post_from_lead(kind, rest, env, &usage)?
        }
        PostKind::Request | PostKind::Stop => post_from_banto(kind, rest, env, &usage)?,
    };
    // the post is recorded; a failed delivery record is reported as deferred
    let d = deliver::deliver_posted(&mut l, env, r.posted.id()).unwrap_or_else(|f| {
        Delivery::Deferred(format!("failed to record the delivery: {}", f.msg))
    });
    print_post(&r, &d);
    match d.as_fail(&r.job, &r.recipient) {
        Some(f) => Err(f),
        None => Ok(()),
    }
}

/// Refuses every option given to `post <kind>` that is not in `allowed`.
fn only(a: &Args, kind: PostKind, allowed: &[&str], usage: &str) -> Res<()> {
    match a.flags.keys().find(|f| !allowed.contains(&f.as_str())) {
        Some(f) => Err(Fail::usage(
            format!("post {} does not take --{f}", kind.as_str()),
            usage,
        )),
        None => Ok(()),
    }
}

/// `hand|start|banto`.
fn why_words() -> String {
    QuestionWhy::ALL.map(QuestionWhy::as_str).join("|")
}

/// `post question|info|final`: the lead posts to the banto.
fn post_from_lead(
    kind: PostKind,
    rest: &[String],
    env: &Env,
    usage: &str,
) -> Res<(Ledger, message::PostResult)> {
    let a = Args::parse(
        rest,
        &["choice", "approve", "why", names::EXTERNAL_FILE_FLAG],
        &["wait-ok", "wake", "declare", "decided", "defer"],
        usage,
    )?;
    let k = kind.as_str();
    if kind == PostKind::Info {
        only(&a, kind, &["wake", "declare", "decided", "defer"], usage)?;
        if a.has("defer") && !a.has("decided") {
            return Err(Fail::usage("--defer goes with --decided", usage));
        }
        if a.has("declare") && a.has("decided") {
            return Err(Fail::usage(
                "--declare and --decided cannot be used together",
                usage,
            ));
        }
    } else if kind == PostKind::Question {
        only(&a, kind, &["why"], usage)?;
    } else {
        only(&a, kind, &[], usage)?;
    }
    let why = a.val("why").map(parse_why).transpose()?;
    no_args(&a.pos, usage)?;
    let (mut l, ctx) = open_ctx(env)?;
    ctx.require_role(
        &[crate::context::RoleKind::Lead],
        &format!("{BIN} post {k}"),
    )?;
    let body = read_body()?;
    let job = ctx.job_name()?.to_string();
    let reason = if matches!(kind, PostKind::Final | PostKind::Question) {
        check_decisions(&mut l, env, &job, kind, &body, why)?
    } else {
        Reason::NotAsked
    };
    // the next candidates section, the reach check and the lines of the readers (final only)
    let (cands, mut notes) = if kind == PostKind::Final {
        final_precheck(&mut l, env, &job, &body)?
    } else {
        (Vec::new(), Vec::new())
    };
    // wrap the lines of the body that copy outside text that bnt printed (the checks above read the writer's own text)
    let (body, wrapped) = crate::external::rewrap_for(&l.root, &job, &body);
    let wake = a.has("wake");
    let (declare, decided, defer) = (a.has("declare"), a.has("decided"), a.has("defer"));
    // a body or title with no text in the user language only warns (it is not refused)
    let lang = crate::config::Config::load(env).user_lang(env).lang;
    let slip = crate::langcheck::likely_wrong_lang(&lang, &body)
        || crate::langcheck::title_wrong_lang(&lang, &body);
    // a link the user cannot open (a relative path or URL) only warns too
    let relative = crate::langcheck::relative_links(&body);
    // the integration head a question or final is about (git runs outside the ledger transaction)
    let head = match kind.kind() {
        MessageKind::Question | MessageKind::Final => l
            .read(|tx| records::get_job_full(tx, &job))?
            .as_ref()
            .and_then(crate::flow::integration_head),
        _ => None,
    };
    let r = l.write(|tx| {
        let out = lead_post_tx(tx, &job, kind.kind(), &body, head.as_deref(), &cands, wake)?;
        if slip && matches!(out.0.posted, Posted::New(_)) {
            message::event(
                tx,
                Some(&out.0.job),
                &Role::Lead.addr(),
                "note",
                &serde_json::json!({"op": names::OP_LANG_SLIP, "message": out.0.posted.id(), "kind": k, "lang": lang}),
            )?;
        }
        // the declare and decided marks go to events, not to the first line of the body
        let (id, by) = (out.0.posted.id(), Role::Lead.addr());
        if declare {
            message::put_mark(tx, &out.0.job, &by, id, message::Mark::Declare)?;
        }
        if decided {
            message::put_mark(tx, &out.0.job, &by, id, message::Mark::Decided { defer })?;
        }
        if let Some(why) = why {
            if reason == Reason::Why
                && why == QuestionWhy::Start
                && matches!(out.0.posted, Posted::New(_))
            {
                start_question(tx, &out.0.job, id)?;
            }
            message::put_mark(tx, &out.0.job, &by, id, message::Mark::Why(why))?;
        }
        Ok(out)
    })?;
    let (mut r, added) = r;
    if slip {
        eprintln!("{}", crate::langcheck::warning_line(kind.kind(), &lang));
    }
    if !relative.is_empty() {
        eprintln!(
            "{}",
            crate::langcheck::relative_link_warning(kind.kind(), &relative)
        );
    }
    if !added.is_empty() {
        notes.push(crate::backlog::added_line(&added));
    }
    r.notes
        .splice(0..0, wrapped.iter().map(crate::external::Rewrapped::note));
    r.notes.extend(notes);
    Ok((l, r))
}

/// `post request|stop`: the banto posts to a lead.
fn post_from_banto(
    kind: PostKind,
    rest: &[String],
    env: &Env,
    usage: &str,
) -> Res<(Ledger, message::PostResult)> {
    let a = Args::parse(
        rest,
        &["choice", "approve", names::EXTERNAL_FILE_FLAG],
        &["wait-ok", "wake", "declare", "decided", "defer"],
        usage,
    )?;
    let k = kind.as_str();
    if kind == PostKind::Request {
        only(&a, kind, &["wait-ok", names::EXTERNAL_FILE_FLAG], usage)?;
    } else {
        only(&a, kind, &[], usage)?;
    }
    let [target] = a.pos.as_slice() else {
        return Err(Fail::usage(format!("{k} takes one job"), usage));
    };
    // read and wrap the pasted text before the ledger is opened (nothing is written if it cannot be read)
    let external = a
        .val(names::EXTERNAL_FILE_FLAG)
        .map(load_external_file)
        .transpose()?;
    let (mut l, ctx) = open_ctx(env)?;
    ctx.require_role(
        &[crate::context::RoleKind::Banto],
        &format!("{BIN} post {k}"),
    )?;
    let body = append_external(&read_body()?, external.as_deref());
    let r = l.write(|tx| {
        message::post_to_lead(tx, &ctx, kind.kind(), target, &body, a.has("wait-ok"))
    })?;
    crate::external::record_wraps(&l.root, &r.job, &body);
    Ok((l, r))
}

/// The checks before `bnt post final` posts: the next candidates section (a format error is exit 2), and the
/// reach of features (a feature added that the current config does not reach needs a decision). The readers of the JSON
/// version are only shown: they hold the merge, not the final. The last two only while the job is active. git runs outside the ledger transaction. Posting again (awaiting_final) and
/// states that cannot post are left to `message::post_as_lead` in [`lead_post_tx`]. Returns the candidates and the lines
/// to print.
fn final_precheck(
    l: &mut Ledger,
    env: &Env,
    job: &str,
    body: &str,
) -> Res<(Vec<crate::backlog::Cand>, Vec<String>)> {
    let cands = crate::backlog::parse_cands(body).map_err(|m| {
        Fail::usage(
            format!("next candidates format error: {m}"),
            crate::backlog::cands_fix(),
        )
    })?;
    crate::records::mcp_cli_final(l, job, body, "post final")?;
    let mut notes = Vec::new();
    if let Some(rq) = l.read(|tx| records::get_job_full(tx, job))?
        && rq.state == crate::records::JobState::Active
    {
        let cfg = crate::config::Config::load(env);
        let o = crate::readers::check_job(env, &cfg, &rq);
        notes = crate::readers::final_lines(&o);
        let o = crate::reachfinal::check_job(env, &cfg, &rq);
        notes.extend(crate::reachfinal::gate_final(&o, body)?);
    }
    Ok((cands, notes))
}

/// Reads `--why`.
fn parse_why(word: &str) -> Res<QuestionWhy> {
    QuestionWhy::parse(word).ok_or_else(|| {
        let list: Vec<String> = QuestionWhy::ALL
            .iter()
            .map(|w| format!("{} ({})", w.as_str(), w.what()))
            .collect();
        Fail::usage(
            format!("unknown --why: {word}"),
            format!("one of: {}", list.join("; ")),
        )
    })
}

/// What lets a question or final through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    /// other-decisions is asked about, a decision asks for an approval that is needed, or `message::post_as_lead` refuses
    /// the post (or answers with the one that waits)
    NotAsked,
    /// only the word of `--why`
    Why,
}

/// The checks of the decisions of a question or final. It refuses one that needs nobody while other-decisions is not
/// asked (exit 5): no decision asks for an approval that is needed now, and a question has no `--why`. And it refuses
/// (exit 2) one that asks for the merge approval and does not name each exception that the change hits
/// ([`mergeask::MergeAsk::check_named`]). git runs outside the ledger transaction, and only for a body that asks for the
/// merge. A format error and a state that cannot post are left to `message::post_as_lead`.
fn check_decisions(
    l: &mut Ledger,
    env: &Env,
    job: &str,
    kind: PostKind,
    body: &str,
    why: Option<QuestionWhy>,
) -> Res<Reason> {
    let Ok(decisions) = crate::decisions::parse(body, false) else {
        return Ok(Reason::NotAsked);
    };
    let Some(r) = l.read(|tx| records::get_job_full(tx, job))? else {
        return Ok(Reason::NotAsked);
    };
    // a final posted again answers with the one that waits
    if r.state.is_closed()
        || (kind == PostKind::Final && r.state != crate::records::JobState::Active)
    {
        return Ok(Reason::NotAsked);
    }
    let cfg = Config::load(env);
    let merge = if decisions.iter().any(mergeask::asks_merge) {
        let ask = mergeask::look(l, env, &cfg, &r)?;
        ask.check_named(&decisions, &format!("{BIN} post {}", kind.as_str()))?;
        ask.needed()
    } else {
        false
    };
    let asks = l.read(|tx| Asks::read(tx, &cfg, Some(job)))?;
    if merge || asks.has(flow::ASK_OTHER) || asks_needed(&decisions, &asks) {
        return Ok(Reason::NotAsked);
    }
    if why.is_some() {
        return Ok(Reason::Why);
    }
    let what = format!(
        "no decision here asks for an approval that is needed now, and {} is set to not ask. The {} was not posted",
        flow::ASK_OTHER,
        kind.as_str()
    );
    let fix = if kind == PostKind::Final {
        format!(
            "close the job with the result in the body: cat notice.md | {BIN} finish done --result success ({BIN} next when work is left)"
        )
    } else {
        let whys: Vec<String> = QuestionWhy::ALL
            .iter()
            .map(|w| format!("{} ({})", w.as_str(), w.what()))
            .collect();
        format!(
            "go on with the recommendation and report it with {BIN} post info --decided. Only when somebody else must settle it, {BIN} post question --why <word>: {}",
            whys.join("; ")
        )
    };
    Err(Fail::new(Code::Guard, what, fix))
}

/// Whether a decision asks for an approval that is needed whatever the change is (the merge that hits an exception is the
/// caller's): an item of the always-ask list, or install.
fn asks_needed(decisions: &[Decision], asks: &Asks) -> bool {
    let needed: Vec<&str> = message::APPROVALS
        .iter()
        .copied()
        .filter(
            |k| match message::FLOW_APPROVALS.iter().find(|f| f.name == *k) {
                Some(f) => f.ask.is_none_or(|id| asks.has(id)),
                None => asks.has(k),
            },
        )
        .collect();
    crate::approval::not_asked(decisions, &needed).len() < needed.len()
}

/// Refuses (exit 5) the question `id` just written with `--why start` as its only reason, when a worker of the job
/// started or a question had that reason before. The transaction is undone, so nothing is posted.
fn start_question(tx: &rusqlite::Connection, job: &str, id: i64) -> Res<()> {
    let msg = if records::list_tasks(tx, job)?
        .iter()
        .any(|t| t.worker.is_some())
    {
        "--why start is only for before the first worker of the job. The question was not posted"
    } else if QuestionWhy::Start.used(tx, job, id)? {
        "--why start passes once per job. The question was not posted"
    } else {
        return Ok(());
    };
    Err(Fail::new(
        Code::Guard,
        msg,
        format!(
            "go on with the recommendation and report it with {BIN} post info --decided (the first line: the title; then the choice, the reason and how to undo it)"
        ),
    ))
}

/// Posts a question, info or final as the lead (`message::post_as_lead` checks the decisions format, the state and the
/// unread messages). `wake` marks the banto to be woken; a new final copies its next candidates to the backlog. Also
/// returns the IDs added to the backlog. The caller checks the role (`bnt post` is for the lead only).
fn lead_post_tx(
    tx: &rusqlite::Connection,
    job: &str,
    kind: MessageKind,
    body: &str,
    head: Option<&str>,
    cands: &[crate::backlog::Cand],
    wake: bool,
) -> Res<(message::PostResult, Vec<i64>)> {
    let r = message::post_as_lead(tx, job, kind, body, head)?;
    if wake {
        message::put_mark(
            tx,
            &r.job,
            &Role::Lead.addr(),
            r.posted.id(),
            message::Mark::Wake,
        )?;
    }
    let mut added = Vec::new();
    if matches!(r.posted, Posted::New(_)) && !cands.is_empty() {
        added = crate::backlog::import_cands(tx, &Role::Lead.addr(), &r.job, cands)?;
    }
    Ok((r, added))
}

/// `post answer <ID> … [--json]`. With `--json`, stdout has exactly one JSON (no text for people) and the exit code is
/// the same as without it. The keys are the jsonout head (schema, json, generated_at), posted (whether it was posted;
/// also true when a rerun points to the earlier answer), notified (whether the recipient was woken or will read it),
/// message (the ID of the posted answer, or null) and reason (the words are in [`crate::error::Reason`]).
fn cmd_post_answer(args: &[String], env: &Env, usage: &str, json: bool) -> Res<()> {
    let mut led: Option<Ledger> = None;
    match post_answer_do(args, env, usage, &mut led) {
        Ok((mut r, d, notice)) => {
            let fail = d.as_fail(&r.job, &r.recipient);
            if json {
                let (notified, reason) = d.notified_reason();
                print_answer_json(
                    led.as_mut(),
                    true,
                    notified,
                    Some(r.posted.id()),
                    reason,
                    notice.as_deref(),
                );
            } else {
                // the fixed approval line comes right after "posted" (it is not shortened; the banto writes it to the user as is)
                if let Some(n) = notice {
                    r.notes.insert(0, n);
                }
                print_post(&r, &d);
            }
            fail.map_or(Ok(()), Err)
        }
        Err(f) => {
            if json {
                print_answer_json(led.as_mut(), false, false, None, f.reason().as_str(), None);
            }
            Err(f)
        }
    }
}

/// Prints the one JSON of `post answer --json`. With no ledger open, the head's schema is this version's. `notice` is the
/// fixed approval line ([`crate::apprnotice::approve_notice_line`]; null without `--approve`).
fn print_answer_json(
    led: Option<&mut Ledger>,
    posted: bool,
    notified: bool,
    message_id: Option<i64>,
    reason: &str,
    notice: Option<&str>,
) {
    let head = led.and_then(|l| l.read(|tx| crate::jsonout::head(tx)).ok());
    let mut m = head.unwrap_or_else(crate::jsonout::head_without_ledger);
    m.insert("posted".into(), serde_json::json!(posted));
    m.insert("notified".into(), serde_json::json!(notified));
    m.insert("message".into(), serde_json::json!(message_id));
    m.insert("reason".into(), serde_json::json!(reason));
    m.insert("notice".into(), serde_json::json!(notice));
    println!("{}", serde_json::Value::Object(m));
    crate::jsonout::mark_printed();
}

/// Posts and delivers a post answer. The opened ledger stays in `led` (the JSON head reads it).
fn post_answer_do(
    args: &[String],
    env: &Env,
    usage: &str,
    led: &mut Option<Ledger>,
) -> Res<(message::PostResult, Delivery, Option<String>)> {
    let a = Args::parse(
        args,
        &["choice", "approve", "via", "said"],
        &[names::WAIT_OK_FLAG, names::NO_WAIT_FLAG, "json"],
        usage,
    )?;
    let [id] = a.pos.as_slice() else {
        return Err(Fail::usage("answer takes one message id", usage));
    };
    let id = parse_id(id)?;
    let choice = a.val("choice").map(message::parse_choice).transpose()?;
    let approve = message::parse_approve(a.vals("approve"))?;
    let approve = approve.as_deref();
    let cfg = Config::load(env);
    let ask_fix = cfg.ask_user_fix(env, id);
    let via = message::parse_via(a.val("via"), a.val("said"), approve.is_some(), &ask_fix)?;
    let (l, ctx) = open_ctx(env)?;
    let l = led.insert(l);
    // message::answerer is the one place that checks the role; it is called here first too, to refuse before the body and
    // git are read
    message::answerer(&ctx, approve.is_some(), a.has(names::WAIT_OK_FLAG))?;
    let wait =
        message::WaitChoice::from_flags(a.has(names::WAIT_OK_FLAG), a.has(names::NO_WAIT_FLAG))?;
    // the head of the integration branch for the approval events (git runs outside the ledger transaction)
    let job_full = match approve {
        Some(_) => l.read(|tx| {
            Ok(match message::get_message(tx, id)? {
                Some(m) => records::get_job_full(tx, &m.job)?,
                None => None,
            })
        })?,
        None => None,
    };
    let head = job_full.as_ref().and_then(crate::flow::integration_head);
    // delegation: the config match (1) and the integration diff are done here (post_answer refuses when there is no
    // message)
    let delegate_in = match (approve, &job_full) {
        (Some(kinds), Some(r)) if via == Some(message::VIA_DELEGATED) => {
            let repo = r.repo.as_deref().map(Path::new);
            let ks: Vec<&str> = kinds.split(',').collect();
            let name =
                crate::delegate::matches(&cfg, &r.name, repo, &ks, &crate::delegate::today())
                    .map_err(|e| crate::delegate::no_match_fail(&r.name, kinds, &e, &ask_fix))?;
            let mut input = crate::delegate::gather(&cfg, r, name);
            input.look_for_exceptions(l, env, &cfg, r, &ks)?;
            Some(input)
        }
        _ => None,
    };
    let grant = approve.map(|kinds| message::Grant {
        kinds,
        via,
        said: a.val("said"),
        head: head.as_deref(),
        session: crate::agent::session_id(crate::agent::running(env), env),
        delegate: delegate_in.as_ref(),
        ask_fix: &ask_fix,
    });
    let body = read_body()?;
    let (r, warns, via) = l.write(|tx| {
        message::post_answer(tx, &ctx, id, &body, choice.as_ref(), grant.as_ref(), wait)
    })?;
    for w in &warns {
        eprintln!("{w}");
    }
    let notice = grant.as_ref().zip(via.as_deref()).map(|(g, via)| {
        crate::apprnotice::approve_notice_line(
            &r.job,
            &g.kinds.split(',').collect::<Vec<_>>(),
            &crate::apprnotice::via_label(via, g.delegate.map(|d| d.name.as_str())),
            g.said,
        )
    });
    // the post is recorded; a failed delivery record (the ledger cannot be written, …) is reported as deferred
    let d = deliver::deliver_posted(l, env, r.posted.id()).unwrap_or_else(|f| {
        Delivery::Deferred(format!("failed to record the delivery: {}", f.msg))
    });
    Ok((r, d, notice))
}
