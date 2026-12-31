//! Delivery: the four branches by the recipient's status (idle, working, waiting for permission, gone or missing),
//! the recheck 3 s later, status_mismatch, the 1 s limit of hc get and the fall back to the ledger, and that nothing
//! is sent to the banto. Only the fake hc (sh) is used.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use banto_cli::names;
use common::*;

fn request(s: &Sandbox, body: &str) -> Out {
    run(
        s.with_hc(s.banto().args(["post", "request", JOB])),
        Some(body),
    )
}

/// A post with the recheck wait shortened by `BANTO_RECHECK_MS` (the recheck is the same; only the wait differs from
/// the real 3 s).
fn request_quick_recheck(s: &Sandbox, body: &str) -> Out {
    run(
        s.with_hc(
            s.banto()
                .env(names::env_var("RECHECK_MS"), "1500")
                .args(["post", "request", JOB]),
        ),
        Some(body),
    )
}

fn deliveries(s: &Sandbox, id: i64) -> Vec<(Option<String>, String)> {
    let db = s.db();
    let mut st = db
        .prepare("SELECT peer_status, result FROM deliveries WHERE message=?1 ORDER BY rowid")
        .unwrap();
    st.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn idle_is_sent_with_if_idle_and_recorded() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "idle");
    let o = request(&s, "one more point");
    o.ok();
    assert!(o.stdout.contains("Delivery: delivered"), "{}", o.stdout);
    let id = o.message_id();
    let sent = s.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].0, LEAD_TERM);
    assert!(sent[0].1.contains(&format!("request {id}")), "{sent:?}");
    assert!(sent[0].1.contains("inbox"), "{sent:?}");
    assert!(
        s.hc_calls()
            .iter()
            .any(|c| c.starts_with("send --if idle --json bnt-demox")),
        "{:?}",
        s.hc_calls()
    );
    assert!(
        !s.hc_calls().iter().any(|c| c.contains("--force")),
        "--force is not used"
    );
    assert_eq!(
        deliveries(&s, id),
        vec![(Some("idle".into()), "sent".into())]
    );
    assert_eq!(s.term_status(LEAD_TERM).as_deref(), Some("idle"));
}

/// Another orchestrator on the same hc has a live terminal with the bare short of the job (no bnt label); the request
/// goes to bnt's lead only.
#[test]
fn request_goes_past_another_orchestrators_terminal_of_the_bare_short() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "idle");
    s.set_status("demox", "idle");
    request(&s, "one more point").ok();
    let sent: Vec<String> = s.sent().into_iter().map(|(t, _)| t).collect();
    assert_eq!(sent, vec![LEAD_TERM.to_string()]);
}

#[test]
fn working_is_not_sent_then_rechecked_once_after_3s() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "working");
    let o = request_quick_recheck(&s, "arrives while working");
    o.ok();
    assert!(o.stdout.contains("Delivery: working"), "{}", o.stdout);
    let id = o.message_id();
    assert!(s.sent().is_empty());
    // idle before the recheck (the gap right after the Stop hook ended); the recheck has not run yet (one record)
    assert_eq!(s.delivery_count(id, None), 1);
    s.set_status(LEAD_TERM, "idle");
    assert!(
        s.wait_until(Duration::from_secs(10), || s.delivery_count(id, None) == 2),
        "the recheck 3 s later sends and records"
    );
    assert_eq!(s.sent().len(), 1);
    let d = deliveries(&s, id);
    assert_eq!(d[0], (Some("working".into()), "working".into()));
    assert_eq!(d[1], (Some("idle".into()), "sent".into()));
}

/// The recheck child of a post to a working lead is still waiting when the test ends: the Sandbox's drop stops it, so it
/// does not write into the removed folder later.
#[test]
fn drop_stops_a_recheck_child_still_waiting() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "working");
    request(&s, "arrives while working").ok();
    let log = std::fs::read_to_string(s.dir.join(CHILD_LOG)).unwrap_or_default();
    let pids: Vec<i32> = log.lines().map(|l| l.parse().unwrap()).collect();
    assert_eq!(pids.len(), 1, "one recheck child: {log:?}");
    // SAFETY: signal 0 only checks whether the child's group is there
    let alive = |p: i32| unsafe { libc::kill(-p, 0) } == 0;
    assert!(alive(pids[0]), "the recheck waits 3 s");
    drop(s);
    assert!(!alive(pids[0]), "the drop stopped the recheck child");
}

#[test]
fn working_recheck_does_not_send_if_still_working_or_already_read() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "working");
    let read = request_quick_recheck(&s, "gets read").message_id();
    // a message that was read is not sent by the recheck
    s.db()
        .execute("UPDATE messages SET read_at=1 WHERE id=?1", [read])
        .unwrap();
    let still = request_quick_recheck(&s, "still working").message_id();
    // wait for the recheck to run (its second record); a fixed sleep would check before it under load
    assert!(
        s.wait_until(Duration::from_secs(10), || s.delivery_count(still, None)
            == 2),
        "no record of the recheck"
    );
    assert_eq!(
        deliveries(&s, still),
        vec![
            (Some("working".into()), "working".into()),
            (Some("working".into()), "working".into())
        ]
    );
    assert!(s.sent().is_empty(), "{:?}", s.sent());
    assert_eq!(
        s.delivery_count(read, None),
        1,
        "a read message is not rechecked"
    );
}

#[test]
fn status_mismatch_is_treated_as_working() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "racy");
    let o = request(&s, "crossed");
    o.ok();
    assert!(o.stdout.contains("Delivery: working"), "{}", o.stdout);
    assert!(s.sent().is_empty());
}

#[test]
fn blocked_is_not_sent_and_exit_10() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "blocked");
    let o = request(&s, "arrives while waiting for permission");
    o.fails(10);
    assert!(
        o.stdout.contains("Delivery: waiting for permission"),
        "{}",
        o.stdout
    );
    assert!(o.stderr.contains("hc attach"), "{}", o.stderr);
    let id = o.message_id();
    assert!(s.sent().is_empty());
    assert!(!s.hc_calls().iter().any(|c| c.starts_with("send")));
    // the post itself is done
    let n: i64 = s
        .db()
        .query_row("SELECT count(*) FROM messages WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(
        deliveries(&s, id),
        vec![(Some("blocked".into()), "blocked".into())]
    );
}

#[test]
fn gone_or_missing_terminal_is_exit_6() {
    // hc has no such terminal (not_found)
    let s = Sandbox::seeded();
    s.hc();
    let o = request(&s, "gone recipient");
    o.fails(6);
    assert!(o.stderr.contains("reopen"), "{}", o.stderr);
    assert!(o.stdout.contains("is down"), "{}", o.stdout);
    assert_eq!(
        deliveries(&s, o.message_id()),
        vec![(Some("gone".into()), "gone".into())]
    );
    // a finished terminal
    s.set_status(LEAD_TERM, "finished");
    let o = request(&s, "finished recipient");
    o.fails(6);
    assert!(s.sent().is_empty());
    // the ledger has no terminal for the recipient
    s.seed_job("20261116-nobody", "active");
    let o = run(
        s.with_hc(s.banto().args(["post", "request", "20261116-nobody"])),
        Some("no terminal"),
    );
    o.fails(6);
    assert_eq!(s.delivery_count(o.message_id(), Some("sent")), 0);
    assert!(s.sent().is_empty());
}

/// Two terminal rows of one role in one job: delivery goes to the one registered last, even when the state of the older
/// one was written after that (its end mirrored later).
#[test]
fn delivery_goes_to_the_newest_registered_terminal() {
    let s = Sandbox::seeded();
    s.hc();
    let new = "demox-again";
    run(
        s.dev().args([
            "dev",
            "bind",
            "--job",
            JOB,
            "--role",
            "lead",
            "--bind",
            "bind-again",
            "--term",
            new,
        ]),
        None,
    )
    .ok();
    s.set_status(new, "idle");
    s.set_status(LEAD_TERM, "finished");
    s.db()
        .execute(
            "UPDATE terms SET status='gone', status_at=status_at + 60000 WHERE name=?1",
            [LEAD_TERM],
        )
        .unwrap();
    let o = request(&s, "to the new terminal");
    o.ok();
    let sent = s.sent();
    assert_eq!(sent.len(), 1, "{sent:?} {}", o.stdout);
    assert_eq!(sent[0].0, new);
}

#[test]
fn hc_get_over_1s_falls_back_to_ledger_status() {
    // Not the wall clock itself: against a control where hc answers blocked at once on the same setup, the difference
    // shows that get was cut at its limit (1 s) instead of waiting the fake's 5 s hang. Start-up delay is in both.
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "blocked");
    let start = std::time::Instant::now();
    request(&s, "control").fails(10);
    let control = start.elapsed();
    s.set_status(LEAD_TERM, "hang");
    s.db()
        .execute(
            "UPDATE terms SET status='blocked' WHERE name=?1",
            [LEAD_TERM],
        )
        .unwrap();
    let start = std::time::Instant::now();
    let o = request(&s, "hc is slow");
    let took = start.elapsed();
    o.fails(10);
    assert!(
        took.saturating_sub(control) < Duration::from_millis(3500),
        "{took:?} (control {control:?})"
    );
}

/// When hc get does not answer, the ledger state is used, but the words of an SDK conversation (lost, closed) are not a
/// state delivery can read: it is deferred (exit 0), not read as down
#[test]
fn sdk_words_in_the_ledger_are_no_state_when_hc_does_not_answer() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "hang");
    for word in ["lost", "closed"] {
        s.db()
            .execute(
                "UPDATE terms SET status=?2 WHERE name=?1",
                [LEAD_TERM, word],
            )
            .unwrap();
        let o = request(&s, word);
        o.ok();
        assert!(
            o.stdout.contains("Delivery: deferred"),
            "{word}: {}",
            o.stdout
        );
        assert_eq!(
            deliveries(&s, o.message_id()),
            vec![(None, "deferred".into())],
            "{word}"
        );
    }
}

#[test]
fn no_hc_is_deferred_and_exit_0() {
    let s = Sandbox::seeded();
    // no fake hc (and no $HOME/.local/bin/hc)
    let o = run(s.banto().args(["post", "request", JOB]), Some("no hc"));
    o.ok();
    assert!(o.stdout.contains("Delivery: deferred"), "{}", o.stdout);
    assert_eq!(
        deliveries(&s, o.message_id()),
        vec![(None, "deferred".into())]
    );
}

#[test]
fn to_banto_is_not_sent_by_post() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(BANTO_TERM, "idle");
    let o = run(s.with_hc(s.lead().args(["post", "info"])), Some("note"));
    o.ok();
    assert!(o.stdout.contains("Delivery: bundled"), "{}", o.stdout);
    assert!(s.hc_calls().is_empty(), "{:?}", s.hc_calls());
}

// ---- a recipient that ended its turn (hc status done) and the input box ------------------------------------------

fn send_calls(s: &Sandbox) -> Vec<String> {
    s.hc_calls()
        .into_iter()
        .filter(|c| c.starts_with("send"))
        .collect()
}

fn ctrl_u_calls(s: &Sandbox) -> usize {
    s.hc_calls()
        .iter()
        .filter(|c| c.starts_with("keys") && c.ends_with(" ctrl+u"))
        .count()
}

#[test]
fn done_is_sent_without_if_idle() {
    // a Claude that ended its turn is done in hc (not idle); --if idle exits 10 and types nothing
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "done");
    let o = request(&s, "arrives after the turn");
    o.ok();
    assert!(o.stdout.contains("Delivery: delivered"), "{}", o.stdout);
    let id = o.message_id();
    let sent = s.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.contains(&format!("request {id}")), "{sent:?}");
    let calls = send_calls(&s);
    assert!(
        calls.iter().all(|c| !c.contains("--if idle")),
        "no --if idle send to done: {calls:?}"
    );
    assert!(!s.hc_calls().iter().any(|c| c.contains("--force")));
    assert_eq!(
        deliveries(&s, id),
        vec![(Some("done".into()), "sent".into())]
    );
}

#[test]
fn own_leftover_wake_text_is_cleared_with_ctrl_u_then_sent() {
    let s = Sandbox::seeded();
    s.hc();
    for st in ["done", "idle"] {
        s.set_status(LEAD_TERM, st);
        s.set_input(
            LEAD_TERM,
            &banto_cli::deliver::wake_text(&[(3, banto_cli::message::MessageKind::Answer)]),
        );
        let before = s.sent().len();
        let o = request(&s, &format!("arrives after a left-over signal ({st})"));
        o.ok();
        assert!(
            o.stdout.contains("Delivery: delivered"),
            "{st}: {}",
            o.stdout
        );
        let sent = s.sent();
        assert_eq!(sent.len(), before + 1, "{st}: {sent:?}");
        // only this signal is sent, not joined with the left-over text
        let text = &sent.last().unwrap().1;
        assert_eq!(
            text.matches("new message").count(),
            1,
            "{st}: the left-over signal is cleared before sending: {text}"
        );
        assert!(
            text.contains(&format!("request {}", o.message_id())),
            "{text}"
        );
    }
    assert_eq!(ctrl_u_calls(&s), 2, "{:?}", s.hc_calls());
}

#[test]
fn other_text_in_input_is_not_cleared_but_sent_after_it() {
    // Text that is not a bnt signal (a person's draft or a Claude Code suggestion; hc read cannot tell) is not
    // cleared. hc waits up to 60 s after the last key while a person types, then pastes after the draft (it stays).
    let s = Sandbox::seeded();
    s.hc();
    for st in ["done", "idle"] {
        s.set_status(LEAD_TERM, st);
        s.set_input(LEAD_TERM, "look at this later too");
        let o = request(&s, &format!("sent after a draft ({st})"));
        o.ok();
        assert!(
            o.stdout.contains("Delivery: delivered"),
            "{st}: {}",
            o.stdout
        );
        let text = s.sent().last().unwrap().1.clone();
        assert!(
            text.starts_with("look at this later too"),
            "{st}: a person's text is not cleared: {text}"
        );
        assert!(
            text.contains(&format!("request {}", o.message_id())),
            "{text}"
        );
    }
    assert_eq!(ctrl_u_calls(&s), 0, "{:?}", s.hc_calls());
}

#[test]
fn prompt_suggestion_in_input_does_not_stop_delivery() {
    // The dim "next input suggestion" Claude Code shows at the end of a turn; hc read sees it as text. A real hc send
    // replaces the suggestion when it pastes, so only the signal is sent.
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "done");
    s.set_suggestion(LEAD_TERM, "check the rework with bnt inbox");
    let o = request(&s, "while a suggestion is shown");
    o.ok();
    assert!(o.stdout.contains("Delivery: delivered"), "{}", o.stdout);
    let sent = s.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].1.matches("new message").count(), 1, "{sent:?}");
    assert!(
        !sent[0].1.contains("check the rework"),
        "the suggestion is not sent: {sent:?}"
    );
    assert_eq!(ctrl_u_calls(&s), 0, "{:?}", s.hc_calls());
    assert_eq!(
        deliveries(&s, o.message_id()),
        vec![(Some("done".into()), "sent".into())]
    );
}

#[test]
fn idle_then_done_race_is_sent_after_mismatch() {
    // get says idle, send finds done (the gap at the end of a turn): after exit 10 the status is read again and it is delivered
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "idledone");
    let o = request(&s, "arrives after crossing");
    o.ok();
    assert!(o.stdout.contains("Delivery: delivered"), "{}", o.stdout);
    assert_eq!(s.sent().len(), 1, "{:?}", s.sent());
    let calls = send_calls(&s);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[0].starts_with("send --if idle"), "{calls:?}");
    assert!(!calls[1].contains("--if"), "{calls:?}");
}

#[test]
fn input_box_not_starting_with_prompt_is_not_sent() {
    // an input box whose text between the rules does not start with ❯ (such as Claude Code's bash mode `!`) gets nothing
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "done");
    let d = s.dir.join("hc-screen");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join(LEAD_TERM),
        "⏺ ok\n\n─────────────\n! ls\n─────────────\n  ! for bash mode\n",
    )
    .unwrap();
    let o = request(&s, "in bash mode");
    o.ok();
    assert!(o.stdout.contains("does not start with ❯"), "{}", o.stdout);
    assert!(s.sent().is_empty(), "{:?}", s.sent());
    assert!(
        !s.hc_calls().iter().any(|c| c.starts_with("keys")),
        "{:?}",
        s.hc_calls()
    );
}

/// A screen with only a shell left (the agent quit). Its last line is the zsh prompt.
const SHELL_SCREEN: &str = "user@host ~ % \n";

#[test]
fn a_terminal_with_only_a_shell_gets_nothing_and_the_message_stays_undelivered() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "done");
    s.set_screen(LEAD_TERM, SHELL_SCREEN);
    let o = request(&s, "to a shell");
    o.ok();
    let id = o.message_id();
    assert!(s.sent().is_empty(), "{:?}", s.sent());
    assert_eq!(
        deliveries(&s, id),
        vec![(Some("done".into()), "deferred".into())]
    );
    let read_at: Option<i64> = s
        .db()
        .query_row("SELECT read_at FROM messages WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(read_at, None);
}

/// Several writers appending to the redelivery log (`BANTO_DEV_REDELIVER_LOG`, O_APPEND) at once do not break lines:
/// each line is one write.
#[test]
fn concurrent_redeliver_trace_lines_do_not_interleave() {
    use banto_cli::deliver::trace_redeliver;
    use banto_cli::env::Env;
    let s = Sandbox::new();
    let log = s.dir.join("redeliver.log");
    let env = Env::from_pairs([
        (names::env_var(names::DEV), "1".to_string()),
        (
            names::env_var("DEV_REDELIVER_LOG"),
            log.to_string_lossy().into_owned(),
        ),
    ]);
    const WRITERS: usize = 4;
    const LINES: usize = 2000;
    std::thread::scope(|sc| {
        for w in 0..WRITERS {
            let env = &env;
            sc.spawn(move || {
                for i in 0..LINES {
                    trace_redeliver(env, &format!("done w{w}-{i}"));
                }
            });
        }
    });
    let text = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let bad: Vec<&&str> = lines
        .iter()
        .filter(|l| {
            let Some(rest) = l.strip_prefix("done w") else {
                return true;
            };
            let Some((w, i)) = rest.split_once('-') else {
                return true;
            };
            !(w.parse::<usize>().is_ok_and(|w| w < WRITERS)
                && i.parse::<usize>().is_ok_and(|i| i < LINES))
        })
        .take(5)
        .collect();
    assert!(bad.is_empty(), "mixed lines: {bad:?}");
    assert_eq!(lines.len(), WRITERS * LINES);
}

/// Runs a hook of the lead's agent (`bnt hook <name>`) with the lead's session ID.
fn lead_hook(s: &Sandbox, name: &str) {
    lead_hook_error(s, name, "rate_limit");
}

/// [`lead_hook`] with the error type of the turn.
fn lead_hook_error(s: &Sandbox, name: &str, error: &str) {
    let input = serde_json::json!({ "session_id": SID, "error": error });
    run(s.lead().args(["hook", name]), Some(&input.to_string())).ok();
}

/// Whether a deliveries row of `id` says sent (the message counts as delivered).
fn was_sent(s: &Sandbox, id: i64) -> bool {
    deliveries(s, id).iter().any(|(_, r)| r == "sent")
}

/// The lead's turn ended on its usage limit (StopFailure): a post to it sends nothing, and the message stays
/// undelivered.
#[test]
fn a_limited_recipient_gets_no_send() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "idle");
    lead_hook(&s, names::HOOK_STOP_FAILURE);
    let id = request(&s, "while limited").ok().message_id();
    assert!(s.sent().is_empty(), "{:?}", s.sent());
    assert!(!was_sent(&s, id), "{:?}", deliveries(&s, id));
}

/// The lead's turn ended on another API error (an overload): nothing continues it, so a request reaches it, once.
#[test]
fn a_recipient_stopped_on_another_error_gets_the_message_once() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "idle");
    lead_hook_error(&s, names::HOOK_STOP_FAILURE, "server_error");
    let id = request(&s, "go on").ok().message_id();
    run(
        s.with_hc(s.cmd().args(["hook", "redeliver", &id.to_string()])),
        None,
    )
    .ok();
    let to: Vec<String> = s.sent().into_iter().map(|(t, _)| t).collect();
    assert_eq!(to, vec![LEAD_TERM.to_string()]);
}

/// Once the lead's next normal turn (its Stop) clears the mark, a redelivery sends the held message once, and a second
/// redelivery sends nothing more.
#[test]
fn a_message_held_while_limited_is_sent_once_after_the_mark_is_cleared() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "idle");
    lead_hook(&s, names::HOOK_STOP_FAILURE);
    let id = request(&s, "while limited").ok().message_id();
    let redeliver = || {
        run(
            s.with_hc(s.cmd().args(["hook", "redeliver", &id.to_string()])),
            None,
        )
        .ok();
    };
    redeliver();
    assert!(s.sent().is_empty(), "{:?}", s.sent());
    lead_hook(&s, "stop");
    redeliver();
    redeliver();
    let sent = s.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].0, LEAD_TERM);
    assert!(sent[0].1.contains(&id.to_string()), "{sent:?}");
}

/// The lead reads a message with `bnt inbox` while a redelivery of it is between its first look (the message was
/// unread) and the hc send: the redelivery sends nothing and records no `sent` for it. The redelivery is held at the
/// test door before the send (`BANTO_DEV_DELIVER_HOLD`) until the inbox has run.
#[test]
fn a_message_read_before_the_send_is_not_sent_by_a_redelivery() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "idle");
    let id = s.insert_message("request", "banto", "lead", "read on the way");
    let hold = s.dir.join("deliver-hold");
    std::fs::write(&hold, "").unwrap();
    let mut child = Bg::spawn(
        s.with_hc(
            s.dev()
                .env(names::env_var("DEV_DELIVER_HOLD"), &hold)
                .args(["hook", "redeliver", &id.to_string()]),
        ),
        "",
    );
    let ready = hold.with_extension("ready");
    assert!(
        s.wait_until(Duration::from_secs(20), || ready.exists()),
        "the redelivery did not reach the door"
    );
    run(s.lead().arg("inbox"), None).ok();
    std::fs::remove_file(&hold).unwrap();
    child
        .wait_for(Duration::from_secs(20))
        .expect("the redelivery ends")
        .ok();
    assert!(s.sent().is_empty(), "{:?}", s.sent());
    assert!(!was_sent(&s, id), "{:?}", deliveries(&s, id));
}

/// A request that finds the lead's delivery lock held leaves a `busy` row, and that row holds nothing back: it is not
/// an attempt of the redelivery, and the banto's next command sends the message at once (a recent attempt would hold
/// it back for 10 seconds).
#[test]
fn a_busy_row_does_not_hold_back_the_redelivery() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "idle");
    let dir = s.root().join(names::LOCKS_DIR);
    std::fs::create_dir_all(&dir).unwrap();
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("deliver-{LEAD_TERM}")))
        .unwrap();
    lock.lock().unwrap();
    let id = request(&s, "while another delivery sends")
        .ok()
        .message_id();
    // the post, and the child that its end starts for a message with no attempt
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .delivery_count(id, Some("busy"))
            == 2),
        "{:?}",
        s.delivery_rows(id)
    );
    assert!(s.sent().is_empty(), "{:?}", s.sent());
    let pending = banto_cli::deliver::undelivered(&s.db(), None, None).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        (
            pending[0].attempts,
            pending[0].last_at,
            pending[0].last_result
        ),
        (0, None, None)
    );
    drop(lock);

    run(s.with_hc(s.banto().arg("status")), None).ok();
    assert!(
        s.wait_until(Duration::from_secs(10), || s
            .delivery_count(id, Some("sent"))
            == 1),
        "{:?}",
        s.delivery_rows(id)
    );
}
