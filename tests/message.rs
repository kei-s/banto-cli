//! Messages: post, inbox, done and show, and the guards of decisions, dedup, cutting and the transitions (T3, T4,
//! T4', T6).

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use banto_cli::names::{self, BIN};
use common::*;

fn post_lead(s: &Sandbox, kind: &str, body: &str) -> Out {
    run(s.lead().args(["post", kind]), Some(body))
}

/// An urgent info (shown in full in the banto's inbox, not bundled).
fn post_wake_info(s: &Sandbox, body: &str) -> Out {
    run(s.lead().args(["post", "info", "--wake"]), Some(body))
}

fn banto_inbox(s: &Sandbox) -> Out {
    let o = run(s.banto().arg("inbox"), None);
    o.ok();
    o
}

fn lead_inbox(s: &Sandbox) -> Out {
    let o = run(s.lead().arg("inbox"), None);
    o.ok();
    o
}

fn message_col<T: rusqlite::types::FromSql>(s: &Sandbox, id: i64, col: &str) -> T {
    s.db()
        .query_row(
            &format!("SELECT {col} FROM messages WHERE id=?1"),
            [id],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn question_decisions_are_stored_as_json() {
    let s = Sandbox::seeded();
    let o = post_lead(&s, "question", &decisions_body(2, false));
    o.ok();
    assert!(
        o.stdout
            .contains("Delivery: the banto watcher wakes the banto"),
        "{}",
        o.stdout
    );
    let pts: String = message_col(&s, o.message_id(), "decisions");
    let v: serde_json::Value = serde_json::from_str(&pts).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2);
    assert_eq!(v[0]["title"], "Title1");
    assert_eq!(v[1]["options"][2], "Plan C");
    assert_eq!(v[0]["recommend"], "Plan A");
}

#[test]
fn format_violation_is_exit_5_with_fix() {
    let s = Sandbox::seeded();
    let o = post_lead(&s, "question", "a text without decisions");
    o.fails(5);
    assert!(o.stderr.contains("## Decision N: title"), "{}", o.stderr);
    // a final needs the history
    post_lead(&s, "final", &decisions_body(1, false)).fails(5);
    // a final needs the work section (a question does not)
    let no_work = decisions_body(1, true).replace("## Work\n- changed a thing\n\n", "");
    post_lead(&s, "final", &no_work).fails(5);
    let bad = decisions_body(1, true).replace("- Recommend: Plan A\n", "");
    let o = post_lead(&s, "final", &bad);
    o.fails(5);
    assert!(o.stderr.contains("Recommend"), "{}", o.stderr);
    // nothing was written
    let n: i64 = s
        .db()
        .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
    assert_eq!(s.state(JOB), "active");
}

#[test]
fn body_over_64kb_is_exit_8() {
    let s = Sandbox::seeded();
    post_lead(&s, "info", &"a".repeat(65_537)).fails(8);
    post_lead(&s, "info", &"a".repeat(65_536)).ok();
}

#[test]
fn empty_body_is_exit_2() {
    let s = Sandbox::seeded();
    post_lead(&s, "info", "").fails(2);
}

/// A socket on stdin that never closes (Claude Code's Bash) returns as usage without waiting for a body.
#[test]
fn post_with_open_socket_stdin_is_usage_not_hang() {
    let s = Sandbox::seeded();
    let (a, _keep) = std::os::unix::net::UnixStream::pair().unwrap();
    let o = run_stdin(
        s.lead().args(["post", "info"]),
        std::process::Stdio::from(std::os::fd::OwnedFd::from(a)),
        std::time::Duration::from_secs(30),
    );
    o.fails(2);
}

/// The body of `< body.md` (a regular file) goes in as it is.
#[test]
fn post_body_from_regular_file() {
    let s = Sandbox::seeded();
    let f = s.dir.join("body.md");
    std::fs::write(&f, "the body from a file\n").unwrap();
    let o = run_stdin(
        s.lead().args(["post", "info"]),
        std::process::Stdio::from(std::fs::File::open(&f).unwrap()),
        std::time::Duration::from_secs(30),
    );
    o.ok();
    let body: String = message_col(&s, o.message_id(), "body");
    assert_eq!(body, "the body from a file\n");
}

#[test]
fn dedup_same_body_unread_within_60s() {
    let s = Sandbox::seeded();
    let a = post_lead(&s, "info", "go on");
    a.ok();
    let b = post_lead(&s, "info", "go on");
    b.ok();
    assert_eq!(a.message_id(), b.message_id());
    assert!(b.stdout.contains("Rerun"), "{}", b.stdout);
    // after a read it is a new message
    banto_inbox(&s);
    let c = post_lead(&s, "info", "go on");
    assert_ne!(c.message_id(), a.message_id());
    // unread for more than 60 s is a new message too
    s.db()
        .execute(
            "UPDATE messages SET created_at=created_at-61000 WHERE id=?1",
            [c.message_id()],
        )
        .unwrap();
    let d = post_lead(&s, "info", "go on");
    assert_ne!(d.message_id(), c.message_id());
}

/// After a question, the lead's next step is the background wait (it returns on the answer); after an info it is not.
#[test]
fn post_question_gives_the_background_wait() {
    let s = Sandbox::seeded();
    let next = |o: &Out| {
        o.stdout
            .lines()
            .find_map(|l| l.strip_prefix("Next: "))
            .unwrap_or_else(|| panic!("no Next line: {}", o.stdout))
            .to_string()
    };
    let wait = format!("{BIN} wait --timeout 1800");
    let o = post_lead(&s, "question", &decisions_body(1, false));
    o.ok();
    assert!(next(&o).contains(&wait), "{}", o.stdout);
    let o = post_wake_info(&s, "a note");
    o.ok();
    assert!(!next(&o).contains(&format!("{BIN} wait")), "{}", o.stdout);
}

/// While awaiting final, reading the answer to a question (not to the final) moves nothing: the job stays awaiting final
/// and no transition is written.
#[test]
fn answer_to_question_while_awaiting_final_keeps_it_awaiting() {
    let s = Sandbox::seeded();
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    post_lead(&s, "final", &decisions_body(1, true)).ok();
    assert_eq!(s.state(JOB), "awaiting_final");
    run(
        s.banto().args(["post", "answer", &q.to_string()]),
        Some("A"),
    )
    .ok();
    lead_inbox(&s);
    assert_eq!(s.state(JOB), "awaiting_final");
    let rule: String = s
        .db()
        .query_row(
            "SELECT json_extract(data,'$.rule') FROM events WHERE job=?1 AND ev='transition' ORDER BY seq DESC LIMIT 1",
            [JOB],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rule, "T3");
}

#[test]
fn final_then_answer_returns_to_active_t3_t4() {
    let s = Sandbox::seeded();
    let f = post_lead(&s, "final", &asking_body("pr", true));
    f.ok();
    assert_eq!(s.state(JOB), "awaiting_final");
    let fid = f.message_id();
    let o = banto_inbox(&s);
    assert!(o.stdout.contains(&format!("=== {fid} final")));
    assert!(o.stdout.contains("Unanswered: 1"));
    // a final is not done by reading it
    assert_eq!(message_col::<Option<i64>>(&s, fid, "done_at"), None);
    s.approve_button(JOB);
    let a = run(
        s.banto().args([
            "post",
            "answer",
            &fid.to_string(),
            "--choice",
            "1=2",
            "--approve",
            "pr",
            "--no-wait",
        ]),
        Some("with Plan B"),
    );
    a.ok();
    let aid = a.message_id();
    assert!(message_col::<Option<i64>>(&s, fid, "done_at").is_some());
    assert_eq!(
        message_col::<Option<String>>(&s, aid, "approve").as_deref(),
        Some("pr")
    );
    let h = lead_inbox(&s);
    assert!(h.stdout.contains("with Plan B"));
    assert_eq!(s.state(JOB), "active");
    // an answer is done once read
    assert!(message_col::<Option<i64>>(&s, aid, "done_at").is_some());
}

/// The banto's answer to a final needs --wait-ok or --no-wait (both are refused for any message); the screen's answer
/// needs neither.
#[test]
fn banto_answer_to_final_needs_one_wait_choice() {
    let s = Sandbox::seeded();
    let answer = |id: i64, extra: &[&str]| {
        run(
            s.banto()
                .args(["post", "answer", &id.to_string(), "--json"])
                .args(extra),
            Some("close it"),
        )
    };
    let json = |o: &Out| -> serde_json::Value { serde_json::from_str(o.stdout.trim()).unwrap() };
    let reason = |o: &Out| json(o)["reason"].as_str().unwrap().to_string();
    let posted = |o: &Out| json(o)["message"].as_i64().unwrap();
    // both are refused for a question too
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    let before = counts(&s);
    let o = answer(q, &["--wait-ok", "--no-wait"]);
    o.fails(5);
    assert_eq!(reason(&o), "wait-choice");
    assert_eq!(counts(&s), before);
    answer(q, &[]).ok();
    lead_inbox(&s);

    let f = post_lead(&s, "final", &decisions_body(1, true)).message_id();
    let before = counts(&s);
    for extra in [&[][..], &["--wait-ok", "--no-wait"][..]] {
        let o = answer(f, extra);
        o.fails(5);
        assert_eq!(reason(&o), "wait-choice", "{extra:?}");
        assert_eq!(counts(&s), before, "{extra:?}");
    }
    let o = answer(f, &["--no-wait"]);
    o.ok();
    assert_eq!(message_col::<i64>(&s, posted(&o), "wait_ok"), 0);
    lead_inbox(&s);

    let f = post_lead(&s, "final", &decisions_body(2, true)).message_id();
    let o = answer(f, &["--wait-ok"]);
    o.ok();
    assert_eq!(message_col::<i64>(&s, posted(&o), "wait_ok"), 1);
    lead_inbox(&s);

    // the screen answers a final with neither
    let f = post_lead(&s, "final", &decisions_body(3, true)).message_id();
    let o = run(
        ui(&s).args(["post", "answer", &f.to_string(), "--json"]),
        Some("close it"),
    );
    o.ok();
    assert_eq!(message_col::<i64>(&s, posted(&o), "wait_ok"), 0);
}

#[test]
fn final_guards_unread_rerun_and_state() {
    let s = Sandbox::seeded();
    run(
        s.banto().args(["post", "request", JOB]),
        Some("one more point"),
    )
    .ok();
    let o = post_lead(&s, "final", &decisions_body(1, true));
    o.fails(5);
    assert!(o.stderr.contains("inbox"), "{}", o.stderr);
    lead_inbox(&s);
    let body = decisions_body(1, true);
    let a = post_lead(&s, "final", &body);
    a.ok();
    // a rerun with the same body is 0, a different body is 4
    let b = post_lead(&s, "final", &body);
    b.ok();
    assert_eq!(a.message_id(), b.message_id());
    post_lead(&s, "final", &decisions_body(2, true)).fails(4);
}

#[test]
fn withdrawing_the_live_final_makes_the_job_active_again() {
    let s = Sandbox::seeded();
    run(
        s.banto().args(["post", "request", JOB, "--wait-ok"]),
        Some("you may wait"),
    )
    .ok();
    lead_inbox(&s);
    let f1 = post_lead(&s, "final", &decisions_body(1, true)).message_id();
    assert_eq!(s.state(JOB), "awaiting_final");
    // withdrawing another message (an info) leaves the job awaiting its final
    let info = post_lead(&s, "info", "a note").message_id();
    run(s.lead().args(["withdraw", &info.to_string()]), None).ok();
    assert_eq!(s.state(JOB), "awaiting_final");
    // withdrawing the final makes the job active, and a new final is taken
    run(s.lead().args(["withdraw", &f1.to_string()]), None).ok();
    assert_eq!(s.state(JOB), "active");
    let f2 = post_lead(&s, "final", &decisions_body(2, true));
    f2.ok();
    assert_ne!(f2.message_id(), f1);
    assert_eq!(s.state(JOB), "awaiting_final");
    // withdrawing the first final again changes nothing
    run(s.lead().args(["withdraw", &f1.to_string()]), None).ok();
    assert_eq!(s.state(JOB), "awaiting_final");
    // after withdrawing the second one, the lead can wait
    run(
        s.lead().args(["withdraw", &f2.message_id().to_string()]),
        None,
    )
    .ok();
    run(
        s.lead().args(["finish", "wait"]),
        Some("waiting for the PR"),
    )
    .ok();
    assert_eq!(s.state(JOB), "waiting");
}

#[test]
fn request_supersedes_final_t4_prime_and_answer_then_is_exit_7() {
    let s = Sandbox::seeded();
    let fid = post_lead(&s, "final", &decisions_body(1, true)).message_id();
    let r = run(
        s.banto().args(["post", "request", "demox"]),
        Some("this first"),
    );
    r.ok();
    assert!(
        r.stdout
            .contains(&format!("final {fid} is withdrawn when the lead reads it")),
        "{}",
        r.stdout
    );
    let h = lead_inbox(&s);
    assert!(h.stdout.contains("withdrawn"), "{}", h.stdout);
    assert_eq!(s.state(JOB), "active");
    assert_eq!(message_col::<i64>(&s, fid, "superseded"), 1);
    run(
        s.banto().args(["post", "answer", &fid.to_string()]),
        Some("a late answer"),
    )
    .fails(7);
}

#[test]
fn second_answer_same_is_rerun_different_is_exit_7() {
    let s = Sandbox::seeded();
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    banto_inbox(&s);
    let a = run(
        s.banto().args(["post", "answer", &q.to_string()]),
        Some("A"),
    );
    a.ok();
    let b = run(
        s.banto().args(["post", "answer", &q.to_string()]),
        Some("A"),
    );
    b.ok();
    assert_eq!(a.message_id(), b.message_id());
    let c = run(
        s.banto().args(["post", "answer", &q.to_string()]),
        Some("B"),
    );
    c.fails(7);
    assert!(
        c.stderr
            .contains(&format!("last result: {}", a.message_id())),
        "{}",
        c.stderr
    );
}

/// After compaction a lead reads the answer alone: the inbox shows the title and the option text of each choice.
#[test]
fn inbox_shows_chosen_titles_and_options() {
    let s = Sandbox::seeded();
    let body = "Background\n\n\
## Decision 1: Which cache to keep\n- Decide: what\n- Options: Drop the cache / Keep the warm cache\n- Recommend: Drop the cache\n- Why: fast\n- If not chosen: go with Drop the cache\n\n\
## Decision 2: How to name the flag\n- Decide: what\n- Options: Use rewait / Use again\n- Recommend: Use again\n- Why: clear\n- If not chosen: go with Use again\n";
    let q = post_lead(&s, "question", body).message_id();
    run(
        s.banto()
            .args(["post", "answer", &q.to_string(), "--choice", "1=2,2=1"]),
        Some("ok"),
    )
    .ok();
    let o = lead_inbox(&s);
    for want in [
        "Which cache to keep",
        "Keep the warm cache",
        "How to name the flag",
        "Use rewait",
    ] {
        assert!(o.stdout.contains(want), "{want}: {}", o.stdout);
    }
}

#[test]
fn answer_choice_must_match_decisions() {
    let s = Sandbox::seeded();
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    run(
        s.banto()
            .args(["post", "answer", &q.to_string(), "--choice", "1=4"]),
        Some("x"),
    )
    .fails(5);
    run(
        s.banto()
            .args(["post", "answer", &q.to_string(), "--choice", "2=1"]),
        Some("x"),
    )
    .fails(5);
    run(
        s.banto()
            .args(["post", "answer", &q.to_string(), "--choice", "a"]),
        Some("x"),
    )
    .fails(2);
    run(
        s.banto()
            .args(["post", "answer", &q.to_string(), "--approve", "ship"]),
        Some("x"),
    )
    .fails(2);
    run(
        s.banto()
            .args(["post", "answer", &q.to_string(), "--choice", "1=3"]),
        Some(""),
    )
    .ok();
}

#[test]
fn answer_to_info_or_missing_is_exit_15() {
    let s = Sandbox::seeded();
    let i = post_lead(&s, "info", "note").message_id();
    run(
        s.banto().args(["post", "answer", &i.to_string()]),
        Some("x"),
    )
    .fails(15);
    run(s.banto().args(["post", "answer", "999"]), Some("x")).fails(15);
}

#[test]
fn waiting_request_read_returns_active_t6_and_sets_wait_ok() {
    let s = Sandbox::new();
    s.seed_job(JOB, "waiting");
    s.bind(JOB, "lead", None, BIND, Some(SID));
    run(s.banto().args(["banto", "register"]), None).ok();
    run(
        s.banto().args(["post", "request", JOB, "--wait-ok"]),
        Some("resume"),
    )
    .ok();
    lead_inbox(&s);
    assert_eq!(s.state(JOB), "active");
    let w: i64 = s
        .db()
        .query_row("SELECT wait_ok FROM jobs WHERE name=?1", [JOB], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(w, 1);
}

#[test]
fn request_and_stop_to_closed_jobs_are_exit_6() {
    let s = Sandbox::seeded();
    s.seed_job("20261116-old", "done");
    s.seed_job("20261116-held", "held");
    run(
        s.banto().args(["post", "request", "20261116-old"]),
        Some("x"),
    )
    .fails(6);
    run(s.banto().args(["post", "stop", "20261116-held"]), Some("x")).fails(6);
    // a path cannot be used
    run(s.banto().args(["post", "request", "../x"]), Some("x")).fails(2);
    run(s.banto().args(["post", "request", "nobody"]), Some("x")).fails(2);
    // an info from the lead of a closed job is refused too (exit 4)
    s.bind("20261116-old", "lead", None, "bind-old", Some("sid-old"));
    run(
        s.lead_with("20261116-old", "bind-old", "sid-old")
            .args(["post", "info"]),
        Some("x"),
    )
    .fails(4);
}

#[test]
fn stop_is_done_on_read() {
    let s = Sandbox::seeded();
    let id = run(s.banto().args(["post", "stop", JOB]), Some("stop it")).message_id();
    lead_inbox(&s);
    assert!(message_col::<Option<i64>>(&s, id, "done_at").is_some());
}

#[test]
fn done_rules() {
    let s = Sandbox::seeded();
    let i = post_lead(&s, "info", "note").message_id();
    // an unread message cannot be done
    run(s.banto().args(["done", &i.to_string()]), None).fails(5);
    banto_inbox(&s);
    // an info is not done by reading it
    assert_eq!(message_col::<Option<i64>>(&s, i, "done_at"), None);
    // nothing happens when one of them is invalid
    run(s.banto().args(["done", &i.to_string(), "999"]), None).fails(2);
    assert_eq!(message_col::<Option<i64>>(&s, i, "done_at"), None);
    run(s.banto().args(["done", "lead"]), None).fails(2);
    let o = run(s.banto().args(["done", &i.to_string()]), None);
    o.ok();
    assert!(message_col::<Option<i64>>(&s, i, "done_at").is_some());
    let o2 = run(s.banto().args(["done", &i.to_string()]), None);
    o2.ok();
    assert!(o2.stdout.contains("already done"));
    // a lead cannot mark a message to the banto done
    run(s.lead().args(["done", &i.to_string()]), None).fails(2);
}

#[test]
fn inbox_cuts_one_at_16kb_and_shows_rest_with_show_pages() {
    let s = Sandbox::seeded();
    let body = "\u{3042}".repeat(10_000); // 30000 bytes of a 3-byte character
    let id = post_wake_info(&s, &body).message_id();
    let o = banto_inbox(&s);
    assert!(
        o.stdout
            .contains(&format!("Rest: {BIN} show {id} --page 2")),
        "{}",
        &o.stdout[o.stdout.len() - 300..]
    );
    assert!(o.stdout.len() < 20 * 1024);
    // read is set even when it is cut
    assert!(message_col::<Option<i64>>(&s, id, "read_at").is_some());
    let p2 = run(s.cmd().args(["show", &id.to_string(), "--page", "2"]), None);
    p2.ok();
    assert!(p2.stdout.contains("(page 2/2)"), "{}", p2.stdout);
    let p1 = run(s.cmd().args(["show", &id.to_string()]), None);
    p1.ok();
    assert!(
        p1.stdout
            .contains(&format!("{}{BIN} show {id} --page 2", names::NEXT_MARK))
    );
}

#[test]
fn inbox_total_is_capped_at_20kb_and_rest_stays_unread() {
    let s = Sandbox::seeded();
    let ids: Vec<i64> = (0..3)
        .map(|i| post_wake_info(&s, &format!("{i}{}", "x".repeat(12_000))).message_id())
        .collect();
    let o = banto_inbox(&s);
    assert!(
        o.stdout
            .contains(&format!("2 left for the next {BIN} inbox")),
        "{}",
        o.stdout.lines().last().unwrap()
    );
    assert!(message_col::<Option<i64>>(&s, ids[0], "read_at").is_some());
    assert_eq!(message_col::<Option<i64>>(&s, ids[1], "read_at"), None);
    let o = banto_inbox(&s);
    assert!(o.stdout.contains(&format!("=== {} info", ids[1])));
    banto_inbox(&s);
    let o = banto_inbox(&s);
    assert!(
        o.stdout
            .contains(&format!("{}nothing to do", names::NEXT_MARK)),
        "{}",
        o.stdout
    );
}

#[test]
fn lead_inbox_sees_only_own_job() {
    let s = Sandbox::seeded();
    s.seed_job("20261116-other", "active");
    run(
        s.banto().args(["post", "request", "20261116-other"]),
        Some("to another job"),
    )
    // it is posted, but the recipient has no terminal in the ledger, so exit 6
    .fails(6);
    let h = lead_inbox(&s);
    assert!(!h.stdout.contains("to another job"));
    assert!(
        h.stdout
            .contains(&format!("{}nothing to do", names::NEXT_MARK)),
        "{}",
        h.stdout
    );
}

#[test]
fn show_job_and_status_are_readable_by_human() {
    let s = Sandbox::seeded();
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    let o = run(s.cmd().args(["show", JOB, "--full"]), None);
    o.ok();
    assert!(o.stdout.starts_with("active"), "{}", o.stdout);
    assert!(o.stdout.contains(&format!("=== {q} question")));
    assert!(o.stdout.contains("events"));
    let o = run(s.cmd().args(["show", &q.to_string()]), None);
    o.ok();
    assert!(o.stdout.contains("decisions: [{"), "{}", o.stdout);
    // a lead without arguments gets its own job
    let o = run(s.lead().arg("show"), None);
    o.ok();
    assert!(o.stdout.contains(&format!("job={JOB}")));
    run(s.cmd().arg("show").arg("999"), None).fails(2);
}

#[test]
fn same_body_answers_to_different_questions_are_separate_messages() {
    let s = Sandbox::seeded();
    let q1 = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    let q2 = post_lead(&s, "question", &decisions_body(2, false)).message_id();
    let a1 = run(
        s.banto().args(["post", "answer", &q1.to_string()]),
        Some("OK"),
    );
    a1.ok();
    let a2 = run(
        s.banto().args(["post", "answer", &q2.to_string()]),
        Some("OK"),
    );
    a2.ok();
    assert_ne!(a1.message_id(), a2.message_id(), "{}", a2.stdout);
    assert!(!a2.stdout.contains("Rerun"), "{}", a2.stdout);
    assert_eq!(message_col::<i64>(&s, a1.message_id(), "ref"), q1);
    assert_eq!(message_col::<i64>(&s, a2.message_id(), "ref"), q2);
    let h = lead_inbox(&s);
    assert!(h.stdout.contains(&format!("ref={q1}")), "{}", h.stdout);
    assert!(h.stdout.contains(&format!("ref={q2}")), "{}", h.stdout);
}

#[test]
fn empty_body_answers_with_different_choice_or_approve_are_kept() {
    let s = Sandbox::seeded();
    let q1 = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    let q2 = post_lead(
        &s,
        "question",
        &decisions_body(1, false).replace("Background", "Other background"),
    )
    .message_id();
    let a1 = run(
        s.banto()
            .args(["post", "answer", &q1.to_string(), "--choice", "1=2"]),
        Some(""),
    );
    a1.ok();
    let a2 = run(
        s.banto()
            .args(["post", "answer", &q2.to_string(), "--choice", "1=3"]),
        Some(""),
    );
    a2.ok();
    assert_ne!(a1.message_id(), a2.message_id());
    let p2: String = message_col(&s, a2.message_id(), "decisions");
    assert!(p2.contains("\"1\":3"), "{p2}");
    // a second answer to the same question with only another --choice is exit 7 (answer:<id> is idempotent); the same is a rerun
    run(
        s.banto()
            .args(["post", "answer", &q1.to_string(), "--choice", "1=1"]),
        Some(""),
    )
    .fails(7);
    let again = run(
        s.banto()
            .args(["post", "answer", &q1.to_string(), "--choice", "1=2"]),
        Some(""),
    );
    again.ok();
    assert_eq!(again.message_id(), a1.message_id());

    // an empty --approve answer to a final does not fail either, and reading it moves waiting for final to active
    lead_inbox(&s);
    let f = post_lead(&s, "final", &asking_body("pr", true)).message_id();
    s.approve_button(JOB);
    let a3 = run(
        s.banto().args([
            "post",
            "answer",
            &f.to_string(),
            "--approve",
            "pr",
            "--no-wait",
        ]),
        Some(""),
    );
    a3.ok();
    assert!(!a3.stdout.contains("Rerun"));
    lead_inbox(&s);
    assert_eq!(s.state(JOB), "active");
}

#[test]
fn request_with_and_without_wait_ok_are_separate_messages() {
    let s = Sandbox::seeded();
    let a = run(s.banto().args(["post", "request", JOB]), Some("go on"));
    a.ok();
    let b = run(
        s.banto().args(["post", "request", JOB, "--wait-ok"]),
        Some("go on"),
    );
    b.ok();
    assert_ne!(a.message_id(), b.message_id(), "{}", b.stdout);
    assert_eq!(message_col::<i64>(&s, b.message_id(), "wait_ok"), 1);
    // a rerun with the same --wait-ok is the same as before
    let c = run(
        s.banto().args(["post", "request", JOB, "--wait-ok"]),
        Some("go on"),
    );
    assert_eq!(c.message_id(), b.message_id());
    lead_inbox(&s);
    let w: i64 = s
        .db()
        .query_row("SELECT wait_ok FROM jobs WHERE name=?1", [JOB], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(w, 1);
}

/// The install approval is only an answer with `--approve install` (kept in the ledger like merge); a text answer is not an approval.
#[test]
fn approve_install_is_typed_and_text_is_not_approval() {
    let s = Sandbox::seeded();
    let q = post_lead(&s, "question", &decisions_body(1, false));
    q.ok();
    let qid = q.message_id();
    // writing "you may install" in text leaves approve empty
    let t = run(
        s.banto().args(["post", "answer", &qid.to_string()]),
        Some("you may install"),
    );
    t.ok();
    assert_eq!(
        message_col::<Option<String>>(&s, t.message_id(), "approve"),
        None
    );
    // a question can be answered only once, so the approval goes to the next question
    let q2 = post_lead(&s, "question", &asking_body("install", false));
    q2.ok();
    let qid = q2.message_id();
    s.approve_button(JOB);
    let a = run(
        s.banto()
            .args(["post", "answer", &qid.to_string(), "--approve", "install"]),
        Some("install it"),
    );
    a.ok();
    assert_eq!(
        message_col::<Option<String>>(&s, a.message_id(), "approve").as_deref(),
        Some("install")
    );
    // an unknown kind is refused as before, and the usable kinds list install
    let bad = run(
        s.banto()
            .args(["post", "answer", &qid.to_string(), "--approve", "deploy"]),
        Some("x"),
    );
    bad.fails(2);
    assert!(bad.stderr.contains("install"), "{}", bad.stderr);
    let h = run(s.cmd().arg("help"), None);
    h.ok();
    assert!(
        h.stdout.contains("--approve pr|merge|discard|install"),
        "{}",
        h.stdout
    );
    let _ = BIN;
}

/// An answer approves only kinds its message asked for: --approve with a kind the question did not ask for is refused
/// (exit 15) and no answer is recorded; the asked kind alone passes
#[test]
fn approve_of_a_kind_not_asked_is_refused() {
    let s = Sandbox::seeded();
    let q = post_lead(&s, "question", &asking_body("merge", false)).message_id();
    s.approve_button(JOB);
    let answer = |kinds: &str| {
        run(
            s.banto()
                .args(["post", "answer", &q.to_string(), "--approve", kinds]),
            Some("go on"),
        )
    };
    let before = counts(&s);
    answer("merge,install").fails(15);
    assert_eq!(counts(&s), before);
    let a = answer("merge");
    a.ok();
    assert_eq!(
        message_col::<Option<String>>(&s, a.message_id(), "approve").as_deref(),
        Some("merge")
    );
}

/// Several approvals in one answer: commas and repeated --approve (mixed too). The ledger keeps them comma-separated in a
/// fixed order (pr,merge,discard,install). Unknown, empty, repeated values and discard with another are refused with a fix.
#[test]
fn approve_multiple_in_one_answer() {
    let s = Sandbox::seeded();
    let answer = |args: &[&str]| -> Out {
        let q = post_lead(
            &s,
            "question",
            &asking_body("pr, merge, discard, install", false),
        );
        q.ok();
        let id = q.message_id().to_string();
        s.approve_button(JOB);
        let mut c = s.banto();
        c.args(["post", "answer", &id]).args(args);
        run(&mut c, Some("go on"))
    };
    let a = answer(&["--approve", "install,merge"]);
    a.ok();
    assert_eq!(
        message_col::<Option<String>>(&s, a.message_id(), "approve").as_deref(),
        Some("merge,install")
    );
    let a = answer(&["--approve", "install", "--approve", "pr,merge"]);
    a.ok();
    assert_eq!(
        message_col::<Option<String>>(&s, a.message_id(), "approve").as_deref(),
        Some("pr,merge,install")
    );
    // a single one as before
    let a = answer(&["--approve", "merge"]);
    a.ok();
    assert_eq!(
        message_col::<Option<String>>(&s, a.message_id(), "approve").as_deref(),
        Some("merge")
    );
    for (args, want) in [
        (vec!["--approve", "merge,ship"], "ship"),
        (vec!["--approve", "merge,"], "empty"),
        (vec!["--approve", "merge,merge"], "repeats"),
        (vec!["--approve", "merge", "--approve", "merge"], "repeats"),
        (vec!["--approve", "pr,discard"], "discard"),
        (
            vec!["--approve", "discard", "--approve", "install"],
            "discard",
        ),
    ] {
        let o = answer(&args);
        o.fails(2);
        assert!(o.stderr.contains(want), "{args:?}: {}", o.stderr);
        assert!(o.stderr.contains(names::FIX_MARK), "{args:?}: {}", o.stderr);
    }
}

/// "N unanswered (oldest X min)" counts from the post (created_at) and shows the oldest message's ID and post time, so the
/// wait until the banto reads it is not mistaken for the time since delivery. Right after one arrives it is 0 min.
#[test]
fn unanswered_oldest_shows_id_and_posted_time() {
    let s = Sandbox::seeded();
    let f = post_lead(&s, "final", &decisions_body(1, true));
    f.ok();
    let fid = f.message_id();
    let o = banto_inbox(&s);
    assert!(
        o.stdout
            .contains(&format!("Unanswered: 1 (oldest 0 min = {fid}, ")),
        "{}",
        o.stdout
    );
    // make the post 395 minutes old (the banto waited that long before reading)
    s.db()
        .execute(
            "UPDATE messages SET created_at=created_at-395*60000-1000 WHERE id=?1",
            [fid],
        )
        .unwrap();
    let at: i64 = message_col(&s, fid, "created_at");
    // "MM-DD HH:MM" in the test time zone
    let posted = banto_cli::timefmt::full_at(at, TEST_TZ_OFFSET_MS)[5..16].to_string();
    let want = format!("395 min = {fid}, posted {posted}");
    let o = banto_inbox(&s);
    assert!(o.stdout.contains(&want), "{want}\n{}", o.stdout);
    let st = run(s.banto().args(["status", "--brief"]), None);
    st.ok();
    assert!(st.stdout.contains(&want), "{want}\n{}", st.stdout);
    let sh = run(s.banto().args(["show", JOB]), None);
    sh.ok();
    assert!(sh.stdout.contains(&want), "{want}\n{}", sh.stdout);
}

// --- the ui role ---

/// The UI terminal (only BANTO_ROLE=ui; no BANTO_JOB, no HC_TERMINAL_ID).
fn ui(s: &Sandbox) -> std::process::Command {
    let mut c = s.cmd();
    s.as_ui(&mut c);
    c
}

/// The number of messages and events rows (a refusing test checks that nothing was written).
fn counts(s: &Sandbox) -> (i64, i64) {
    let db = s.db();
    let n = |q: &str| db.query_row(q, [], |r| r.get(0)).unwrap();
    (
        n("SELECT count(*) FROM messages"),
        n("SELECT count(*) FROM events"),
    )
}

fn post_actor(s: &Sandbox, message: i64) -> String {
    s.db()
        .query_row(
            "SELECT actor FROM events WHERE ev='post' AND json_extract(data, '$.message')=?1",
            [message],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn ui_answers_question_and_final_as_ui_and_is_delivered() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "done");
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    let o = run(
        s.with_hc(ui(&s).args(["post", "answer", &q.to_string(), "--choice", "1=1"])),
        Some("with Plan A"),
    );
    o.ok();
    let a = o.message_id();
    assert_eq!(message_col::<String>(&s, a, "sender"), "ui");
    assert_eq!(message_col::<String>(&s, a, "recipient"), "lead");
    assert_eq!(post_actor(&s, a), "ui");
    let done_actor: String = s
        .db()
        .query_row(
            "SELECT actor FROM events WHERE ev='done' AND json_extract(data, '$.message')=?1",
            [q],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(done_actor, "ui");
    // the same delivery path as the banto's answer
    assert!(o.stdout.contains("Delivery: delivered"), "{}", o.stdout);
    let sent = s.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.contains(&format!("answer {a}")), "{sent:?}");

    // a final can be answered too (the lead's read moves it back to active by T4)
    lead_inbox(&s);
    let f = post_lead(&s, "final", &decisions_body(1, true)).message_id();
    assert_eq!(s.state(JOB), "awaiting_final");
    let o = run(
        s.with_hc(ui(&s).args(["post", "answer", &f.to_string()])),
        Some("close it"),
    );
    o.ok();
    assert_eq!(message_col::<String>(&s, o.message_id(), "sender"), "ui");
    assert!(message_col::<Option<i64>>(&s, f, "done_at").is_some());
    lead_inbox(&s);
    assert_eq!(s.state(JOB), "active");
}

#[test]
fn ui_cannot_approve_or_allow_wait_even_from_banto_terminal() {
    let s = Sandbox::seeded();
    let q = post_lead(&s, "question", &asking_body("merge", false)).message_id();
    let qs = q.to_string();
    let before = counts(&s);
    let cases: &[&[&str]] = &[
        &["--approve", "merge"],
        &["--approve", "pr"],
        &["--approve", "discard"],
        &["--approve", "install"],
        &["--approve", "merge,install"],
        &["--approve", "pr", "--approve", "merge"],
        &["--wait-ok"],
        &["--approve", "merge", "--wait-ok"],
    ];
    for extra in cases {
        let o = run(ui(&s).args(["post", "answer", &qs]).args(*extra), Some("A"));
        o.fails(15);
        assert_eq!(counts(&s), before, "{extra:?}");
        // the banto's terminal (same HC_TERMINAL_ID) with BANTO_ROLE=ui is the ui
        let o = run(
            s.as_ui(&mut s.banto())
                .args(["post", "answer", &qs])
                .args(*extra),
            Some("A"),
        );
        o.fails(15);
        assert_eq!(counts(&s), before, "{extra:?}");
    }
    // the banto's approval as before
    s.approve_button(JOB);
    run(
        s.banto()
            .args(["post", "answer", &qs, "--approve", "merge"]),
        Some("A"),
    )
    .ok();
}

#[test]
fn ui_is_refused_for_other_writes_and_inbox() {
    let s = Sandbox::seeded();
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    let unread = || -> i64 {
        s.db()
            .query_row(
                "SELECT count(*) FROM messages WHERE read_at IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    let before = (counts(&s), unread());
    let qs = q.to_string();
    let cases: &[&[&str]] = &[
        &["post", "request", JOB],
        &["post", "stop", JOB],
        &["done", &qs],
        &["inbox"],
        &["start", "--project", "p", "--kind", "scratch", "x", "x-x"],
        &[
            "queue",
            "add",
            "--project",
            "p",
            "--kind",
            "scratch",
            "x",
            "x-x",
        ],
    ];
    for args in cases {
        let o = run(ui(&s).args(*args), Some("body"));
        o.fails(3);
        assert!(
            o.stderr.contains(
                "the ui role can run only bnt post answer (without --approve and --wait-ok), bnt ask answer, bnt perm answer, pause, resume, bnt go off, bnt reopen <job> (a lead that does not run) and bnt backlog keep, drop, hold and unhold"
            ),
            "{args:?}: {}",
            o.stderr
        );
        assert_eq!((counts(&s), unread()), before, "{args:?}");
    }
}

/// Ledger asks: the ui's `ask answer` writes the answer; the same answer is a rerun, a second one with other content is
/// exit 7 and the answer stays. The banto's `ask answer` is exit 3 (only the ui answers).
#[test]
fn ui_answers_ask_once_and_banto_cannot() {
    let s = Sandbox::seeded();
    s.db()
        .execute(
            r#"INSERT INTO asks(at, job, asker, questions, state) VALUES (1, ?1, 'banto',
               '[{"question":"q1","header":"","options":[{"label":"A","description":""},{"label":"B","description":""}],"recommend_index":1,"multi_select":false}]',
               'open')"#,
            [JOB],
        )
        .unwrap();
    let row = |s: &Sandbox| -> (String, Option<String>) {
        s.db()
            .query_row("SELECT state, answers FROM asks WHERE id=1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap()
    };
    run(
        s.banto().args(["ask", "answer", "a1", "--choice", "1=1"]),
        None,
    )
    .fails(3);
    assert_eq!(row(&s), ("open".into(), None));
    let picked = (
        "answered".to_string(),
        Some(r#"[{"question":"q1","answer":"B"}]"#.to_string()),
    );
    run(
        ui(&s).args(["ask", "answer", "a1", "--choice", "1=2"]),
        None,
    )
    .ok();
    assert_eq!(row(&s), picked);
    run(
        ui(&s).args(["ask", "answer", "a1", "--choice", "1=2"]),
        None,
    )
    .ok();
    run(
        ui(&s).args(["ask", "answer", "a1", "--choice", "1=1"]),
        None,
    )
    .fails(7);
    assert_eq!(row(&s), picked);
}

/// The banto's `post answer` to a question with an answered ask on it that the banto has not read is refused (exit 5,
/// nothing posted); after its `bnt inbox` read the user's answer, the same post answer passes (spec/Wake.qnt
/// BantoAnswer, NoLostAskAnswer).
#[test]
fn banto_answer_waits_for_the_read_of_an_answered_ask() {
    let s = Sandbox::seeded();
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    s.db()
        .execute(
            r#"INSERT INTO asks(at, job, ref, asker, questions, state) VALUES (1, ?1, ?2, 'banto',
               '[{"question":"which?","header":"","options":[{"label":"A","description":""},{"label":"B","description":""}],"recommend_index":1,"multi_select":false}]',
               'open')"#,
            rusqlite::params![JOB, q],
        )
        .unwrap();
    run(
        ui(&s).args(["ask", "answer", "a1", "--choice", "1=2"]),
        None,
    )
    .ok();
    let answers = |s: &Sandbox| -> i64 {
        s.db()
            .query_row(
                "SELECT count(*) FROM messages WHERE kind='answer' AND ref=?1",
                [q],
                |r| r.get(0),
            )
            .unwrap()
    };
    let qs = q.to_string();
    run(s.banto().args(["post", "answer", &qs]), Some("take A")).fails(5);
    assert_eq!(answers(&s), 0);
    run(s.banto().arg("inbox"), None).ok();
    run(s.banto().args(["post", "answer", &qs]), Some("take B")).ok();
    assert_eq!(answers(&s), 1);
}

#[test]
fn ui_can_read_and_rerun_same_is_same_message_and_different_is_exit_7() {
    let s = Sandbox::seeded();
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    // the ui can read (version, status --json, show, events --json)
    run(ui(&s).arg("version"), None).ok();
    let o = run(ui(&s).args(["status", "--json"]), None);
    o.ok();
    assert!(o.stdout.contains(JOB), "{}", o.stdout);
    let o = run(ui(&s).args(["show", JOB]), None);
    o.ok();
    assert!(
        o.stdout.contains(&format!("=== {q} question")),
        "{}",
        o.stdout
    );
    run(ui(&s).args(["show", &q.to_string()]), None).ok();
    let o = run(ui(&s).args(["events", "--json"]), None);
    o.ok();
    assert!(o.stdout.contains("\"post\""), "{}", o.stdout);
    let qs = q.to_string();
    let a = run(ui(&s).args(["post", "answer", &qs]), Some("A"));
    a.ok();
    let b = run(ui(&s).args(["post", "answer", &qs]), Some("A"));
    b.ok();
    assert_eq!(a.message_id(), b.message_id());
    assert!(b.stdout.contains("Rerun: same as before"), "{}", b.stdout);
    let c = run(ui(&s).args(["post", "answer", &qs]), Some("B"));
    c.fails(7);
    assert!(
        c.stderr
            .contains(&format!("last result: {}", a.message_id())),
        "{}",
        c.stderr
    );
    // a later answer from the banto with other content is ALREADY too (the ui's answer counts as the first)
    run(s.banto().args(["post", "answer", &qs]), Some("C")).fails(7);
}

// ---- post answer --json ----
//
// The reason words (the same list as the reasons in src/error.rs):
// posted (posted=true): delivered, waiting, busy, already-read (notified=true), working, draft, deferred (exit 0,
//   notified=false), blocked (exit 10), term-down, no-term (exit 6)
// not posted (posted=false, message=null): job-held, job-done (exit 6), answered, superseded, message-done (exit 7),
//   no-message, not-answerable, needs-approval (exit 15), choice-mismatch (exit 5), usage, context, guard, too-large,
//   full, lock, internal, error

const ANSWER_JSON_KEYS: [&str; 8] = [
    "generated_at",
    "json",
    "message",
    "notice",
    "notified",
    "posted",
    "reason",
    "schema",
];

/// Checks that stdout is one JSON object with the fixed set of keys, and returns it.
fn answer_json(o: &Out) -> serde_json::Value {
    let lines: Vec<&str> = o.stdout.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 1, "only one JSON line: {}", o.stdout);
    assert!(!o.stdout.contains(names::POSTED_MARK), "{}", o.stdout);
    assert!(!o.stdout.contains("Delivery:"), "{}", o.stdout);
    let v: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ANSWER_JSON_KEYS);
    assert_eq!(v["json"], 4);
    assert!(v["schema"].is_string(), "{v}");
    assert!(v["generated_at"].is_i64(), "{v}");
    v
}

/// Pins (posted, notified, message, reason).
fn assert_answer(
    v: &serde_json::Value,
    posted: bool,
    notified: bool,
    message: Option<i64>,
    reason: &str,
) {
    assert_eq!(v["posted"], posted, "{v}");
    assert_eq!(v["notified"], notified, "{v}");
    assert_eq!(v["message"], serde_json::json!(message), "{v}");
    assert_eq!(v["reason"], reason, "{v}");
}

fn last_answer_id(s: &Sandbox) -> i64 {
    s.db()
        .query_row(
            "SELECT max(id) FROM messages WHERE kind='answer'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

/// Runs the same scene in two Sandboxes, with and without --json, checks the exit codes match and returns the --json one.
fn both(
    setup: impl Fn(&Sandbox) -> i64,
    answer: impl Fn(&Sandbox, &str, bool) -> Out,
    code: i32,
) -> (Sandbox, serde_json::Value) {
    let plain = Sandbox::seeded();
    let q = setup(&plain);
    let o = answer(&plain, &q.to_string(), false);
    assert_eq!(o.code, code, "without --json: {} {}", o.stdout, o.stderr);
    assert!(!o.stdout.trim_start().starts_with('{'), "{}", o.stdout);
    let s = Sandbox::seeded();
    let q = setup(&s);
    let o = answer(&s, &q.to_string(), true);
    assert_eq!(o.code, code, "--json: {} {}", o.stdout, o.stderr);
    let v = answer_json(&o);
    (s, v)
}

fn ui_answer(s: &Sandbox, id: &str, json: bool) -> Out {
    let mut c = ui(s);
    c.args(["post", "answer", id]);
    if json {
        c.arg("--json");
    }
    run(s.with_hc(&mut c), Some("with Plan A"))
}

fn question_with_hc(st: &'static str) -> impl Fn(&Sandbox) -> i64 {
    move |s: &Sandbox| {
        s.hc();
        s.set_status(LEAD_TERM, st);
        post_lead(s, "question", &decisions_body(1, false)).message_id()
    }
}

/// A body with two decisions (1 has "- Approval: none", 2 has the line `approve2`); `history` adds the history section of a final.
fn approve_decisions_body(approve2: &str, history: bool) -> String {
    let mut s = String::from("Background\n\n");
    s.push_str("## Decision 1: Title1\n- Decide: what\n- Options: Plan A / Plan B\n- Recommend: Plan A\n- Why: fast\n- If not chosen: go with Plan A\n- Approval: none (answer in text)\n\n");
    s.push_str(&format!(
        "## Decision 2: Title2\n- Decide: what\n- Options: merge / do not\n- Recommend: merge\n- Why: tests passed\n- If not chosen: it stops\n{approve2}\n"
    ));
    if history {
        s.push_str("## Work\n- changed a thing\n\n## Checks\n- ran the tests\n\n## History\ntests passed\n");
    }
    s
}

#[test]
fn ui_answer_refused_when_decision_needs_approval() {
    for kind in ["question", "final"] {
        let s = Sandbox::seeded();
        s.hc();
        s.set_status(LEAD_TERM, "done");
        let q = post_lead(
            &s,
            kind,
            &approve_decisions_body("- Approval: merge", kind == "final"),
        )
        .message_id();
        let qs = q.to_string();
        let before = counts(&s);
        // for people: exit 15 (not 3) and that the banto answers with --approve
        let o = run(
            s.with_hc(ui(&s).args(["post", "answer", &qs, "--choice", "1=1"])),
            Some("with Plan A"),
        );
        o.fails(15);
        assert!(
            o.stderr.contains("post answer") && o.stderr.contains("--approve"),
            "{kind}: {}",
            o.stderr
        );
        // --json: not posted, reason needs-approval
        let o = ui_answer(&s, &qs, true);
        assert_eq!(o.code, 15, "{kind}: {} {}", o.stdout, o.stderr);
        assert_answer(&answer_json(&o), false, false, None, "needs-approval");
        // nothing written, the message stays open
        assert_eq!(counts(&s), before, "{kind}");
        assert!(
            message_col::<Option<i64>>(&s, q, "done_at").is_none(),
            "{kind}"
        );
        assert!(s.sent().is_empty(), "{kind}: {:?}", s.sent());
        // the banto's answer with --approve passes
        s.approve_button(JOB);
        let o = run(
            s.with_hc(
                s.banto()
                    .args(["post", "answer", &qs, "--approve", "merge", "--no-wait"]),
            ),
            Some("merge it"),
        );
        o.ok();
        assert_eq!(message_col::<String>(&s, o.message_id(), "sender"), "banto");
        assert!(
            message_col::<Option<i64>>(&s, q, "done_at").is_some(),
            "{kind}"
        );
    }
    // a message whose decisions need no approval ("none") can still be answered by the ui
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "done");
    let q = post_lead(
        &s,
        "question",
        &approve_decisions_body("- Approval: none", false),
    )
    .message_id();
    let o = ui_answer(&s, &q.to_string(), true);
    o.ok();
    assert_eq!(answer_json(&o)["posted"], true);
}

#[test]
fn answer_json_exit_0_delivered_as_ui() {
    let (s, v) = both(question_with_hc("done"), ui_answer, 0);
    let a = last_answer_id(&s);
    assert_answer(&v, true, true, Some(a), "delivered");
    assert_eq!(message_col::<String>(&s, a, "sender"), "ui");
    assert_eq!(s.sent().len(), 1);
}

#[test]
fn answer_json_rerun_decisions_at_first_answer() {
    let s = Sandbox::seeded();
    s.hc();
    s.set_status(LEAD_TERM, "done");
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    let qs = q.to_string();
    let a = ui_answer(&s, &qs, true);
    a.ok();
    let first = answer_json(&a)["message"].as_i64().unwrap();
    let b = ui_answer(&s, &qs, true);
    b.ok();
    let v = answer_json(&b);
    assert_eq!(v["posted"], true, "{v}");
    assert_eq!(v["message"], first, "{v}");
}

#[test]
fn answer_json_exit_6_term_down_is_posted_not_notified() {
    let (s, v) = both(question_with_hc("finished"), ui_answer, 6);
    assert_answer(&v, true, false, Some(last_answer_id(&s)), "term-down");
    assert!(s.sent().is_empty());
}

#[test]
fn answer_json_exit_6_held_or_done_job_is_not_posted() {
    for (state, reason) in [("held", "job-held"), ("done", "job-done")] {
        let setup = move |s: &Sandbox| {
            let q = question_with_hc("done")(s);
            s.db().execute("UPDATE jobs SET state=?1", [state]).unwrap();
            q
        };
        let (s, v) = both(setup, ui_answer, 6);
        assert_answer(&v, false, false, None, reason);
        let n: i64 = s
            .db()
            .query_row(
                "SELECT count(*) FROM messages WHERE kind='answer'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0, "{state}");
    }
}

#[test]
fn answer_json_exit_10_blocked() {
    let (s, v) = both(question_with_hc("blocked"), ui_answer, 10);
    assert_answer(&v, true, false, Some(last_answer_id(&s)), "blocked");
}

#[test]
fn answer_json_exit_7_answered_superseded_message_done() {
    // a second one with other content
    let answered = |s: &Sandbox| {
        let q = question_with_hc("done")(s);
        ui_answer(s, &q.to_string(), false).ok();
        q
    };
    let other = |s: &Sandbox, id: &str, json: bool| {
        let mut c = ui(s);
        c.args(["post", "answer", id]);
        if json {
            c.arg("--json");
        }
        run(s.with_hc(&mut c), Some("B after all"))
    };
    let (_, v) = both(answered, other, 7);
    assert_answer(&v, false, false, None, "answered");

    // superseded (a final whose lead read a later request)
    let superseded = |s: &Sandbox| {
        let f = post_lead(s, "final", &decisions_body(1, true)).message_id();
        run(
            s.banto().args(["post", "request", "demox"]),
            Some("this first"),
        )
        .ok();
        lead_inbox(s);
        f
    };
    let (_, v) = both(superseded, ui_answer, 7);
    assert_answer(&v, false, false, None, "superseded");

    // done without an answer
    let done = |s: &Sandbox| {
        let q = post_lead(s, "question", &decisions_body(1, false)).message_id();
        banto_inbox(s);
        run(s.banto().args(["done", &q.to_string()]), None).ok();
        q
    };
    let (_, v) = both(done, ui_answer, 7);
    assert_answer(&v, false, false, None, "message-done");
}

#[test]
fn answer_json_exit_15_no_message_or_not_answerable() {
    let (_, v) = both(|_| 999, ui_answer, 15);
    assert_answer(&v, false, false, None, "no-message");
    let info = |s: &Sandbox| post_lead(s, "info", "note").message_id();
    let (_, v) = both(info, ui_answer, 15);
    assert_answer(&v, false, false, None, "not-answerable");
}

#[test]
fn answer_json_other_failures_keep_code_and_give_reason() {
    let s = Sandbox::seeded();
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    let qs = q.to_string();
    // a usage error (an ID that is not a number) prints one JSON even before the ledger opens
    let o = run(ui(&s).args(["post", "answer", "abc", "--json"]), Some("x"));
    o.fails(2);
    assert_answer(&answer_json(&o), false, false, None, "usage");
    // --approve from the ui is exit 15, ui-grant
    let o = run(
        ui(&s).args(["post", "answer", &qs, "--approve", "merge", "--json"]),
        Some("x"),
    );
    o.fails(15);
    assert_answer(&answer_json(&o), false, false, None, "ui-grant");
    // --choice does not match the decisions
    let o = run(
        ui(&s).args(["post", "answer", &qs, "--choice", "1=9", "--json"]),
        Some("x"),
    );
    o.fails(5);
    assert_answer(&answer_json(&o), false, false, None, "choice-mismatch");
}

/// Makes the Command of the role that runs it.
type Who = fn(&Sandbox) -> std::process::Command;

#[test]
fn json_is_only_for_post_answer() {
    let s = Sandbox::seeded();
    let cases: [(Who, &[&str]); 6] = [
        (|s| s.lead(), &["question"]),
        (|s| s.lead(), &["info"]),
        (|s| s.lead(), &["final"]),
        (|s| s.banto(), &["request", "demox"]),
        (|s| s.banto(), &["stop", "demox"]),
        (|s| s.lead(), &["rework", "t1"]),
    ];
    for (cmd, args) in cases {
        let o = run(cmd(&s).arg("post").args(args).arg("--json"), Some("x"));
        o.fails(2);
        assert!(
            o.stderr
                .contains(&format!("{}run it without --json", names::FIX_MARK)),
            "{args:?}: {}",
            o.stderr
        );
        assert!(o.stdout.is_empty(), "{args:?}: {}", o.stdout);
    }
    let n: i64 = s
        .db()
        .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

// ---------------------------------------------------------------- withdraw

/// The withdraw rows of events (actor and data).
fn withdraw_events(s: &Sandbox) -> Vec<(String, serde_json::Value)> {
    let db = s.db();
    let mut st = db
        .prepare("SELECT actor, data FROM events WHERE ev='withdraw' ORDER BY seq")
        .unwrap();
    st.query_map([], |r| {
        let d: String = r.get(1)?;
        Ok((r.get(0)?, serde_json::from_str(&d).unwrap()))
    })
    .unwrap()
    .collect::<rusqlite::Result<Vec<_>>>()
    .unwrap()
}

/// Adds a job and writes a message of that job straight into the ledger.
fn insert_message_in(s: &Sandbox, job: &str, kind: &str, sender: &str, recipient: &str) -> i64 {
    let db = s.db();
    db.execute(
        "INSERT INTO messages(job, kind, sender, recipient, body, created_at) VALUES (?1, ?2, ?3, ?4, 'content', ?5)",
        rusqlite::params![job, kind, sender, recipient, banto_cli::timefmt::now_ms()],
    )
    .unwrap();
    db.last_insert_rowid()
}

#[test]
fn lead_withdraws_own_rework_and_events_record_it() {
    let s = Sandbox::seeded();
    let id = s.insert_message("rework", "lead", "worker:t1", "fix it");
    let o = run(
        s.lead().args([
            "withdraw",
            &id.to_string(),
            "--reason",
            "already in the report",
        ]),
        None,
    );
    o.ok();
    assert!(o.stdout.contains("withdrawn ("), "{}", o.stdout);
    assert_eq!(message_col::<i64>(&s, id, "superseded"), 1);
    assert!(message_col::<Option<i64>>(&s, id, "done_at").is_some());
    let ev = withdraw_events(&s);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0].0, "lead");
    assert_eq!(ev[0].1["op"], "withdraw");
    assert_eq!(ev[0].1["message"], id);
    assert_eq!(ev[0].1["reason"], "already in the report");
    // a withdrawn message does not show in the worker's inbox
    s.bind(
        JOB,
        "worker",
        Some("t1"),
        "bind-worker-t1",
        Some("session-worker-t1"),
    );
    let o = run(
        s.worker("t1", "bind-worker-t1", "session-worker-t1")
            .arg("inbox"),
        None,
    );
    o.ok();
    assert!(!o.stdout.contains("fix it"), "{}", o.stdout);
    // a second time does nothing (exit 0, no events added)
    let o = run(s.lead().args(["withdraw", &id.to_string()]), None);
    o.ok();
    assert!(o.stdout.contains("already withdrawn"), "{}", o.stdout);
    assert_eq!(withdraw_events(&s).len(), 1);
}

#[test]
fn withdraw_refuses_other_roles_and_others_message() {
    let s = Sandbox::seeded();
    s.seed_job("20261116-other-y", "active");
    let mine = s.insert_message("rework", "lead", "worker:t1", "fix it");
    let from_banto = s.insert_message("request", "banto", "lead", "do it");
    let other_job = insert_message_in(&s, "20261116-other-y", "rework", "lead", "worker:t1");
    s.bind(
        JOB,
        "worker",
        Some("t1"),
        "bind-worker-t1",
        Some("session-worker-t1"),
    );
    // a worker, the ui and no role cannot run it (exit 3)
    run(
        s.worker("t1", "bind-worker-t1", "session-worker-t1")
            .args(["withdraw", &mine.to_string()]),
        None,
    )
    .fails(3);
    run(ui(&s).args(["withdraw", &mine.to_string()]), None).fails(3);
    run(s.cmd().args(["withdraw", &mine.to_string()]), None).fails(3);
    // a lead: messages the banto sent and messages of other jobs are refused (exit 15)
    let o = run(s.lead().args(["withdraw", &from_banto.to_string()]), None);
    o.fails(15);
    assert_eq!(message_col::<i64>(&s, from_banto, "superseded"), 0);
    run(s.lead().args(["withdraw", &other_job.to_string()]), None).fails(15);
    // a message that does not exist (exit 15), a wrong ID (exit 2)
    run(s.lead().args(["withdraw", "99999"]), None).fails(15);
    run(s.lead().args(["withdraw", "x"]), None).fails(2);
    run(s.lead().arg("withdraw"), None).fails(2);
    assert!(
        withdraw_events(&s).is_empty(),
        "nothing is written on a refusal"
    );
    for id in [mine, from_banto, other_job] {
        assert_eq!(message_col::<i64>(&s, id, "superseded"), 0);
    }
}

#[test]
fn banto_withdraws_unread_worker_message_of_any_job_and_own_message() {
    let s = Sandbox::seeded();
    s.seed_job("20261116-other-y", "active");
    // to a worker of another job (unread, sent by the lead)
    let other = insert_message_in(&s, "20261116-other-y", "rework", "lead", "worker:plan");
    let o = run(s.banto().args(["withdraw", &other.to_string()]), None);
    o.ok();
    assert_eq!(message_col::<i64>(&s, other, "superseded"), 1);
    let ev = withdraw_events(&s);
    assert_eq!(ev[0].0, "banto");
    assert_eq!(ev[0].1["message"], other);
    assert!(ev[0].1["reason"].is_null());
    // to a reviewer too
    let reviewer = s.insert_message("rework", "lead", "reviewer:t1", "look again");
    run(s.banto().args(["withdraw", &reviewer.to_string()]), None).ok();
    // its own unread request
    let request = s.insert_message("request", "banto", "lead", "do it");
    run(s.banto().args(["withdraw", &request.to_string()]), None).ok();
    assert_eq!(message_col::<i64>(&s, request, "superseded"), 1);
    // a message the worker read, and a worker's report to the lead (not sent by itself), are refused
    let read = s.insert_message("rework", "lead", "worker:t1", "read");
    s.db()
        .execute(
            "UPDATE messages SET read_at=1 WHERE id=?1",
            rusqlite::params![read],
        )
        .unwrap();
    run(s.banto().args(["withdraw", &read.to_string()]), None).fails(15);
    let rep = s.insert_message("report", "worker:t1", "lead", "STATUS: DONE");
    run(s.banto().args(["withdraw", &rep.to_string()]), None).fails(15);
}

#[test]
fn withdraw_refuses_closed_message_with_exit_7() {
    let s = Sandbox::seeded();
    // the banto read the lead's info and marked it done
    let id = post_lead(&s, "info", "note").message_id();
    banto_inbox(&s);
    run(s.banto().args(["done", &id.to_string()]), None).ok();
    let o = run(s.lead().args(["withdraw", &id.to_string()]), None);
    o.fails(7);
    assert!(o.stderr.contains("already closed"), "{}", o.stderr);
    assert_eq!(message_col::<i64>(&s, id, "superseded"), 0);
}

#[test]
fn withdrawn_question_is_not_unanswered_and_answer_is_superseded() {
    let s = Sandbox::seeded();
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    // the lead can withdraw even after the banto read it (still unanswered)
    banto_inbox(&s);
    let st = |s: &Sandbox| {
        let o = run(s.banto().args(["status", "--json", "--no-hc"]), None);
        o.ok();
        serde_json::from_str::<serde_json::Value>(&o.stdout).unwrap()
    };
    let v = st(&s);
    assert_eq!(v["jobs"][0]["unanswered"], 1, "{v}");
    run(s.lead().args(["withdraw", &q.to_string()]), None).ok();
    let v = st(&s);
    assert_eq!(v["jobs"][0]["unanswered"], 0, "{v}");
    assert!(
        v["open_messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["id"] != q),
        "{v}"
    );
    let o = run(
        s.banto().args(["post", "answer", &q.to_string(), "--json"]),
        Some("with A"),
    );
    o.fails(7);
    let v: serde_json::Value = serde_json::from_str(&o.stdout).unwrap();
    assert_eq!(v["reason"], "superseded", "{v}");
}

#[test]
fn withdrawn_message_is_not_undelivered_in_status_or_show() {
    let s = Sandbox::seeded();
    let old = banto_cli::timefmt::now_ms() - 62 * 60_000;
    let id = s.insert_message_at("rework", "lead", "worker:t1", "fix it", old);
    let st = |s: &Sandbox| {
        let o = run(s.banto().args(["status", "--json", "--no-hc"]), None);
        o.ok();
        serde_json::from_str::<serde_json::Value>(&o.stdout).unwrap()
    };
    let v = st(&s);
    assert_eq!(v["jobs"][0]["undelivered"], 1, "{v}");
    let text = run(s.banto().args(["status", "--no-hc"]), None);
    assert!(text.stdout.contains("undelivered"), "{}", text.stdout);
    run(s.banto().args(["withdraw", &id.to_string()]), None).ok();
    let v = st(&s);
    assert_eq!(v["jobs"][0]["undelivered"], 0, "{v}");
    assert!(v["jobs"][0]["oldest_undelivered"].is_null(), "{v}");
    let text = run(s.banto().args(["status", "--no-hc"]), None);
    text.ok();
    assert!(!text.stdout.contains("undelivered"), "{}", text.stdout);
    let show = run(s.banto().args(["show", JOB, "--no-hc"]), None);
    show.ok();
    assert!(!show.stdout.contains("undelivered"), "{}", show.stdout);
}

// ---- checks of the banto's answer ----

/// A body with one decision per item of `pts`: (the options text, the "- Approval:" line or empty).
fn guard_decisions_body(pts: &[(&str, &str)]) -> String {
    let mut s = String::from("Background\n\n");
    for (i, (opts, approve)) in pts.iter().enumerate() {
        let n = i + 1;
        s.push_str(&format!(
            "## Decision {n}: Title{n}\n- Decide: what\n- Options: {opts}\n- Recommend: A\n- Why: fast\n- If not chosen: go with A\n{approve}\n"
        ));
    }
    s
}

fn banto_answer(s: &Sandbox, id: i64, args: &[&str]) -> Out {
    let id = id.to_string();
    let mut c = s.banto();
    c.args(["post", "answer", &id]).args(args);
    run(&mut c, Some("go on"))
}

/// When the chosen option's text has `--approve X` and the answer's --approve lacks X, it is exit 15,
/// answer-needs-approval, and nothing is posted; the fix is to run it again with --approve X. With it, it passes; an
/// option that needs no approval passes without --approve.
#[test]
fn answer_refused_when_chosen_option_needs_approve() {
    let s = Sandbox::seeded();
    let body = guard_decisions_body(&[("A) merge `--approve merge` / B) wait", "")]);
    let q = post_lead(&s, "question", &body).message_id();
    let before = counts(&s);
    let o = banto_answer(&s, q, &["--choice", "1=1"]);
    o.fails(15);
    assert!(
        o.stderr.contains("run it again with --approve merge ("),
        "{}",
        o.stderr
    );
    assert_eq!(counts(&s), before, "nothing is written on a refusal");
    let j = banto_answer(&s, q, &["--choice", "1=1", "--json"]);
    j.fails(15);
    assert_answer(
        &answer_json(&j),
        false,
        false,
        None,
        "answer-needs-approval",
    );
    // with it, it passes
    s.approve_button(JOB);
    let a = banto_answer(&s, q, &["--choice", "1=1", "--approve", "merge"]);
    a.ok();
    assert!(!a.stderr.contains("Warning"), "{}", a.stderr);
    // an option that needs no approval passes without --approve
    let q2 = post_lead(&s, "question", &body).message_id();
    banto_answer(&s, q2, &["--choice", "1=2"]).ok();
}

/// Over several decisions and kinds, the fix shows the whole --approve with the missing kinds added. A choice that needs
/// discard together with another kind cannot be met by --approve, so the fix asks to look at --choice again instead.
#[test]
fn answer_needs_approve_over_decisions_and_discard_alone() {
    let s = Sandbox::seeded();
    let body = guard_decisions_body(&[
        ("A --approve merge / B wait", ""),
        ("A install --approve install / B do not", ""),
    ]);
    let q = post_lead(&s, "question", &body).message_id();
    let o = banto_answer(&s, q, &["--choice", "1=1,2=1", "--approve", "merge"]);
    o.fails(15);
    assert!(
        o.stderr
            .contains("run it again with --approve merge,install"),
        "{}",
        o.stderr
    );
    s.approve_button(JOB);
    banto_answer(
        &s,
        q,
        &["--choice", "1=1,2=1", "--approve", "install,merge"],
    )
    .ok();

    let body = guard_decisions_body(&[
        ("A discard --approve discard / B keep", ""),
        ("A --approve merge / B wait", ""),
    ]);
    let q = post_lead(&s, "question", &body).message_id();
    let o = banto_answer(&s, q, &["--choice", "1=1,2=1", "--approve", "discard"]);
    o.fails(15);
    assert!(o.stderr.contains("discard"), "{}", o.stderr);
    assert!(o.stderr.contains("--choice"), "{}", o.stderr);
    assert!(
        !o.stderr.contains("run it again with --approve"),
        "{}",
        o.stderr
    );
    // choosing only the discarding one passes with discard alone
    s.approve_button(JOB);
    banto_answer(&s, q, &["--choice", "1=1,2=2", "--approve", "discard"]).ok();
}

/// A missing kind that is only in "- Approval:" (not in the option text) gives one warning on stderr, exit 0, and the answer goes in.
#[test]
fn answer_warns_when_only_decision_approve_is_missing() {
    let s = Sandbox::seeded();
    let body = guard_decisions_body(&[("A install / B do not", "- Approval: install")]);
    let q = post_lead(&s, "question", &body).message_id();
    let o = banto_answer(&s, q, &["--choice", "1=1"]);
    o.ok();
    let warns: Vec<&str> = o.stderr.lines().filter(|l| l.contains("Warning")).collect();
    assert_eq!(warns.len(), 1, "{}", o.stderr);
    assert!(warns[0].contains("install"), "{}", o.stderr);
    assert!(message_col::<Option<i64>>(&s, q, "done_at").is_some());
    // no warning when it is given
    let q2 = post_lead(&s, "question", &body).message_id();
    s.approve_button(JOB);
    let o = banto_answer(&s, q2, &["--choice", "1=1", "--approve", "install"]);
    o.ok();
    assert!(!o.stderr.contains("Warning"), "{}", o.stderr);
}

/// The ui's answer is not checked this way (it can answer a decision with "Approval: none" whose options have --approve).
#[test]
fn ui_answer_is_not_checked_for_option_approve() {
    let s = Sandbox::seeded();
    let body = guard_decisions_body(&[("A --approve merge / B wait", "- Approval: none")]);
    let q = post_lead(&s, "question", &body).message_id();
    run(
        ui(&s).args(["post", "answer", &q.to_string(), "--choice", "1=1"]),
        Some("with A"),
    )
    .ok();
}

/// An info whose first line is `Declare:` cannot be done before an answer (exit 5 with a fix); after the answer it is
/// closed. An info without `Declare:` can be done as before.
#[test]
fn declare_info_needs_answer_before_done() {
    let s = Sandbox::seeded();
    let d = post_lead(&s, "info", "\n  Declare: demox paths src/x\nBefore: none\n").message_id();
    let i = post_lead(&s, "info", "Note: Declare: is not first").message_id();
    banto_inbox(&s);
    let o = run(s.banto().args(["done", &d.to_string()]), None);
    o.fails(5);
    assert!(o.stderr.contains("post answer"), "{}", o.stderr);
    assert!(o.stderr.contains("continue"), "{}", o.stderr);
    assert_eq!(message_col::<Option<i64>>(&s, d, "done_at"), None);
    // giving it together with an info that is not a declaration does nothing
    run(
        s.banto().args(["done", &i.to_string(), &d.to_string()]),
        None,
    )
    .fails(5);
    assert_eq!(message_col::<Option<i64>>(&s, i, "done_at"), None);
    run(s.banto().args(["done", &i.to_string()]), None).ok();
    // answering closes it
    let a = run(
        s.banto().args(["post", "answer", &d.to_string()]),
        Some("continue"),
    );
    a.ok();
    assert!(message_col::<Option<i64>>(&s, d, "done_at").is_some());
    let o = run(s.banto().args(["done", &d.to_string()]), None);
    o.ok();
    assert!(o.stdout.contains("already done"), "{}", o.stdout);
}

// ---- ask-delete: a person deletes; bnt only builds the question ----

const ASKDEL_WORKER_BIND: &str = "bind-worker-ad";
const ASKDEL_WORKER_SID: &str = "session-worker-ad";

/// A box with a job, its lead, the banto and a bound worker ad. Returns the folder to delete (with two entries).
fn askdel_sandbox() -> (Sandbox, std::path::PathBuf) {
    let s = Sandbox::seeded();
    s.bind(
        JOB,
        "worker",
        Some("ad"),
        ASKDEL_WORKER_BIND,
        Some(ASKDEL_WORKER_SID),
    );
    let target = s.dir.join("junk").join("old copy");
    std::fs::create_dir_all(target.join("sub")).unwrap();
    std::fs::write(target.join("a.bin"), vec![0u8; 64 * 1024]).unwrap();
    std::fs::write(target.join("sub").join("b.txt"), "b").unwrap();
    (s, target)
}

fn ask_delete(c: &mut std::process::Command, args: &[&str]) -> Out {
    run(c.arg("ask-delete").args(args), None)
}

fn last_banto_question(s: &Sandbox) -> (i64, String, String) {
    s.db()
        .query_row(
            "SELECT id, sender, body FROM messages WHERE kind='question' AND recipient='banto' ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
}

fn askdel_events(s: &Sandbox) -> i64 {
    s.db()
        .query_row(
            "SELECT count(*) FROM events WHERE ev=?1",
            [banto_cli::names::ASK_DELETE_EVENT],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn ask_delete_by_worker_posts_question_with_block_and_keeps_path() {
    let (s, target) = askdel_sandbox();
    let o = ask_delete(
        &mut s.worker("ad", ASKDEL_WORKER_BIND, ASKDEL_WORKER_SID),
        &[
            target.to_str().unwrap(),
            "--why",
            "left over from the orca copy",
        ],
    );
    o.ok();
    let id = o.message_id();
    let (qid, sender, body) = last_banto_question(&s);
    assert_eq!(id, qid);
    // the answer goes back to the lead (the worker may end first); the body names the role that asked
    assert_eq!(sender, "lead");
    let abs = std::fs::canonicalize(&target).unwrap();
    let line = format!("rm -rf -- '{}'", abs.display());
    assert!(body.lines().any(|l| l == line), "{body}");
    assert!(body.contains("left over from the orca copy"), "{body}");
    assert!(body.contains("worker (task ad)"), "{body}");
    assert!(body.contains(JOB), "{body}");
    assert!(body.contains("total"), "{body}");
    assert!(body.contains("KiB"), "{body}");
    // the decision field names the path itself (the inbox and AskUserQuestion show only the fields, not the block)
    let decide = body
        .lines()
        .find(|l| l.starts_with("- Decide:"))
        .unwrap_or_else(|| panic!("{body}"));
    assert!(decide.contains(&abs.display().to_string()), "{body}");
    assert!(body.contains("- Approval: none"), "{body}");
    // it reads as a decision (answer can choose it)
    let pts: String = message_col(&s, id, "decisions");
    assert!(pts.contains("keep"), "{pts}");
    assert_eq!(askdel_events(&s), 1);
    // bnt does not delete
    assert!(target.join("a.bin").exists());
    assert!(target.join("sub").join("b.txt").exists());
    // the banto can choose A (no approval needed)
    run(
        s.banto()
            .args(["post", "answer", &id.to_string(), "--choice", "1=1"]),
        Some("the user deleted it"),
    )
    .ok();
    assert!(target.exists());
}

#[test]
fn ask_delete_by_lead_quotes_single_quote_in_path() {
    let (s, _) = askdel_sandbox();
    let odd = s.dir.join("it's here");
    std::fs::create_dir_all(&odd).unwrap();
    let o = ask_delete(
        &mut s.lead(),
        &[odd.to_str().unwrap(), "--why", "old state"],
    );
    o.ok();
    let (_, sender, body) = last_banto_question(&s);
    assert_eq!(sender, "lead");
    let abs = std::fs::canonicalize(&odd).unwrap();
    let quoted = abs.display().to_string().replace('\'', r"'\''");
    assert!(body.contains(&format!("rm -rf -- '{quoted}'")), "{body}");
    assert!(body.contains(r"it'\''s here"), "{body}");
    assert!(odd.exists());
}

#[test]
fn ask_delete_refuses_bad_arguments_and_posts_nothing() {
    let (s, target) = askdel_sandbox();
    let t = target.to_str().unwrap().to_string();
    let before = s.message_count();
    let worker = || s.worker("ad", ASKDEL_WORKER_BIND, ASKDEL_WORKER_SID);
    // --why missing or empty
    ask_delete(&mut worker(), &[&t]).fails(2);
    ask_delete(&mut worker(), &[&t, "--why", "  "]).fails(2);
    // no path
    ask_delete(&mut worker(), &["--why", "x"]).fails(2);
    // a path that does not exist (mixed with ones that do, nothing is queued)
    let missing = s.dir.join("nope");
    ask_delete(
        &mut worker(),
        &[&t, missing.to_str().unwrap(), "--why", "x"],
    )
    .fails(2);
    // HOME, its ancestors, / and the state root
    let home = s.dir.to_str().unwrap().to_string();
    let o = ask_delete(&mut worker(), &[&t, &home, "--why", "x"]);
    o.fails(2);
    assert!(o.stderr.contains("HOME"), "{}", o.stderr);
    let parent = s.dir.parent().unwrap().to_str().unwrap().to_string();
    ask_delete(&mut worker(), &[&parent, "--why", "x"]).fails(2);
    ask_delete(&mut worker(), &["/", "--why", "x"]).fails(2);
    let root = s.root();
    let o = ask_delete(&mut worker(), &[root.to_str().unwrap(), "--why", "x"]);
    o.fails(2);
    assert!(o.stderr.contains("state root"), "{}", o.stderr);
    assert_eq!(s.message_count(), before);
    assert_eq!(askdel_events(&s), 0);
    assert!(target.join("a.bin").exists());
    // the banto cannot run it
    ask_delete(&mut s.banto(), &[&t, "--why", "x"]).fails(3);
    assert_eq!(s.message_count(), before);
}

#[test]
fn ask_delete_refuses_main_worktree_of_the_repo() {
    let (s, _) = askdel_sandbox();
    let repo = s.dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .find(|d| d.join("git").is_file())
        .expect("git is on PATH");
    let path = format!("{}:/usr/bin:/bin", git.display());
    init_repo(&s.dir, &path, &repo, "main");
    let before = s.message_count();
    let o = ask_delete(
        s.lead().current_dir(&repo).env("PATH", &path),
        &[".", "--why", "x"],
    );
    o.fails(2);
    assert!(o.stderr.contains("main worktree"), "{}", o.stderr);
    assert_eq!(s.message_count(), before);
    assert!(repo.join(".git").exists());
}

// ---------------------------------------------------------------- what to tell the user

const HINT: &str = banto_cli::names::USER_HINT_LABEL;

/// The hint line after the heading of message `id` in the inbox output (None when there is none before the next heading).
fn hint_of(out: &str, id: i64) -> Option<String> {
    let head = format!("=== {id} ");
    let mut lines = out.lines().skip_while(|l| !l.starts_with(&head));
    lines.next()?;
    lines
        .take_while(|l| !l.starts_with("=== "))
        .find(|l| l.starts_with(HINT))
        .map(str::to_string)
}

/// Writes a PR URL and a carried approval (automerge carried) to the ledger, and an install ok line of this job to the
/// releases history under HOME (the job is the 8th column, as `bnt self install` writes it).
fn record_pr_install_carry(s: &Sandbox) {
    let db = s.db();
    db.execute(
        "UPDATE jobs SET pr_url='https://github.com/o/r/pull/9' WHERE name=?1",
        [JOB],
    )
    .unwrap();
    db.execute(
        "INSERT INTO events(at, job, actor, ev, data) VALUES (1, ?1, 'lead', 'automerge', ?2)",
        rusqlite::params![
            JOB,
            r#"{"op":"carry","via":"sync","carried":{"from":"aaaaaaaaaaaa1111","to":"bbbbbbbbbbbb2222","steps":["c"],"commits":3,"list":[]}}"#
        ],
    )
    .unwrap();
    let rel = s.dir.join(banto_cli::names::RELEASES_REL);
    std::fs::create_dir_all(&rel).unwrap();
    std::fs::write(
        rel.join(banto_cli::names::RELEASES_HISTORY),
        format!(
            "# at\tkind\tversion\tprevious\tresult\tSHA\tnote\tjob\n\
             2026-11-18T10:00\tinstall\tabc1234\told9999\tok\tabc1234ffffffffffffffffffffffffffffffff\tapproved 5\t{JOB}\n\
             2026-11-18T11:00\tinstall\tzzz0000\tabc1234\tok\tzzz0000ffffffffffffffffffffffffffffffff\tapproved 8\t20261116-other\n"
        ),
    )
    .unwrap();
}

/// The hint line goes under info, Decided: and final: PR, installed version and carried approval only when recorded
/// (else "no PR", and the rest left out). Not under question.
#[test]
fn inbox_shows_user_hint_for_info_decided_and_final_only() {
    let s = Sandbox::seeded();
    // without records
    let i = post_wake_info(&s, "Note: halfway done").message_id();
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    let o = banto_inbox(&s);
    let h = hint_of(&o.stdout, i).unwrap_or_else(|| panic!("{}", o.stdout));
    assert!(h.contains(&format!("job {JOB}")), "{h}");
    assert!(h.contains("no PR"), "{h}");
    assert!(!h.contains("installed"), "{h}");
    assert!(!h.contains("approval carried over"), "{h}");
    assert!(!h.contains("title"), "{h}");
    assert_eq!(hint_of(&o.stdout, q), None, "{}", o.stdout);
    // with records
    record_pr_install_carry(&s);
    let d = post_wake_info(&s, "\n Decided: name it foo\nOptions: foo and bar\n").message_id();
    let f = post_lead(&s, "final", &decisions_body(1, true)).message_id();
    let o = banto_inbox(&s);
    let h = hint_of(&o.stdout, d).unwrap_or_else(|| panic!("{}", o.stdout));
    assert!(h.contains("title name it foo"), "{h}");
    assert!(h.contains("PR https://github.com/o/r/pull/9"), "{h}");
    assert!(!h.contains("no PR"), "{h}");
    assert!(h.contains("installed abc1234"), "{h}");
    assert!(h.contains("previous old9999"), "{h}");
    assert!(
        !h.contains("zzz0000"),
        "does not pick the install of another job: {h}"
    );
    assert!(h.contains("approval carried over"), "{h}");
    assert!(h.contains("aaaaaaaaaa → bbbbbbbbbb"), "{h}");
    let h = hint_of(&o.stdout, f).unwrap_or_else(|| panic!("{}", o.stdout));
    assert!(h.contains("PR https://github.com/o/r/pull/9"), "{h}");
    assert!(!h.contains("title"), "{h}");
}

/// carried.how="diff" (carried by matching changed lines of the PR) shows the changed-line match, not the sync merge-ins.
#[test]
fn user_hint_carry_by_diff_shows_match_not_sync_steps() {
    let s = Sandbox::seeded();
    s.db()
        .execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (1, ?1, 'lead', 'automerge', ?2)",
            rusqlite::params![
                JOB,
                r#"{"op":"carry","via":"sync","carried":{"how":"diff","from":"aaaaaaaaaaaa1111","to":"bbbbbbbbbbbb2222","steps":["x","y"],"commits":0,"changed":7,"match":"changed lines from merge-base match (7 lines)","list":[]}}"#
            ],
        )
        .unwrap();
    let i = post_wake_info(&s, "Note: halfway done").message_id();
    let o = banto_inbox(&s);
    let h = hint_of(&o.stdout, i).unwrap_or_else(|| panic!("{}", o.stdout));
    assert!(h.contains("aaaaaaaaaa → bbbbbbbbbb"), "{h}");
    assert!(!h.contains("merge-ins"), "{h}");
    assert!(h.contains("changed lines"), "{h}");
}

/// show <message ID> also puts the hint under info and final, not under question or request. The lead's inbox (messages
/// not to the banto) has none.
#[test]
fn show_shows_user_hint_for_info_but_not_question_or_lead_message() {
    let s = Sandbox::seeded();
    let i = post_lead(&s, "info", "Decided (later): the color is blue\n").message_id();
    let q = post_lead(&s, "question", &decisions_body(1, false)).message_id();
    let o = run(s.banto().args(["show", &i.to_string()]), None);
    o.ok();
    let h = o
        .stdout
        .lines()
        .find(|l| l.starts_with(HINT))
        .unwrap_or_else(|| panic!("{}", o.stdout));
    assert!(h.contains("title the color is blue"), "{h}");
    assert!(h.contains("no PR"), "{h}");
    let o = run(s.banto().args(["show", &q.to_string()]), None);
    o.ok();
    assert!(!o.stdout.contains(HINT), "{}", o.stdout);
    let r = run(s.banto().args(["post", "request", JOB]), Some("one more")).message_id();
    let o = run(s.banto().args(["show", &r.to_string()]), None);
    o.ok();
    assert!(!o.stdout.contains(HINT), "{}", o.stdout);
    let o = lead_inbox(&s);
    assert!(!o.stdout.contains(HINT), "{}", o.stdout);
}

/// An inbox that showed an info whose first line is Declare: tells to answer with post answer (continue, or hold and
/// end) before done. With only infos that are not declarations it tells done as before.
#[test]
fn inbox_guides_declare_info_to_answer_before_done() {
    let s = Sandbox::seeded();
    post_lead(&s, "info", "Note: just an info").message_id();
    let o = banto_inbox(&s);
    let next = o
        .stdout
        .lines()
        .find(|l| l.starts_with(names::NEXT_MARK))
        .unwrap();
    assert!(next.contains("done"), "{next}");
    assert!(!next.contains("declaration"), "{next}");
    let d = post_lead(&s, "info", "Declare: demox paths src/x\n").message_id();
    let o = banto_inbox(&s);
    let next = o
        .stdout
        .lines()
        .find(|l| l.starts_with(names::NEXT_MARK))
        .unwrap();
    assert!(next.contains("declaration"), "{next}");
    assert!(next.contains("continue"), "{next}");
    assert!(next.contains("hold and end"), "{next}");
    assert!(next.contains(&format!("{BIN} post answer")), "{next}");
    assert!(hint_of(&o.stdout, d).is_some(), "{}", o.stdout);
}

/// `show <ID> --answer-line`: builds the post answer line from the chosen options. The approval is the option text's
/// `--approve`, or the decision's "- Approval:" only when the recommendation was chosen. Out of range, a message without
/// decisions, and kinds other than question and final are exit 2.
#[test]
fn show_answer_line_picks_approvals() {
    let s = Sandbox::seeded();
    let body = "Background\n\n\
        ## Decision 1: How to install\n- Decide: whether to install\n- Options: A) install / B) wait / C) stop\n- Recommend: A\n- Why: fast\n- If not chosen: wait\n- Approval: merge, install\n\n\
        ## Decision 2: Name\n- Decide: the name\n- Options: A) short / B) long\n- Recommend: A\n- Why: short\n- If not chosen: short\n- Approval: none\n";
    let q = post_lead(&s, "question", body).message_id();
    let qs = q.to_string();
    let line = |c: &str| {
        let o = run(s.banto().args(["show", &qs, "--answer-line", c]), None);
        o.ok();
        o.stdout.clone()
    };
    let got = line("1=1,2=2");
    assert!(
        got.contains(&format!(
            "post answer {q} --choice 1=1,2=2 --approve merge,install"
        )),
        "{got}"
    );
    // bnt decides the route by matching the ledger
    assert!(!got.contains("--via"), "{got}");
    let got = line("1=3,2=2");
    assert!(
        got.contains(&format!("post answer {q} --choice 1=3,2=2")),
        "{got}"
    );
    assert!(!got.contains("--approve"), "{got}");
    for c in ["1=4", "3=1"] {
        run(s.banto().args(["show", &qs, "--answer-line", c]), None).fails(2);
    }
    let i = post_lead(&s, "info", "note").message_id().to_string();
    run(s.banto().args(["show", &i, "--answer-line", "1=1"]), None).fails(2);
}

/// `show <ID> --answer-line`: an option that says `--approve merge, install` (a space after the comma) gives both.
#[test]
fn show_answer_line_reads_approvals_after_comma_and_space() {
    let s = Sandbox::seeded();
    let body = "Background\n\n\
        ## Decision 1: Ship\n- Decide: whether to ship\n- Options: A) ship (--approve merge, install) / B) wait\n- Recommend: A\n- Why: fast\n- If not chosen: wait\n";
    let q = post_lead(&s, "question", body).message_id();
    let o = run(
        s.banto()
            .args(["show", &q.to_string(), "--answer-line", "1=1"]),
        None,
    );
    o.ok();
    assert!(
        o.stdout.contains(&format!(
            "post answer {q} --choice 1=1 --approve merge,install"
        )),
        "{}",
        o.stdout
    );
}

/// On a declaration info, `show --answer-line 1=1|1=2` prints a `post answer` line that bnt takes, and it writes the
/// chosen word as the answer; any other choice is a usage error.
#[test]
fn show_answer_line_on_declare_info_answers_the_chosen_word() {
    for (choice, want) in [("1=1", "continue"), ("1=2", "hold and end")] {
        let s = Sandbox::seeded();
        let d = post_lead(&s, "info", "Declare: demox paths src/x\n").message_id();
        let ds = d.to_string();
        let o = run(s.banto().args(["show", &ds, "--answer-line", choice]), None);
        o.ok();
        let line = o
            .stdout
            .lines()
            .find_map(|l| {
                l.trim()
                    .strip_prefix(names::NEXT_MARK)
                    .filter(|l| l.contains(&format!("post answer {d}")))
            })
            .unwrap_or_else(|| panic!("no answer line: {}", o.stdout));
        // run the printed line: its printf gives the body, the words after the binary are the arguments
        let (pipe, cmd) = line.split_once(" | ").unwrap();
        let body = pipe
            .strip_prefix("printf '%s' '")
            .and_then(|b| b.strip_suffix('\''))
            .unwrap_or_else(|| panic!("{line}"));
        let args: Vec<&str> = cmd.split_whitespace().skip(1).collect();
        run(s.banto().args(&args), Some(body)).ok();
        let got: String = s
            .db()
            .query_row(
                "SELECT body FROM messages WHERE kind='answer' AND ref=?1",
                [d],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(got.trim(), want, "{choice}");
    }
    let s = Sandbox::seeded();
    let d = post_lead(&s, "info", "Declare: demox paths src/x\n")
        .message_id()
        .to_string();
    for c in ["1=3", "2=1", "1=1,2=1"] {
        run(s.banto().args(["show", &d, "--answer-line", c]), None).fails(2);
    }
}

/// Parts of the approval route tests: a job with PR #123, posting a question, an answer with `--approve merge`, the last approve events.
struct ViaCase {
    s: Sandbox,
}

impl ViaCase {
    fn new() -> ViaCase {
        let s = Sandbox::seeded();
        s.db()
            .execute(
                "UPDATE jobs SET pr_url='https://github.com/o/r/pull/123' WHERE name=?1",
                [JOB],
            )
            .unwrap();
        ViaCase { s }
    }

    fn ask(&self) -> i64 {
        post_lead(&self.s, "question", &asking_body("merge", false)).message_id()
    }

    fn answer(&self, q: i64, extra: &[&str]) -> Out {
        let qs = q.to_string();
        let mut args = vec!["post", "answer", qs.as_str(), "--approve", "merge"];
        args.extend_from_slice(extra);
        run(self.s.banto().args(&args), Some("go on"))
    }

    fn approves(&self) -> Vec<serde_json::Value> {
        let db = self.s.db();
        let mut st = db
            .prepare("SELECT data FROM events WHERE ev='approve' ORDER BY seq")
            .unwrap();
        st.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|d| serde_json::from_str(&d.unwrap()).unwrap())
            .collect()
    }

    /// The seq of the last ev.
    fn last_seq(&self, ev: &str) -> i64 {
        self.s
            .db()
            .query_row("SELECT max(seq) FROM events WHERE ev=?1", [ev], |r| {
                r.get(0)
            })
            .unwrap()
    }
}

/// The form checks of `--via` and `--said` of `post answer --approve`, and the match of `--via text`: when `--said` is not
/// part of something the user said after the message was posted it is exit 15 (no-approval-path); when it is, it passes
/// with via=text and keeps the record it matched.
#[test]
fn answer_via_text_said_must_be_part_of_user_prompt() {
    let c = ViaCase::new();
    let q = c.ask();
    c.s.record_prompt("#123 merge it. I will look later");
    c.answer(q, &["--via", "text"]).fails(2);
    c.answer(q, &["--via", "button", "--said", "#123 merge it"])
        .fails(2);
    c.answer(q, &["--via", "message"]).fails(2);
    // a paraphrase (not part of what was said)
    c.answer(q, &["--via", "text", "--said", "#123 you may merge"])
        .fails(15);
    assert!(c.approves().is_empty());
    let o = c.answer(q, &["--via", "text", "--said", "#123 merge it"]);
    o.ok();
    let e = &c.approves()[0];
    assert_eq!(e["via"], "text");
    assert_eq!(e["said"], "#123 merge it");
    assert_eq!(e["message"], o.message_id());
    assert_eq!(e["evidence"], c.last_seq(names::USER_PROMPT_EVENT));
}

/// Notices that Claude Code inserts (Stop hook feedback and the like) do not count as what the user said.
#[test]
fn answer_via_text_said_ignores_system_notification() {
    let c = ViaCase::new();
    let q = c.ask();
    c.s.record_prompt(
        "  <task-notification>\n<summary>Stop hook feedback</summary>\n#123 merge it\n</task-notification>",
    );
    c.s.record_prompt("<system-reminder>\n#123 merge it\n</system-reminder>");
    c.answer(q, &["--via", "text", "--said", "#123 merge it"])
        .fails(15);
    assert!(c.approves().is_empty());
    c.s.record_prompt("#123 merge it");
    c.answer(q, &["--via", "text", "--said", "#123 merge it"])
        .ok();
    assert_eq!(c.approves()[0]["via"], "text");
}

/// A button answer that names the job after the message was posted lets --approve without --via pass with via=button.
#[test]
fn answer_approve_uses_button_from_ledger() {
    let c = ViaCase::new();
    let q = c.ask();
    c.s.record_ask("Merge #123?", "Merge");
    c.answer(q, &[]).ok();
    let e = &c.approves()[0];
    assert_eq!(e["via"], "button");
    assert_eq!(e["evidence"], c.last_seq(names::ASK_ANSWER_EVENT));
}

/// Ledger asks: --approve after an ask the ui answered that names the job passes with via=button, and the evidence is the
/// seq of the answer's events (the answer of banto-ask). The answer of an ask whose ref is another message does not count (exit 2).
#[test]
fn answer_approve_uses_ledger_ask_answered_by_ui() {
    let c = ViaCase::new();
    let other = post_lead(&c.s, "question", &decisions_body(2, false)).message_id();
    let q = c.ask();
    assert_ne!(other, q);
    let put = |r: i64| {
        let db = c.s.db();
        db.execute(
                r##"INSERT INTO asks(at, job, ref, asker, questions, state) VALUES (1, ?1, ?2, 'banto',
                   '[{"question":"Merge #123?","header":"","options":[{"label":"Merge","description":""},{"label":"Not yet","description":""}],"recommend_index":1,"multi_select":false}]',
                   'open')"##,
                rusqlite::params![JOB, r],
            )
            .unwrap();
        let id = db.last_insert_rowid().to_string();
        run(
            ui(&c.s).args(["ask", "answer", &format!("a{id}"), "--choice", "1=1"]),
            None,
        )
        .ok();
    };
    put(other);
    c.answer(q, &[]).fails(15);
    assert!(c.approves().is_empty());
    put(q);
    // the banto reads the user's answer before it answers the question
    run(c.s.banto().arg("inbox"), None).ok();
    c.answer(q, &[]).ok();
    let e = &c.approves()[0];
    assert_eq!(e["via"], "button");
    assert_eq!(e["evidence"], c.last_seq(names::ASK_EVENT));
}

/// --approve with neither a button answer nor something said in the ledger is refused (exit 15, no-approval-path; not posted).
#[test]
fn answer_approve_without_ledger_is_refused() {
    let c = ViaCase::new();
    let q = c.ask();
    c.answer(q, &[]).fails(15);
    assert!(c.approves().is_empty());
    assert!(
        c.s.db()
            .query_row(
                "SELECT count(*) FROM messages WHERE kind='answer'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap()
            == 0
    );
}

/// Even with `--via button`, it is refused without a recorded button answer that names the job (buttons that do not name it do not count).
#[test]
fn answer_via_button_without_record_is_refused() {
    let c = ViaCase::new();
    let q = c.ask();
    c.s.record_ask("May I go on?", "Yes");
    c.answer(q, &["--via", "button"]).fails(15);
    assert!(c.approves().is_empty());
}

/// A button answer from before the answered message was posted does not count.
#[test]
fn answer_approve_ignores_button_before_the_message() {
    let c = ViaCase::new();
    c.s.record_ask("Merge #123?", "Merge");
    let q = c.ask();
    c.answer(q, &[]).fails(15);
    assert!(c.approves().is_empty());
}

/// A final of a job with the mark of falling back to the CLI (events mcp-cli) is refused without the "- MCP fallback:"
/// line and passes with it.
#[test]
fn final_of_job_fallen_back_to_cli_needs_the_mcp_line() {
    let s = Sandbox::seeded();
    s.db()
        .execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (0, ?1, 'worker:a', ?2, ?3)",
            rusqlite::params![
                JOB,
                names::MCP_CLI_EVENT,
                r#"{"server":"aws-mcp","role":"worker","input":"aws s3 ls"}"#
            ],
        )
        .unwrap();
    let o = post_lead(&s, "final", &decisions_body(1, true));
    o.fails(5);
    assert!(o.stderr.contains("- MCP fallback:"), "{}", o.stderr);
    let n: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM messages WHERE job=?1 AND kind='final'",
            [JOB],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0);
    let body = format!(
        "- MCP fallback: aws-mcp, the aws CLI, expired credentials\n{}",
        decisions_body(1, true)
    );
    post_lead(&s, "final", &body).ok();
}

/// A question with two decisions written only with the English fixed words passes too, and the decisions of show --json
/// are the same as when written with the Japanese headings and fields (the decisions JSON does not depend on the language).
#[test]
fn english_decision_headings_post_question_with_same_decisions() {
    let en = "\
Background

## Decision 1: Approach
- Decide: which way to go
- Options:
  - A: build it --approve merge
  - B: keep it
- Recommend: A
- Why: faster
- If not chosen: we keep the old one

## Decision 2: Name
- Decide: the name
- Options: x / y
- Recommend: x
- Why: short
- If not chosen: x
- Approval: none (answer in text)
- Undo: rename it back
- Unverified: the phone screen

## History
tests passed
";
    let ja = "\
前置き

## 判断点 1: Approach
- 決めること: which way to go
- 選択肢:
  - A: build it --approve merge
  - B: keep it
- 推奨: A
- 理由: faster
- 選ばない場合: we keep the old one

## 判断点 2: Name
- 決めること: the name
- 選択肢: x / y
- 推奨: x
- 理由: short
- 選ばない場合: x
- 要る承認: なし
- 戻し方: rename it back
- 未確認: the phone screen

## 経緯・試験詳細
試験は通った
";
    let want = serde_json::json!([
        {
            "n": 1,
            "title": "Approach",
            "decide": "which way to go",
            "options": ["A: build it --approve merge", "B: keep it"],
            "recommend": "A",
            "reason": "faster",
            "if_not": "we keep the old one",
            "approve": ["merge"],
            "recommend_index": 1,
            "undo": null,
            "unverified": null
        },
        {
            "n": 2,
            "title": "Name",
            "decide": "the name",
            "options": ["x", "y"],
            "recommend": "x",
            "reason": "short",
            "if_not": "x",
            "approve": [],
            "recommend_index": 1,
            "undo": "rename it back",
            "unverified": "the phone screen"
        }
    ]);
    for body in [en, ja] {
        let s = Sandbox::seeded();
        let id = post_lead(&s, "question", body).message_id();
        let o = run(s.banto().args(["show", &id.to_string(), "--json"]), None);
        o.ok();
        let v: serde_json::Value = serde_json::from_str(&o.stdout).unwrap();
        assert_eq!(v["message"]["decisions"], want, "{body}");
    }
}

/// `post info --declare` is a declaration info without "Declare:" on its first line: it wakes the banto (not bundled) and
/// cannot be closed by done before an answer. A plain info is bundled and closed by done.
#[test]
fn declare_flag_info_wakes_banto_and_needs_answer() {
    let s = Sandbox::seeded();
    let (bd, bi) = ("demox paths+=src/x\n", "demox paths+=src/y\n");
    let d = run(s.lead().args(["post", "info", "--declare"]), Some(bd));
    d.ok();
    let d = d.message_id();
    let i = post_lead(&s, "info", bi).message_id();
    let db = s.db();
    let wakes = |id: i64, body: &str| {
        banto_cli::message::wakes_banto(&db, id, banto_cli::message::MessageKind::Info, body)
            .unwrap()
    };
    assert!(wakes(d, bd), "a --declare info wakes the banto");
    assert!(!wakes(i, bi), "a plain info does not wake");
    banto_inbox(&s);
    run(s.banto().args(["done", &d.to_string()]), None).fails(5);
    assert_eq!(message_col::<Option<i64>>(&s, d, "done_at"), None);
    run(s.banto().args(["done", &i.to_string()]), None).ok();
}

/// With user_lang=ja, an info without Japanese gives a warning on stderr and one events row, and the message goes in. A
/// Japanese body gets no warning.
#[test]
fn post_warns_when_body_lacks_user_lang() {
    let s = Sandbox::seeded();
    let slips = |s: &Sandbox| -> i64 {
        s.db()
            .query_row(
                "SELECT count(*) FROM events WHERE ev='note' AND json_extract(data, '$.op')=?1",
                [names::OP_LANG_SLIP],
                |r| r.get(0),
            )
            .unwrap()
    };
    let o = run(
        s.lead()
            .env(names::env_var(names::USER_LANG), "ja")
            .args(["post", "info"]),
        Some("Installed PR #177 and the hooks are live"),
    );
    o.ok();
    let id = o.message_id();
    assert!(o.stderr.contains("Warning:"), "{}", o.stderr);
    assert_eq!(message_col::<String>(&s, id, "kind"), "info");
    assert_eq!(slips(&s), 1);
    let o = run(
        s.lead()
            .env(names::env_var(names::USER_LANG), "ja")
            .args(["post", "info"]),
        Some("PR #178 を入れた（`src/cli.rs`）"),
    );
    o.ok();
    assert!(!o.stderr.contains("Warning:"), "{}", o.stderr);
    assert_eq!(slips(&s), 1);
}

/// With `[ask] channel = ledger`, the fix of a `--via` refusal names the ledger ask (`bnt ask`), not the ask tool.
#[test]
fn via_refusal_fix_follows_ledger_channel() {
    let c = ViaCase::new();
    c.s.write_config("schema = 1\n[ask]\nchannel = \"ledger\"\n");
    let q = c.ask();
    let o = c.answer(q, &["--via", "text"]);
    o.fails(2);
    assert!(
        o.stderr.contains(&format!("{BIN} {}", names::ASK_CMD)),
        "{}",
        o.stderr
    );
    assert!(
        !o.stderr.contains(banto_cli::agent::claude::ASK_TOOL),
        "{}",
        o.stderr
    );
}

// ---------------------------------------------------------------- questions while other-decisions is not asked

const NO_OTHER_ASK: &str = "schema = 1\n[ask]\nremove = [\"other-decisions\"]\n";

fn post_why(s: &Sandbox, why: &str, body: &str) -> Out {
    run(
        s.lead().args(["post", "question", "--why", why]),
        Some(body),
    )
}

/// A question or final that asks for no approval that is needed is not posted, and next does not wait for an answer. The
/// same question passes while other-decisions is asked
#[test]
fn a_question_that_needs_nobody_is_refused() {
    let s = Sandbox::seeded();
    s.write_config(NO_OTHER_ASK);
    let next = || run(s.lead().arg("next"), None);
    let before = next();
    before.ok();
    let o = post_lead(&s, "question", &decisions_body(1, false));
    o.fails(5);
    assert!(o.stderr.contains("post info --decided"), "{}", o.stderr);
    // an approval that is not on the list does not count
    let list = "schema = 1\n[ask]\nremove = [\"other-decisions\", \"billing\"]\n";
    s.write_config(list);
    post_lead(&s, "question", &asking_body("billing", false)).fails(5);
    let o = post_lead(&s, "final", &decisions_body(1, true));
    o.fails(5);
    assert!(o.stderr.contains("finish done"), "{}", o.stderr);
    assert_eq!(s.message_count(), 0);
    assert_eq!(s.state(JOB), "active");
    assert_eq!(next().stdout, before.stdout);

    s.write_config("");
    post_lead(&s, "question", &decisions_body(1, false)).ok();
}

/// A question or final that asks for an approval on the list passes without --why
#[test]
fn a_question_for_a_needed_approval_passes() {
    let s = Sandbox::seeded();
    s.write_config(NO_OTHER_ASK);
    for kind in ["merge", "install", "billing"] {
        post_lead(&s, "question", &asking_body(kind, false)).ok();
    }
    post_lead(&s, "final", &asking_body("merge", true)).ok();
}

/// --why start passes once in a job, and not after a worker started. An unknown word is a usage error
#[test]
fn why_start_passes_once_and_only_before_the_first_worker() {
    let s = Sandbox::seeded();
    s.write_config(NO_OTHER_ASK);
    post_why(&s, "later", &decisions_body(1, false)).fails(2);
    assert_eq!(s.message_count(), 0);
    post_why(&s, "start", &decisions_body(1, false)).ok();
    post_why(&s, "start", &decisions_body(2, false)).fails(5);
    assert_eq!(s.message_count(), 1);

    let s = Sandbox::seeded();
    s.write_config(NO_OTHER_ASK);
    s.db()
        .execute(
            "INSERT INTO tasks(job, task, verify, review, worker) VALUES (?1, 't1', 'true', 0, 'w-t1')",
            [JOB],
        )
        .unwrap();
    post_why(&s, "start", &decisions_body(1, false)).fails(5);
    assert_eq!(s.message_count(), 0);
}

/// The inbox of the banto tells who settles a question with --why
#[test]
fn the_inbox_tells_who_settles_a_question() {
    for (why, user) in [("hand", true), ("start", true), ("banto", false)] {
        let s = Sandbox::seeded();
        s.write_config(NO_OTHER_ASK);
        post_why(&s, why, &decisions_body(1, false)).ok();
        let o = banto_inbox(&s);
        let line = o
            .stdout
            .lines()
            .find(|l| l.starts_with(&format!("Why {why}: ")))
            .unwrap_or_else(|| panic!("{}", o.stdout));
        assert_eq!(line.contains("ask the user"), user, "{line}");
    }
}
