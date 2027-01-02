//! `inbox`, `done` and `withdraw`, and the lock of the banto's inbox.

use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::askall::Asks;
use crate::config::Config;
use crate::context::Role;
use crate::ctx::{Args, full_only, open_ctx};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::hint;
use crate::message::{self, QuestionWhy};
use crate::messageview::worker_inbox;
use crate::names::{self, BIN};
use crate::timefmt;

/// How long to wait for the lock of the banto's inbox (tests shorten it with `BANTO_INBOX_LOCK_MS`).
const INBOX_LOCK_WAIT: Duration = Duration::from_secs(10);

pub(super) fn parse_id(s: &str) -> Res<i64> {
    s.parse::<i64>().ok().filter(|i| *i > 0).ok_or_else(|| {
        Fail::usage(
            format!("the message id is not a number: {s}"),
            format!("{BIN} done <message-id>… (the id is the number at the left of {BIN} inbox)"),
        )
    })
}

/// The lock of the banto's inbox (`locks/inbox`).
fn lock_inbox(root: &Path, wait: Duration) -> Res<File> {
    let dir = root.join(names::LOCKS_DIR);
    fs::create_dir_all(&dir)?;
    let f = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("inbox"))?;
    let start = Instant::now();
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(std::fs::TryLockError::WouldBlock) => {
                if start.elapsed() > wait {
                    return Err(Fail::new(
                        Code::Lock,
                        "cannot lock the banto's inbox (another inbox is running)",
                        format!("wait for the other {BIN} inbox to finish, then run it again"),
                    ));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

/// What the banto does with a question that has a reason (None for any other message).
fn why_line(conn: &rusqlite::Connection, m: &message::MessageRow) -> Res<Option<String>> {
    if m.kind != message::MessageKind::Question {
        return Ok(None);
    }
    Ok(QuestionWhy::of(conn, m.id)?.map(|why| {
        let to = match why {
            QuestionWhy::Hand => "ask the user: only the user can do this work",
            QuestionWhy::Start => "ask the user: the request can be read in more than one way",
            QuestionWhy::Banto => "settle it yourself; do not bring it to the user (an approval that it asks for is still the user's)",
        };
        format!("Why {}: {to}", why.as_str())
    }))
}

pub(super) fn cmd_inbox(rest: &[String], env: &Env) -> Res<()> {
    let full = full_only(rest, &format!("{BIN} inbox [--full]"))?;
    let (mut l, ctx) = open_ctx(env)?;
    let role = ctx.require_writer()?.clone();
    if role != Role::Banto {
        let (body, next) = worker_inbox(&mut l, &ctx, full)?;
        print!("{body}");
        println!("{next}");
        return Ok(());
    }
    let _lock = if role == Role::Banto {
        let wait = env
            .banto("INBOX_LOCK_MS")
            .and_then(|v| v.parse().ok())
            .map_or(INBOX_LOCK_WAIT, Duration::from_millis);
        Some(lock_inbox(&l.root, wait)?)
    } else {
        None
    };
    // the banto also marks answered questions in the ledger as seen (seen_at) in the same write
    let banto = role == Role::Banto;
    let (res, asks) = match l.write(|tx| {
        let r = message::inbox_claim(tx, &ctx)?;
        let a = if banto {
            crate::ask::answered_open(tx, true)?
        } else {
            Vec::new()
        };
        Ok((r, a))
    }) {
        Ok(r) => r,
        Err(f) if f.code == Code::Full => l.read(|tx| {
            let r = message::inbox_peek(tx, &ctx)?;
            let a = if banto {
                crate::ask::answered_open(tx, false)?
            } else {
                Vec::new()
            };
            Ok((r, a))
        })?,
        Err(f) => return Err(f),
    };
    for line in l.read(|tx| crate::ask::inbox_lines(tx, &asks))? {
        println!("{line}");
    }
    // under an info or final to the banto, the lines it can use for its note to the user
    let home = env.home().ok();
    let hints = l.read(|tx| {
        res.shown
            .iter()
            .map(|s| {
                if s.bundled {
                    Ok(None)
                } else {
                    hint::user_hint(tx, home.as_deref(), &s.message)
                }
            })
            .collect::<Res<Vec<_>>>()
    })?;
    // a delegation line on the messages whose decisions would pass now with --via delegated
    let offers: Vec<Option<String>> = if role == Role::Banto {
        let cfg = Config::load(env);
        let today = crate::delegate::today();
        res.shown
            .iter()
            .map(|s| {
                (!s.bundled)
                    .then(|| crate::delegate::offer_line(&mut l, env, &cfg, &s.message, &today))
                    .flatten()
            })
            .collect()
    } else {
        vec![None; res.shown.len()]
    };
    // under a question with a reason (post question --why), who settles it
    let whys: Vec<Option<String>> = l.read(|tx| {
        res.shown
            .iter()
            .map(|s| why_line(tx, &s.message))
            .collect::<Res<Vec<_>>>()
    })?;
    for (((s, h), o), w) in res.shown.iter().zip(&hints).zip(&offers).zip(&whys) {
        if s.bundled {
            continue;
        }
        print!("{}", s.text);
        if let Some(w) = w {
            println!("{w}");
        }
        if let Some(h) = h {
            println!("{h}");
        }
        if let Some(o) = o {
            println!("{o}");
        }
    }
    // bundled infos (the ones that do not wake) are one line each, not the whole text, including earlier ones that are not
    // done
    if role == Role::Banto {
        let open = if res.read_unrecorded {
            res.shown
                .iter()
                .filter(|s| s.bundled)
                .map(|s| s.message.clone())
                .collect()
        } else {
            l.read(|tx| message::bundled_open(tx))?
        };
        if !open.is_empty() {
            println!("Bundled info: {} (full text: {BIN} show <ID>):", open.len());
            for m in &open {
                println!("{}", message::bundle_line(m));
            }
            println!(
                "after one summary note to the user, run {BIN} done --digest (marks these {} done)",
                open.len()
            );
        }
    }
    for t in &res.transitions {
        println!("{t}");
    }
    if res.read_unrecorded {
        println!(
            "read not recorded (cannot write the ledger; the next {BIN} inbox shows it again)"
        );
    }
    let shown = res.shown.len();
    if res.deferred > 0 {
        println!(
            "Showed {shown} unread ({} left for the next {BIN} inbox)",
            res.deferred
        );
    } else if full {
        println!("Showed {shown} unread (0 left)");
    }
    if role == Role::Banto {
        // unseen candidates that came from a final
        if let Some(line) = l.read(|tx| crate::backlog::unseen_line(tx))? {
            println!("{line}");
        }
        let (n, oldest) = l.read(|tx| message::unanswered(tx, None))?;
        if n > 0 {
            let m = oldest
                .map(|o| o.label(timefmt::now_ms()))
                .unwrap_or_else(|| "0 min".into());
            println!("Unanswered: {n} (oldest {m}. {BIN} post answer <ID> or {BIN} done <ID>)");
        }
    }
    if role == Role::Banto {
        // the banto sorts questions and finals by whether they hit the always-ask list (no hook reaches it, so inbox prints it).
        // Without such messages the whole list is not needed: one line of guidance (a broken config always warns)
        let cfg = Config::load(env);
        let judge = res.shown.iter().any(|s| s.message.kind.needs_answer());
        if judge {
            let asks = l.read(|tx| Asks::read(tx, &cfg, None))?;
            print!(
                "{}",
                cfg.ask_block_for(&asks, Some(Role::Banto.kind().as_str()))
            );
            // the list is that of every job: name the jobs that are asked about everything
            if let Some(line) = l.read(|tx| crate::askall::notice(tx))? {
                println!("{line}");
            }
            let sdk = l.read(|tx| crate::ask::banto_is_sdk(tx))?;
            println!("{}", cfg.ask_style_line(env, sdk));
        } else {
            print!("{}", cfg.broken_warning());
            if full {
                println!("Always-ask: {BIN} help {}", names::HELP_ASK_RULES);
            }
        }
        // once when there are messages: the line about the user language (no hook reaches the banto, so inbox prints it)
        if shown > 0 {
            print!("{}", cfg.user_lang_warning(env));
            println!("{}", cfg.user_lang_rule(env));
        }
    } else if role == Role::Lead && shown > 0 {
        // the lead writes questions, finals and infos right after it reads messages, and a version installed after its start
        // gets no SessionStart, so the line is printed here too
        println!("{}", Config::load(env).user_lang_rule(env));
    }
    let next = if res.deferred > 0 {
        format!("read the rest with {BIN} inbox")
    } else if role == Role::Banto && shown > 0 {
        // a declare info (message::is_declare) cannot be done before its answer, except one of a held job
        let (mut declare, mut declare_held) = (false, false);
        for s in &res.shown {
            let m = &s.message;
            if !l.read(|tx| message::is_declare(tx, m.id, m.kind, &m.body))? {
                continue;
            }
            if l.read(|tx| message::job_held(tx, &m.job))? {
                declare_held = true;
            } else {
                declare = true;
            }
        }
        let mut next = format!(
            "{BIN} post answer <ID> for a question or final (a final also needs --wait-ok or --no-wait), {BIN} done <ID> for an info"
        );
        if declare {
            next.push_str(&format!(
                " (a declaration info: answer {}, or {}, with {BIN} post answer <ID>, then done)",
                names::DECLARE_ANSWERS[0],
                names::DECLARE_ANSWERS[1]
            ));
        }
        if declare_held {
            next.push_str(&format!(
                " (a declaration info of a held job can be closed with {BIN} done <ID>; no answer needed)"
            ));
        }
        next
    } else if !asks.is_empty() {
        format!(
            "run {BIN} post answer <message-id> as the answered question says (the banto gives approval with --approve)"
        )
    } else if shown > 0 {
        "go on as the message says".to_string()
    } else {
        "nothing to do".to_string()
    };
    // at the end, the same line as bnt-stats --brief (not again when it is the same as the one the last inbox printed)
    if role == Role::Banto
        && let Some(line) = crate::stats::inbox_brief_line(&mut l)?
    {
        println!("{line}");
    }
    println!("{}{next}", names::NEXT_MARK);
    Ok(())
}

pub(super) fn cmd_done(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} done <message-id>… (the id at the left of {BIN} inbox) | {BIN} done --digest (banto; all info bundled in inbox)"
    );
    if rest.iter().any(|x| x == "--digest") {
        if rest.len() != 1 {
            return Err(Fail::usage("do not mix --digest with message ids", usage));
        }
        let (mut l, ctx) = open_ctx(env)?;
        let ids = l.write(|tx| message::done_bundled(tx, &ctx))?;
        let list: Vec<String> = ids.iter().map(i64::to_string).collect();
        if list.is_empty() {
            println!("done: 0 (no bundled info)");
        } else {
            println!("done: {} (info {})", ids.len(), list.join(", "));
        }
        println!("{}nothing to do", names::NEXT_MARK);
        return Ok(());
    }
    if rest.is_empty() {
        return Err(Fail::usage("no message id", usage));
    }
    let ids = rest.iter().map(|s| parse_id(s)).collect::<Res<Vec<_>>>()?;
    let (mut l, ctx) = open_ctx(env)?;
    let lines = l.write(|tx| message::done(tx, &ctx, &ids))?;
    println!("done: {}", lines.len());
    for line in lines {
        println!("{line}");
    }
    println!("{}nothing to do", names::NEXT_MARK);
    Ok(())
}

/// The arguments of `bnt withdraw`, parsed once.
struct WithdrawArgs {
    /// the message
    id: i64,
    /// `--reason`, trimmed (None when missing or blank)
    reason: Option<String>,
}

impl WithdrawArgs {
    fn parse(rest: &[String]) -> Res<WithdrawArgs> {
        let usage = format!("{BIN} withdraw <message-id> [--reason R]");
        let a = Args::parse(rest, &["reason"], &[], &usage)?;
        let [id] = a.pos.as_slice() else {
            return Err(Fail::usage("pass one message id", usage));
        };
        Ok(WithdrawArgs {
            id: parse_id(id)?,
            reason: a
                .val("reason")
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(str::to_string),
        })
    }
}

pub(super) fn cmd_withdraw(rest: &[String], env: &Env) -> Res<()> {
    let WithdrawArgs { id, reason } = WithdrawArgs::parse(rest)?;
    let (mut l, ctx) = open_ctx(env)?;
    match l.write(|tx| message::withdraw(tx, &ctx, id, reason.as_deref()))? {
        message::Withdrawn::Done(m, t) => {
            println!(
                "{id}: withdrawn ({} {}→{}, job {})",
                m.kind, m.sender, m.recipient, m.job
            );
            if t.is_some() {
                println!(
                    "Withdrew the final: awaiting final → active (post a new final, or {BIN} finish)"
                );
            }
        }
        message::Withdrawn::Already => println!("{id}: already withdrawn (nothing done)"),
    }
    // a withdrawn merge approval turns off the auto-merge that rests on it
    if let Some(m) = l.read(|tx| message::get_message(tx, id))?
        && let Some((n, off)) = crate::flow::off_after_withdraw(&mut l, env, &m)?
    {
        let why = "its merge approval is withdrawn";
        println!("{}", crate::ground::off_line(n, &off, why));
    }
    println!("{}nothing to do", names::NEXT_MARK);
    Ok(())
}
