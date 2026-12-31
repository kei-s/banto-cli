//! The conversation owner table convs, the `bnt sdk claim|state|closed` that the host runs, the lost check when a host
//! died, and the convs of `status --json`.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use banto_cli::agent::claude;
use banto_cli::names;
use common::fakehost::*;
use common::*;
use serde_json::Value;

const TERM: &str = "term-sdk-1";
const CONV_SID: &str = "session-sdk-1";

/// Puts one surface sdk row in convs, straight into the ledger.
fn insert_conv(s: &Sandbox, term: &str, epoch: i64, sock: &str, owner_pid: Option<u32>) {
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, owner_pid, sock, state, state_at)
             VALUES (?1, ?2, NULL, 'banto', 'sdk', ?3, '/work', ?4, ?5, 'working', 1)",
            rusqlite::params![format!("sid-{term}"), term, epoch, owner_pid, sock],
        )
        .unwrap();
}

fn conv_state(s: &Sandbox, term: &str) -> Option<String> {
    s.db()
        .query_row("SELECT state FROM convs WHERE term=?1", [term], |r| {
            r.get(0)
        })
        .unwrap()
}

/// A ledger ask (`bnt ask`) can be put only by an SDK banto with `[ask] channel = ledger`. A terminal banto, and an SDK
/// banto with channel dialog, get exit 5 and nothing is put.
#[test]
fn ask_is_put_only_by_sdk_banto_on_ledger_channel() {
    let s = Sandbox::seeded();
    let q = run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .message_id();
    let ask = |s: &Sandbox, channel: &str| {
        let mut c = s.banto();
        c.env(names::env_var(names::ASK_CHANNEL), channel)
            .args(["ask", "--ref", &q.to_string()]);
        run(&mut c, None)
    };
    let n = |s: &Sandbox| -> i64 {
        s.db()
            .query_row("SELECT count(*) FROM asks", [], |r| r.get(0))
            .unwrap()
    };
    ask(&s, "ledger").fails(5);
    assert_eq!(n(&s), 0);
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, state, state_at)
             VALUES ('sid-ask', ?1, NULL, 'banto', 'sdk', 1, '/work', 'idle', 1)",
            [BANTO_TERM],
        )
        .unwrap();
    ask(&s, "dialog").fails(5);
    assert_eq!(n(&s), 0);
    ask(&s, "ledger").ok();
    let (job, r, state, qs): (String, i64, String, String) = s
        .db()
        .query_row("SELECT job, ref, state, questions FROM asks", [], |x| {
            Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?))
        })
        .unwrap();
    assert_eq!((job.as_str(), r, state.as_str()), (JOB, q, "open"));
    let qs: Value = serde_json::from_str(&qs).unwrap();
    assert!(qs[0]["question"].as_str().unwrap().starts_with(JOB), "{qs}");
}

/// `dev seed-ask` puts an open ask of a job with no SDK banto and the default config, and `ask list --json` shows it
#[test]
fn dev_seed_ask_puts_an_open_ask_without_sdk_banto() {
    let s = Sandbox::new();
    s.seed_job(JOB, "active");
    run(
        s.dev().args([
            "dev",
            "seed-ask",
            "--job",
            JOB,
            "--question",
            "Q",
            "--option",
            "A=desc",
            "--option",
            "B",
        ]),
        None,
    )
    .ok();
    let o = run(s.cmd().args(["ask", "list", "--json"]), None);
    let v: Value = serde_json::from_str(o.ok().stdout.trim()).unwrap();
    let asks = v["asks"].as_array().unwrap();
    assert_eq!(asks.len(), 1, "{v}");
    let a = &asks[0];
    assert_eq!(
        (&a["job"], &a["state"]),
        (&Value::from(JOB), &Value::from("open")),
        "{v}"
    );
    let q = &a["questions"][0];
    assert_eq!(q["question"], format!("{JOB}: Q"), "{v}");
    let labels: Vec<&str> = q["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["A", "B"], "{v}");
}

/// `ask --json` prints one JSON with the head: refused, posted false with the reason word and a null ask; put, posted
/// true with the ask; put again, rerun true
#[test]
fn ask_put_json_tells_refused_put_and_rerun() {
    let s = Sandbox::seeded();
    let q = run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .message_id();
    let ask = |s: &Sandbox| {
        let mut c = s.banto();
        c.env(names::env_var(names::ASK_CHANNEL), "ledger").args([
            "ask",
            "--ref",
            &q.to_string(),
            "--json",
        ]);
        run(&mut c, None)
    };
    let first = |o: &Out| -> Value {
        serde_json::from_str(o.stdout.lines().next().unwrap_or_default())
            .unwrap_or_else(|e| panic!("{e}: {}", o.stdout))
    };
    let o = ask(&s);
    o.fails(5);
    let v = first(&o);
    assert_eq!(
        (&v["posted"], &v["reason"], &v["ask"]),
        (&Value::from(false), &Value::from("guard"), &Value::Null),
        "{v}"
    );
    assert!(v["schema"].is_string() && v["json"].is_i64(), "{v}");
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, state, state_at)
             VALUES ('sid-ask', ?1, NULL, 'banto', 'sdk', 1, '/work', 'idle', 1)",
            [BANTO_TERM],
        )
        .unwrap();
    let o = ask(&s);
    o.ok();
    let v = first(&o);
    assert_eq!(
        (&v["posted"], &v["rerun"], &v["ask"]["id"]),
        (&Value::from(true), &Value::from(false), &Value::from(1)),
        "{v}"
    );
    assert!(v["schema"].is_string() && v["json"].is_i64(), "{v}");
    let v = first(ask(&s).ok());
    assert_eq!(
        (&v["posted"], &v["rerun"], &v["ask"]["id"]),
        (&Value::from(true), &Value::from(true), &Value::from(1)),
        "{v}"
    );
}

/// An SDK banto on the ledger channel, and a declaration info from the lead to it; returns the message id.
fn ledger_banto_with_declare_info(s: &Sandbox) -> i64 {
    let d = run(
        s.lead().args(["post", "info", "--declare"]),
        Some("demox paths+=src/x\n"),
    )
    .message_id();
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, state, state_at)
             VALUES ('sid-ask', ?1, NULL, 'banto', 'sdk', 1, '/work', 'idle', 1)",
            [BANTO_TERM],
        )
        .unwrap();
    d
}

fn ledger_banto(s: &Sandbox) -> std::process::Command {
    let mut c = s.banto();
    c.env(names::env_var(names::ASK_CHANNEL), "ledger");
    c
}

/// `ask --ref` on a declaration info puts one ask on it with the two answers (and "Later") as options and no
/// recommendation
#[test]
fn ask_ref_on_declare_info_offers_continue_or_hold() {
    let s = Sandbox::seeded();
    let d = ledger_banto_with_declare_info(&s);
    run(
        ledger_banto(&s).args(["ask", "--ref", &d.to_string()]),
        None,
    )
    .ok();
    let o = run(ledger_banto(&s).args(["show", "a1", "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.lines().next().unwrap()).unwrap();
    let a = &v["ask"];
    assert_eq!(
        (&a["ref"], &a["state"]),
        (&Value::from(d), &Value::from("open")),
        "{v}"
    );
    let qs = a["questions"].as_array().unwrap();
    assert_eq!(qs.len(), 1, "{v}");
    let labels: Vec<&str> = qs[0]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["label"].as_str().unwrap())
        .collect();
    // "Later" is on by default ([ask] later_option)
    assert_eq!(labels, ["continue", "hold and end", "Later"], "{v}");
    assert_eq!(qs[0]["recommend_index"], Value::Null, "{v}");
    assert!(qs[0]["question"].as_str().unwrap().starts_with(JOB), "{v}");
}

/// The user answers the ask on a declaration info; the line inbox gives the banto is a `post answer` that bnt takes,
/// and it writes the chosen word as the answer
#[test]
fn answered_declare_ask_is_relayed_by_the_inbox_line() {
    let s = Sandbox::seeded();
    let d = ledger_banto_with_declare_info(&s);
    run(
        ledger_banto(&s).args(["ask", "--ref", &d.to_string()]),
        None,
    )
    .ok();
    run(
        s.as_ui(&mut s.cmd())
            .args(["ask", "answer", "a1", "--choice", "1=2"]),
        None,
    )
    .ok();
    let o = run(ledger_banto(&s).arg("inbox"), None);
    o.ok();
    let line = o
        .stdout
        .lines()
        .find_map(|l| {
            l.trim()
                .strip_prefix(names::NEXT_MARK)
                .filter(|l| l.contains(&format!("post answer {d}")))
        })
        .unwrap_or_else(|| panic!("no relay line: {}", o.stdout));
    let (pipe, cmd) = line.split_once(" | ").unwrap();
    let body = pipe
        .strip_prefix("printf '%s' '")
        .and_then(|b| b.strip_suffix('\''))
        .unwrap_or_else(|| panic!("{line}"));
    let args: Vec<&str> = cmd.split_whitespace().skip(1).collect();
    run(ledger_banto(&s).args(&args), Some(body)).ok();
    let got: String = s
        .db()
        .query_row(
            "SELECT body FROM messages WHERE kind='answer' AND ref=?1",
            [d],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(got.trim(), "hold and end");
}

const UUID_A: &str = "0a1b2c3d-0000-4000-8000-00000000000a";
const UUID_B: &str = "0a1b2c3d-0000-4000-8000-00000000000b";

/// The banto's SDK conversation (generation 3, the caller's session) with its host at `sock`, and a question from the
/// lead; returns the message id.
fn conv_banto_with_question(s: &Sandbox, sock: &std::path::Path) -> i64 {
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, sock, state, state_at)
             VALUES (?1, ?2, NULL, 'banto', 'sdk', 3, '/work', ?3, 'idle', 1)",
            rusqlite::params![BANTO_SID, BANTO_TERM, sock.to_string_lossy()],
        )
        .unwrap();
    run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .message_id()
}

fn ask_of(s: &Sandbox, label: &str) -> Value {
    let o = run(ledger_banto(s).args(["show", label, "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.lines().next().unwrap()).unwrap();
    v["ask"].clone()
}

fn mark(uuid: &str) -> Value {
    serde_json::json!({"term": BANTO_TERM, "session_id": BANTO_SID, "epoch": 3, "uuid": uuid})
}

/// `ask --conv <uuid>` needs no turn from the host: it marks the ask with the banto's conversation and that uuid, and a
/// rerun keeps the first mark. A uuid not in the 8-4-4-4-12 form is exit 2 and puts nothing.
#[test]
fn ask_conv_with_uuid_marks_the_ask() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    let q = conv_banto_with_question(&s, &h.path);
    let q = q.to_string();
    run(
        ledger_banto(&s).args(["ask", "--ref", &q, "--conv", "not-a-uuid"]),
        None,
    )
    .fails(2);
    run(
        ledger_banto(&s).args(["ask", "--conv", UUID_A, "--ref", &q]),
        None,
    )
    .ok();
    assert_eq!(ask_of(&s, "a1")["conv"], mark(UUID_A));
    run(
        ledger_banto(&s).args(["ask", "--ref", &q, &format!("--conv={UUID_B}")]),
        None,
    )
    .ok();
    assert_eq!(ask_of(&s, "a1")["conv"], mark(UUID_A));
    let n: i64 = s
        .db()
        .query_row("SELECT count(*) FROM asks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
}

/// A bare `--conv` takes `text_uuid` of the host's turn; with only `assistant_uuid` (no text yet) it is exit 5 and puts
/// nothing
#[test]
fn ask_bare_conv_takes_the_turn_uuid_of_the_host() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    let q = conv_banto_with_question(&s, &h.path);
    h.set_state("session_id", Value::from(BANTO_SID));
    h.set_state(
        "turn",
        serde_json::json!({"input_id": "i1", "text_uuid": UUID_A, "assistant_uuid": UUID_B}),
    );
    run(
        ledger_banto(&s).args(["ask", "--ref", &q.to_string(), "--conv"]),
        None,
    )
    .ok();
    assert_eq!(ask_of(&s, "a1")["conv"], mark(UUID_A));
    h.set_state(
        "turn",
        serde_json::json!({"input_id": "i1", "text_uuid": null, "assistant_uuid": UUID_B}),
    );
    run(
        ledger_banto(&s).args([
            "ask",
            "--question",
            "which?",
            "--option",
            "x",
            "--option",
            "y",
            "--conv",
            "--json",
        ]),
        None,
    )
    .fails(5);
    let n: i64 = s
        .db()
        .query_row("SELECT count(*) FROM asks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
}

/// `--conv` that cannot make the mark is exit 5 and puts nothing: a bare one with no turn uuid or no host answer, a host
/// that runs another session, and a caller that is not the banto's conversation
#[test]
fn ask_conv_without_a_mark_is_refused() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    let q = conv_banto_with_question(&s, &h.path).to_string();
    let n = |s: &Sandbox| -> i64 {
        s.db()
            .query_row("SELECT count(*) FROM asks", [], |r| r.get(0))
            .unwrap()
    };
    run(ledger_banto(&s).args(["ask", "--ref", &q, "--conv"]), None).fails(5);
    h.set_state(
        "turn",
        serde_json::json!({"input_id": "i1", "text_uuid": null, "assistant_uuid": null}),
    );
    run(ledger_banto(&s).args(["ask", "--ref", &q, "--conv"]), None).fails(5);
    h.set_state("session_id", Value::from("session-other"));
    run(
        ledger_banto(&s).args(["ask", "--ref", &q, "--conv", UUID_A]),
        None,
    )
    .fails(5);
    run(
        ledger_banto(&s)
            .env("CLAUDE_CODE_SESSION_ID", "session-other")
            .args(["ask", "--ref", &q, "--conv", UUID_A]),
        None,
    )
    .fails(5);
    drop(h);
    run(ledger_banto(&s).args(["ask", "--ref", &q, "--conv"]), None).fails(5);
    assert_eq!(n(&s), 0);
}

/// An ask without `--conv` has `"conv": null` in `ask list --json`
#[test]
fn ask_without_conv_lists_null_conv() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    let q = conv_banto_with_question(&s, &h.path);
    run(
        ledger_banto(&s).args(["ask", "--ref", &q.to_string()]),
        None,
    )
    .ok();
    let o = run(ledger_banto(&s).args(["ask", "list", "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.lines().next().unwrap()).unwrap();
    let a = v["asks"][0].as_object().unwrap();
    assert_eq!(a.get("conv"), Some(&Value::Null), "{v}");
}

/// A claim with an --epoch other than the row's generation is exit 7 and the row stays; a matching one writes the owner and registers the banto.
#[test]
fn sdk_claim_refuses_other_epoch() {
    let s = Sandbox::new();
    run(s.cmd().args(["status", "--no-hc"]), None).ok();
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd)
             VALUES (?1, ?2, NULL, 'banto', 'sdk', 1, '/work')",
            [CONV_SID, TERM],
        )
        .unwrap();
    let row = |s: &Sandbox| -> (i64, Option<i64>, Option<String>, Option<String>) {
        s.db()
            .query_row(
                "SELECT epoch, owner_pid, cc_version, state FROM convs WHERE term=?1",
                [TERM],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap()
    };
    run(
        s.cmd().args([
            "sdk",
            "claim",
            TERM,
            "--epoch",
            "2",
            "--pid",
            "4242",
            "--cc-version",
            "9.9.9",
        ]),
        None,
    )
    .fails(7);
    assert_eq!(row(&s), (1, None, None, None));

    run(
        s.cmd().args([
            "sdk",
            "claim",
            TERM,
            "--epoch",
            "1",
            "--pid",
            "4242",
            "--cc-version",
            "9.9.9",
        ]),
        None,
    )
    .ok();
    let (epoch, pid, ver, _) = row(&s);
    assert_eq!((epoch, pid, ver.as_deref()), (1, Some(4242), Some("9.9.9")));
    let (role, sid, status): (String, Option<String>, Option<String>) = s
        .db()
        .query_row(
            "SELECT role, session_id, status FROM terms WHERE name=?1",
            [TERM],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (role.as_str(), sid.as_deref(), status.as_deref()),
        ("banto", Some(CONV_SID), Some("idle"))
    );
}

/// The (op, actor, why) of the conv events, oldest first.
fn conv_events(s: &Sandbox) -> Vec<(String, String, Option<String>)> {
    let db = s.db();
    let mut st = db
        .prepare(
            "SELECT json_extract(data, '$.op'), actor, json_extract(data, '$.why') FROM events WHERE ev='conv'
             ORDER BY seq",
        )
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// What each host command writes: the claim makes it idle, `sdk state` writes the state and the pending count (another
/// epoch writes nothing), lost from the host keeps its why, `sdk closed` closes it, and a closed conversation stays
/// closed. convs.state and terms.status move together.
#[test]
fn host_commands_move_the_conversation_and_its_terminal_together() {
    let s = Sandbox::new();
    run(s.cmd().args(["status", "--no-hc"]), None).ok();
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd)
             VALUES (?1, ?2, NULL, 'banto', 'sdk', 1, '/work')",
            [CONV_SID, TERM],
        )
        .unwrap();
    let both = |s: &Sandbox| -> (Option<String>, i64, Option<String>) {
        s.db()
            .query_row(
                "SELECT c.state, c.pending, t.status FROM convs c LEFT JOIN terms t ON t.name=c.term WHERE c.term=?1",
                [TERM],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    };
    let sdk = |args: &[&str]| run(s.cmd().arg("sdk").args(args), None);
    sdk(&[
        "claim",
        TERM,
        "--epoch",
        "1",
        "--pid",
        "4242",
        "--cc-version",
        "9.9.9",
    ])
    .ok();
    assert_eq!(both(&s), (Some("idle".into()), 0, Some("idle".into())));
    sdk(&["state", TERM, "blocked", "--pending", "2"]).ok();
    assert_eq!(
        both(&s),
        (Some("blocked".into()), 2, Some("blocked".into()))
    );
    let o = sdk(&["state", TERM, "working", "--epoch", "2"]);
    o.ok();
    assert!(o.stdout.contains("state not written"), "{}", o.stdout);
    assert_eq!(
        both(&s),
        (Some("blocked".into()), 2, Some("blocked".into()))
    );
    sdk(&["state", TERM, "lost", "--why", "agent-exit"]).ok();
    assert_eq!(both(&s), (Some("lost".into()), 2, Some("lost".into())));
    sdk(&["closed", TERM]).ok();
    assert_eq!(both(&s), (Some("closed".into()), 2, Some("closed".into())));
    let o = sdk(&["state", TERM, "idle"]);
    o.ok();
    assert!(o.stdout.contains("state not written"), "{}", o.stdout);
    assert_eq!(both(&s), (Some("closed".into()), 2, Some("closed".into())));
    let host = |op: &str, why: Option<&str>| {
        (
            op.to_string(),
            "sdk-host".to_string(),
            why.map(str::to_string),
        )
    };
    assert_eq!(
        conv_events(&s),
        vec![
            host("claim", None),
            host("lost", Some("agent-exit")),
            host("close", None)
        ]
    );
}

/// What bnt itself writes: `bnt sdk close` closes the conversation for the cleanup (why cleanup), and a second banto start
/// --sdk closes the earlier open banto conversation (why replaced).
#[test]
fn bnt_closes_a_cleaned_up_and_a_replaced_conversation_with_its_why() {
    let started = || {
        let s = Sandbox::new();
        run(s.banto().args(["banto", "register"]), None).ok();
        set_term_pid(&s, BANTO_TERM, dead_pid());
        run(&mut start_cmd(&s), None).ok();
        s
    };
    let bnt = |op: &str, why: Option<&str>| {
        (
            op.to_string(),
            names::BIN.to_string(),
            why.map(str::to_string),
        )
    };
    let s = started();
    let term = banto_conv(&s).1;
    let mut c = s.cmd();
    s.with_hc(&mut c);
    run(c.args(["sdk", "close", &term]), None).ok();
    assert_eq!(banto_conv(&s).4.as_deref(), Some("closed"));
    assert_eq!(
        conv_events(&s),
        vec![bnt("start", None), bnt("close", Some("cleanup"))]
    );

    let s = started();
    run(&mut start_cmd(&s), None).ok();
    let states: Vec<Option<String>> = {
        let db = s.db();
        let mut st = db
            .prepare("SELECT state FROM convs ORDER BY rowid")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert_eq!(states, [Some("closed".to_string()), None]);
    assert_eq!(
        conv_events(&s),
        vec![
            bnt("start", None),
            bnt("close", Some("replaced")),
            bnt("start", None)
        ]
    );
}

/// `status --json` has the convs array.
#[test]
fn status_json_has_convs() {
    let s = Sandbox::new();
    run(s.cmd().args(["status", "--no-hc"]), None).ok();
    // the owner pid is alive (this test process), so it is not lost
    let me = std::process::id();
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, owner_pid, sock, state, state_at,
               pending, cc_version)
             VALUES (?1, ?2, NULL, 'banto', 'sdk', 3, '/work', ?3, '/no/such.sock', 'idle', 1, 2, '2.1.0')",
            rusqlite::params![CONV_SID, TERM, me],
        )
        .unwrap();
    let o = run(s.cmd().args(["status", "--json", "--no-hc"]), None);
    o.ok();
    let v: Value = serde_json::from_str(&o.stdout).unwrap();
    let c = v["convs"].as_array().expect("convs is an array");
    assert_eq!(c.len(), 1, "{}", o.stdout);
    let c = &c[0];
    assert_eq!(c["term"], TERM);
    assert_eq!(c["role"], "banto");
    assert_eq!(c["job"], Value::Null);
    assert_eq!(c["session_id"], CONV_SID);
    assert_eq!(c["surface"], "sdk");
    assert_eq!(c["sock"], "/no/such.sock");
    assert_eq!(c["state"], "idle");
    assert_eq!(c["pending"], 2);
    assert_eq!(c["epoch"], 3);
    assert_eq!(c["cwd"], "/work");
    assert_eq!(c["cc_version"], "2.1.0");
}

/// A row whose sock does not connect and whose owner pid is dead is made lost by status (--json or --no-hc) before it
/// reads, with op=lost in events. A row whose socket listens is not lost even with a dead pid.
#[test]
fn status_marks_lost_when_host_gone() {
    let s = Sandbox::new();
    run(s.cmd().args(["status", "--no-hc"]), None).ok();
    let live = Sock::listen();
    let gone_sock = s.dir.join("gone.sock");
    insert_conv(
        &s,
        "term-gone",
        1,
        &gone_sock.to_string_lossy(),
        Some(dead_pid()),
    );
    insert_conv(
        &s,
        "term-live",
        1,
        &live.path.to_string_lossy(),
        Some(dead_pid()),
    );

    let o = run(s.cmd().args(["status", "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(&o.stdout).unwrap();
    let st = |term: &str| {
        v["convs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["term"] == term)
            .map(|c| c["state"].clone())
            .unwrap()
    };
    assert_eq!(st("term-gone"), "lost", "{}", o.stdout);
    assert_eq!(st("term-live"), "working");

    // --no-hc (the text status) runs the same check
    s.db()
        .execute(
            "UPDATE convs SET state='working' WHERE term='term-gone'",
            [],
        )
        .unwrap();
    run(s.cmd().args(["status", "--no-hc"]), None).ok();
    assert_eq!(conv_state(&s, "term-gone").as_deref(), Some("lost"));
    assert_eq!(conv_state(&s, "term-live").as_deref(), Some("working"));

    let lost: Vec<String> = {
        let db = s.db();
        let mut st = db
            .prepare(
                "SELECT data FROM events WHERE ev='conv' AND json_extract(data, '$.op')='lost' ORDER BY seq",
            )
            .unwrap();
        st.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    assert_eq!(lost.len(), 2, "{lost:?}");
    for d in &lost {
        let j: Value = serde_json::from_str(d).unwrap();
        assert_eq!(j["term"], "term-gone");
        assert_eq!(j["why"], "host-gone");
    }
}

// ---- banto start --sdk, delivery to the socket, the watcher -------------------------------------------------------

/// A command that runs `banto start --sdk` with a fake claude and host (their content is not used; they only have to exist).
fn start_cmd(s: &Sandbox) -> std::process::Command {
    s.hc();
    for f in ["claude", "bnt-sdk-host"] {
        let p = s.dir.join(f);
        std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        make_executable(&p);
    }
    let mut c = s.cmd();
    s.with_hc(&mut c);
    c.env(Tool::Claude.var(), s.dir.join("claude"))
        .env(Tool::SdkHost.var(), s.dir.join("bnt-sdk-host"))
        .args(["banto", "start", "--sdk"]);
    c
}

/// `banto start` without `--sdk` runs the agent in this terminal with auto mode and the nudge variable: `0` when the
/// caller has none, the caller's value when it has one.
#[test]
fn banto_start_runs_terminal_banto_with_silent_reminder() {
    let s = Sandbox::new();
    let fake = s.dir.join("claude-term");
    let seen = s.dir.join("claude-term.seen");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"${{{var}-unset}}\" \"$@\" > '{}'\n",
            seen.display(),
            var = claude::SILENT_TURN_REMINDER_VAR
        ),
    )
    .unwrap();
    make_executable(&fake);
    let start = |value: Option<&str>| -> Vec<String> {
        let mut c = s.cmd();
        c.env(Tool::Claude.var(), &fake).args(["banto", "start"]);
        if let Some(v) = value {
            c.env(claude::SILENT_TURN_REMINDER_VAR, v);
        }
        run(&mut c, None).ok();
        std::fs::read_to_string(&seen)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    };
    let unset = start(None);
    assert_eq!(unset[0], "0", "{unset:?}");
    assert!(
        has_pair(&unset[1..], "--permission-mode", "auto"),
        "{unset:?}"
    );
    let set = start(Some("1"));
    assert_eq!(set[0], "1", "{set:?}");
}

/// A terminal banto whose agent lacks the nudge variable is told to start with `banto start`; it still registers.
#[test]
fn banto_register_warns_without_silent_reminder() {
    let s = Sandbox::new();
    let out = run(s.banto().args(["banto", "register"]), None);
    out.ok();
    let want = format!("{} banto start", names::BIN);
    assert!(out.stdout.contains(&want), "{}", out.stdout);
}

/// The value after the argument `name` (the host's arguments come after `--`, so the first one after `--`).
fn arg_after(args: &[String], name: &str) -> Option<String> {
    let host = args.iter().position(|a| a.ends_with("bnt-sdk-host"))?;
    let rest = &args[host..];
    rest.iter()
        .position(|a| a == name)
        .and_then(|i| rest.get(i + 1).cloned())
}

/// The banto's convs row (session_id, term, epoch, cwd, state).
fn banto_conv(s: &Sandbox) -> (String, String, i64, String, Option<String>) {
    s.db()
        .query_row(
            "SELECT session_id, term, epoch, cwd, state FROM convs WHERE role='banto' AND surface='sdk'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap()
}

/// A live banto makes it exit 7. Otherwise it picks a UUID, makes a convs row and starts the host with
/// `--session-id <UUID>`. A row that never claimed is made lost by status after the wait (`BANTO_SDK_CLAIM_GRACE_MS`).
#[test]
fn banto_start_sdk_launches_host_with_session_id() {
    let s = Sandbox::new();
    s.seed_job(JOB, "active");
    // the claude that registered (this test process) is alive
    run(s.banto().args(["banto", "register"]), None).ok();
    run(&mut start_cmd(&s), None).fails(7);
    assert!(!s.dir.join("hc-run.0.args").exists());

    // the claude that registered has ended (a register over a live one is refused, so the ledger pid is pointed away)
    set_term_pid(&s, BANTO_TERM, dead_pid());
    run(&mut start_cmd(&s), None).ok();
    let args = s.hc_run_args(0);
    let sid = arg_after(&args, "--session-id").expect("has --session-id");
    // UUID v4 (8-4-4-4-12 hex, version digit 4, variant digit 8 to b)
    let parts: Vec<&str> = sid.split('-').collect();
    assert_eq!(
        parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
        vec![8, 4, 4, 4, 12],
        "{sid}"
    );
    assert!(
        sid.chars().all(|c| c == '-' || c.is_ascii_hexdigit()),
        "{sid}"
    );
    assert!(parts[2].starts_with('4'), "{sid}");
    assert!("89ab".contains(&parts[3][..1]), "{sid}");

    let (csid, term, epoch, _, state) = banto_conv(&s);
    assert_eq!(csid, sid);
    assert_eq!(arg_after(&args, "--term").as_deref(), Some(term.as_str()));
    assert_eq!(arg_after(&args, "--role").as_deref(), Some("banto"));
    assert_eq!(arg_after(&args, "--epoch"), Some(epoch.to_string()));
    assert_eq!(state, None);
    // the host's env and the banto hooks given to claude
    assert!(args.iter().any(|a| a == "BANTO_SURFACE=sdk"), "{args:?}");
    assert!(
        args.iter().any(|a| a
            == &format!(
                "{}={}",
                claude::SILENT_TURN_REMINDER_VAR,
                claude::SILENT_TURN_REMINDER_OFF
            )),
        "{args:?}"
    );
    assert!(
        args.iter()
            .any(|a| a == &format!("BANTO_ROOT={}", s.root().display())),
        "{args:?}"
    );
    assert!(
        args.iter().any(|a| a.starts_with("BANTO_BIN=/")),
        "{args:?}"
    );
    assert_eq!(
        arg_after(&args, "--plugin-dir"),
        Some(
            s.dir
                .join(".local/share/banto/plugin")
                .display()
                .to_string()
        )
    );
    let dash = args.iter().rposition(|a| a == "--").unwrap();
    assert_eq!(args[dash + 1], s.dir.join("claude").display().to_string());

    // a row before its claim is not lost within the wait; after it, lost
    run(s.cmd().args(["status", "--json"]), None).ok();
    assert_eq!(banto_conv(&s).4, None);
    run(
        s.cmd()
            .env(names::env_var("SDK_CLAIM_GRACE_MS"), "0")
            .args(["status", "--json"]),
        None,
    )
    .ok();
    assert_eq!(banto_conv(&s).4.as_deref(), Some("lost"));
}

/// The banto cwd of the personal config shows in the host's arguments and convs.cwd. claude always gets
/// `--permission-mode auto`, and start passes even with the retired `[banto] permission_mode` left in the config. The
/// default cwd is the banto home.
#[test]
fn banto_start_sdk_uses_cwd_from_config_and_always_auto() {
    let s = Sandbox::new();
    let work = s.dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let work = work.canonicalize().unwrap();
    s.write_config(&format!(
        "schema = 1\n[banto]\ncwd = \"{}\"\npermission_mode = \"default\"\n",
        work.display()
    ));
    run(&mut start_cmd(&s), None).ok();
    let args = s.hc_run_args(0);
    assert_eq!(arg_after(&args, "--cwd"), Some(work.display().to_string()));
    assert_eq!(
        arg_after(&args, "--permission-mode").as_deref(),
        Some("auto")
    );
    assert_eq!(banto_conv(&s).3, work.display().to_string());
    // the banto's start arguments remove the tools that make artifacts
    assert!(
        args.iter().any(|a| a
            == "--disallowedTools=Artifact,mcp__claude_ai_Claude_Docs__create,mcp__claude_ai_Claude_Docs__update,mcp__claude_ai_Claude_Docs__delete,mcp__claude_ai_Claude_Docs__batch,mcp__claude-artifacts__create_from_type,mcp__claude-artifacts__edit_version,mcp__claude-artifacts__publish_version,mcp__claude-artifacts__publish_files,mcp__claude-artifacts__reply_comment,mcp__claude-artifacts__db_write,mcp__claude-artifacts__delete_artifact,mcp__claude-artifacts__upload_asset"),
        "{args:?}"
    );
    // the banto's built-in tools are an allow list
    assert!(
        args.iter().any(|a| a
            == "--tools=Bash,Read,Edit,Write,Glob,Grep,AskUserQuestion,Agent,ToolSearch,WebSearch,WebFetch,Monitor,TaskStop,EndConversation"),
        "{args:?}"
    );

    // the default is the banto home under the state root, made by start (not the folder start ran in)
    let d = Sandbox::new();
    let here = d.dir.join("here");
    std::fs::create_dir_all(&here).unwrap();
    run(start_cmd(&d).current_dir(&here), None).ok();
    let args = d.hc_run_args(0);
    let home = d.root().join("banto/home");
    assert!(home.join("CLAUDE.md").is_file());
    assert_eq!(arg_after(&args, "--cwd"), Some(home.display().to_string()));
    assert_eq!(
        arg_after(&args, "--permission-mode").as_deref(),
        Some("auto")
    );
    assert_eq!(banto_conv(&d).3, home.display().to_string());
}

/// Makes the banto's conversation (surface sdk) and claims it as the host (the owner is this test process).
fn claimed_banto(s: &Sandbox, sock: &std::path::Path) {
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, sock)
             VALUES (?1, ?2, NULL, 'banto', 'sdk', 1, '/work', ?3)",
            rusqlite::params![CONV_SID, TERM, sock.to_string_lossy()],
        )
        .unwrap();
    run(
        s.cmd().args([
            "sdk",
            "claim",
            TERM,
            "--epoch",
            "1",
            "--pid",
            &std::process::id().to_string(),
            "--cc-version",
            "9.9.9",
        ]),
        None,
    )
    .ok();
}

/// `sdk state` writes convs and terms.status, and only when idle hands undelivered messages for the banto to the host.
#[test]
fn sdk_state_updates_terms_status_and_delivers_when_idle() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let id = s.insert_message("question", "lead", "banto", "note");

    run(s.cmd().args(["sdk", "state", TERM, "working"]), None).ok();
    assert_eq!(s.term_status(TERM).as_deref(), Some("working"));
    assert_eq!(conv_state(&s, TERM).as_deref(), Some("working"));
    assert!(h.inputs().is_empty());
    assert_eq!(s.delivery_count(id, Some("sent")), 0);

    let o = run(s.cmd().args(["sdk", "state", TERM, "idle"]), None);
    o.ok();
    assert_eq!(s.term_status(TERM).as_deref(), Some("idle"));
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    assert!(
        inputs[0]["text"]
            .as_str()
            .unwrap()
            .contains(&format!("question {id}")),
        "{inputs:?}"
    );
    assert_eq!(s.delivery_count(id, Some("sent")), 1, "{}", o.stdout);
}

/// A lead's post goes to an SDK host banto as POST /input on the socket, not hc send.
#[test]
fn deliver_to_sdk_host_posts_input() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let o = run(s.lead().args(["post", "info", "--wake"]), Some("note"));
    o.ok();
    let id = o.message_id();
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?} {}", o.stdout);
    let text = inputs[0]["text"].as_str().unwrap();
    assert!(text.contains(&format!("info {id}")), "{text}");
    assert!(
        !inputs[0]["input_id"].as_str().unwrap_or("").is_empty(),
        "{inputs:?}"
    );
    assert_eq!(s.delivery_count(id, Some("sent")), 1, "{}", o.stdout);
}

/// A host that closes without input_passed leaves it undelivered; with it, delivered.
#[test]
fn deliver_marks_done_only_after_input_passed() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(false);
    claimed_banto(&s, &h.path);
    let id = s.insert_message("question", "lead", "banto", "note");
    run(s.cmd().args(["sdk", "state", TERM, "idle"]), None).ok();
    assert_eq!(h.inputs().len(), 1);
    assert_eq!(s.delivery_count(id, Some("sent")), 0);

    h.pass.store(true, std::sync::atomic::Ordering::SeqCst);
    let o = run(s.cmd().args(["sdk", "state", TERM, "idle"]), None);
    o.ok();
    assert_eq!(h.inputs().len(), 2);
    assert_eq!(s.delivery_count(id, Some("sent")), 1, "{}", o.stdout);
}

/// A host that took POST /input but did not pass it within the limit keeps it and passes it at its next idle: the next
/// idle does not post the same message again (the agent would get it twice).
#[test]
fn deliver_does_not_post_again_what_the_host_kept_past_the_limit() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(false);
    h.stall.store(true, std::sync::atomic::Ordering::SeqCst);
    claimed_banto(&s, &h.path);
    let id = s.insert_message("question", "lead", "banto", "note");
    run(
        s.cmd()
            .env(names::env_var("SDK_PASS_MS"), "300")
            .args(["sdk", "state", TERM, "idle"]),
        None,
    )
    .ok();
    assert_eq!(h.inputs().len(), 1);
    // the host passed it on its own later and is idle again
    h.stall.store(false, std::sync::atomic::Ordering::SeqCst);
    h.pass.store(true, std::sync::atomic::Ordering::SeqCst);
    let o = run(s.cmd().args(["sdk", "state", TERM, "idle"]), None);
    o.ok();
    assert_eq!(h.inputs().len(), 1, "{:?} {}", h.inputs(), o.stdout);
    assert_eq!(s.delivery_count(id, Some("sent")), 1, "{}", o.stdout);
}

/// While the registered banto is an SDK conversation in the ledger (convs), the watcher does nothing even without
/// `BANTO_SURFACE=sdk` and with message that wakes the banto (`ask::banto_is_sdk`)
#[test]
fn watch_noop_for_sdk_surface() {
    let s = Sandbox::seeded();
    s.hc();
    run(s.lead().args(["post", "info", "--wake"]), Some("note")).ok();
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, state)
             VALUES (?1, ?2, NULL, 'banto', 'sdk', 1, '/work', 'idle')",
            rusqlite::params![CONV_SID, BANTO_TERM],
        )
        .unwrap();
    let mut c = s.cmd();
    s.with_hc(&mut c);
    c.env("HC_TERMINAL_ID", BANTO_TERM).args(["hook", "watch"]);
    let o = Bg::spawn(
        &mut c,
        &serde_json::json!({"session_id": BANTO_SID, "hook_event_name": "Stop"}).to_string(),
    )
    .wait_for(std::time::Duration::from_secs(5))
    .expect("ends at once");
    assert_eq!((o.code, o.stderr.as_str()), (0, ""));
}

/// The host's tab goes in the space of the ledger's current banto terminal (not of the terminal that ran it).
#[test]
fn banto_start_sdk_uses_banto_space() {
    let s = Sandbox::new();
    let mut c = start_cmd(&s);
    run(
        s.banto()
            .env(names::env_var(names::DEV), "1")
            .env(names::env_var("DEV_CLAUDE_PID"), dead_pid().to_string())
            .args(["banto", "register"]),
        None,
    )
    .ok();
    for (t, sp) in [(BANTO_TERM, "space-a"), ("term-shell-b", "space-b")] {
        s.set_status(t, "idle");
        s.set_labels(t, &serde_json::json!({ (names::HERDR_SPACE_LABEL): sp }));
    }
    run(c.env("HC_TERMINAL_ID", "term-shell-b"), None).ok();
    let args = s.hc_run_args(0);
    assert!(
        args.iter()
            .any(|a| a == &format!("{}=space-a", names::HERDR_SPACE_LABEL)),
        "{args:?}"
    );
}

// ---- banto handoff -----------------------------------------------------------------------------------------------

/// Puts a handoff memo as the SDK banto (the conversation is CONV_SID of claimed_banto).
fn sdk_handoff(s: &Sandbox) {
    let p = s.dir.join("memo.md");
    std::fs::write(
        &p,
        "## Where we left off\nA\n\n## On hold\nnone\n\n## User preferences\nshort\n",
    )
    .unwrap();
    run(
        s.cmd()
            .env("HC_TERMINAL_ID", TERM)
            .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
            .env(names::env_var("SURFACE"), "sdk")
            .args(["banto", "handoff", "--file"])
            .arg(&p),
        None,
    )
    .ok();
}

/// Reports a status as the host (with the fakes of the host, claude and hc that the handoff starts).
fn host_state(s: &Sandbox, state: &str, epoch: i64) -> Out {
    for f in ["claude", "bnt-sdk-host"] {
        let p = s.dir.join(f);
        std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        make_executable(&p);
    }
    let mut c = s.cmd();
    s.with_hc(&mut c);
    c.env(Tool::Claude.var(), s.dir.join("claude"))
        .env(Tool::SdkHost.var(), s.dir.join("bnt-sdk-host"))
        .args(["sdk", "state", TERM, state, "--epoch", &epoch.to_string()]);
    let o = run(&mut c, None);
    o.ok();
    o
}

/// When an SDK banto passes handoff --file, at the end of the turn (idle) it closes the conversation, makes a row with
/// a new session-id and generation + 1 for the same terminal and starts the host again. A message posted during the
/// handoff is not given to the old conversation, and given once to the new one.
#[test]
fn sdk_banto_handoff_relaunches_with_new_session() {
    relaunch_flow(true);
}

/// A message posted while the host is idle after the handoff request also skips the old conversation and goes once to the new one.
#[test]
fn sdk_banto_handoff_holds_message_posted_while_idle() {
    relaunch_flow(false);
}

/// The handoff closes the old conversation but leaves terms.status alone: the terminal name belongs to the new
/// conversation, whose claim makes it idle (until then it keeps the old state, not closed).
#[test]
fn sdk_banto_handoff_closes_the_old_conversation_without_closing_its_terminal() {
    let s = Sandbox::seeded();
    s.hc();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    sdk_handoff(&s);
    host_state(&s, "idle", 1);
    assert!(
        s.wait_until(std::time::Duration::from_secs(30), || s
            .dir
            .join("hc-status")
            .join(TERM)
            .exists()),
        "the host starts again"
    );
    let state: Option<String> = s
        .db()
        .query_row(
            "SELECT state FROM convs WHERE session_id=?1",
            [CONV_SID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state.as_deref(), Some("closed"));
    assert_eq!(s.term_status(TERM).as_deref(), Some("idle"));
}

/// `working`: whether the host is working (in a turn) or idle at the post.
fn relaunch_flow(working: bool) {
    let s = Sandbox::seeded();
    s.hc();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    // put the memo; no restart yet
    if working {
        h.busy.store(true, std::sync::atomic::Ordering::SeqCst);
        host_state(&s, "working", 1);
    }
    sdk_handoff(&s);
    let o = run(
        s.lead().args(["post", "info", "--wake"]),
        Some("during the handoff"),
    );
    o.ok();
    let id = o.message_id();
    assert!(!s.dir.join("hc-run.0.args").exists());

    // the turn ends
    h.busy.store(false, std::sync::atomic::Ordering::SeqCst);
    host_state(&s, "idle", 1);
    // the fake hc's run makes the argument file, writes it, and only then puts the terminal status (hc-status)
    assert!(
        s.wait_until(std::time::Duration::from_secs(30), || s
            .dir
            .join("hc-status")
            .join(TERM)
            .exists()),
        "the host starts again"
    );
    assert!(
        h.inputs().is_empty(),
        "not given to the old conversation: {:?}",
        h.inputs()
    );
    let rows: Vec<(String, i64, Option<String>)> = {
        let db = s.db();
        let mut st = db
            .prepare("SELECT session_id, epoch, state FROM convs WHERE term=?1 ORDER BY epoch")
            .unwrap();
        st.query_map([TERM], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        (rows[0].0.as_str(), rows[0].1, rows[0].2.as_deref()),
        (CONV_SID, 1, Some("closed"))
    );
    let new_sid = rows[1].0.clone();
    assert_ne!(new_sid, CONV_SID);
    assert_eq!((rows[1].1, rows[1].2.as_deref()), (2, None));
    let args = s.hc_run_args(0);
    assert_eq!(arg_after(&args, "--session-id"), Some(new_sid.clone()));
    assert_eq!(arg_after(&args, "--epoch").as_deref(), Some("2"));
    assert_eq!(arg_after(&args, "--term").as_deref(), Some(TERM));
    assert_eq!(
        arg_after(&args, "--permission-mode").as_deref(),
        Some("auto")
    );
    // the old row ran in /work; the new host and row use the banto home, written before it is used
    let home = s.root().join("banto/home");
    assert!(home.join("CLAUDE.md").is_file());
    assert_eq!(arg_after(&args, "--cwd"), Some(home.display().to_string()));
    let new_cwd: String = s
        .db()
        .query_row(
            "SELECT cwd FROM convs WHERE session_id=?1",
            [&new_sid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(new_cwd, home.display().to_string());
    let ev: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM events WHERE ev=?1 AND json_extract(data,'$.op')='relaunch'",
            [names::BANTO_HANDOFF_EVENT],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ev, 1);

    // when the new host claims on the same socket and reports idle, the message from the handoff is given once
    drop(h);
    let h2 = FakeHost::start_at(&std::path::PathBuf::from(
        s.db()
            .query_row(
                "SELECT sock FROM convs WHERE session_id=?1",
                [&new_sid],
                |r| r.get::<_, String>(0),
            )
            .unwrap(),
    ));
    run(
        s.cmd().args([
            "sdk",
            "claim",
            TERM,
            "--epoch",
            "2",
            "--pid",
            &std::process::id().to_string(),
            "--cc-version",
            "9.9.9",
        ]),
        None,
    )
    .ok();
    host_state(&s, "idle", 2);
    host_state(&s, "idle", 2);
    let inputs = h2.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    assert!(
        inputs[0]["text"]
            .as_str()
            .unwrap()
            .contains(&format!("info {id}")),
        "{inputs:?}"
    );
    assert_eq!(s.delivery_count(id, Some("sent")), 1);
    assert_eq!(run_args_count(&s), 1, "one restart");
}

fn run_args_count(s: &Sandbox) -> usize {
    (0..10)
        .filter(|n| s.dir.join(format!("hc-run.{n}.args")).exists())
        .count()
}

/// The hold of that conversation's row in the convs of status --json.
fn conv_hold(s: &Sandbox, sid: &str) -> Value {
    let o = run(s.cmd().args(["status", "--json", "--no-hc"]), None);
    o.ok();
    let v: Value = serde_json::from_str(&o.stdout).unwrap();
    v["convs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["session_id"] == sid)
        .unwrap_or_else(|| panic!("no row for {sid}: {}", o.stdout))["hold"]
        .clone()
}

/// The handoff block: handoff --file blocks the host, starts the new host blocked too, hands the unprocessed prompts of
/// the old conversation through the block to the new one, then lifts it. Meanwhile status convs has a hold; then null.
#[test]
fn sdk_banto_handoff_holds_until_first_prompt_and_carries_unprocessed() {
    let s = Sandbox::seeded();
    s.hc();
    let h = FakeHost::start(true);
    *h.close_reply.lock().unwrap() = serde_json::json!({"ok": true,
        "unprocessed": [{"input_id": "in-1", "text": "the prompt just before the handoff"}]})
    .to_string();
    claimed_banto(&s, &h.path);
    sdk_handoff(&s);
    let holds = h.holds();
    assert_eq!(holds.len(), 1, "{holds:?}");
    assert_eq!(holds[0]["reason"], "handoff");
    assert!(holds[0]["ttl_ms"].as_u64().unwrap() > 0, "{holds:?}");
    assert_eq!(conv_hold(&s, CONV_SID)["reason"], "handoff");

    host_state(&s, "idle", 1);
    assert!(
        s.wait_until(std::time::Duration::from_secs(30), || s
            .dir
            .join("hc-status")
            .join(TERM)
            .exists()),
        "the host starts again"
    );
    let args = s.hc_run_args(0);
    assert_eq!(arg_after(&args, "--hold").as_deref(), Some("handoff"));
    assert!(
        arg_after(&args, "--hold-ttl-ms")
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|n| n > 0),
        "{args:?}"
    );
    let new_sid = arg_after(&args, "--session-id").unwrap();
    assert_eq!(conv_hold(&s, &new_sid)["reason"], "handoff");

    drop(h);
    let h2 = FakeHost::start_at(&std::path::PathBuf::from(
        s.db()
            .query_row(
                "SELECT sock FROM convs WHERE session_id=?1",
                [&new_sid],
                |r| r.get::<_, String>(0),
            )
            .unwrap(),
    ));
    run(
        s.cmd().args([
            "sdk",
            "claim",
            TERM,
            "--epoch",
            "2",
            "--pid",
            &std::process::id().to_string(),
            "--cc-version",
            "9.9.9",
        ]),
        None,
    )
    .ok();
    host_state(&s, "idle", 2);
    let inputs = h2.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    assert_eq!(inputs[0]["text"], "the prompt just before the handoff");
    assert_eq!(inputs[0]["through_hold"], true);
    assert_eq!(h2.holds(), vec![serde_json::json!({"release": true})]);
    assert_eq!(conv_hold(&s, &new_sid), Value::Null);
    assert_eq!(conv_hold(&s, CONV_SID), Value::Null);
}

/// Puts a handoff memo as the SDK banto of conversation `sid`.
fn sdk_handoff_as(s: &Sandbox, sid: &str) {
    let p = s.dir.join("memo.md");
    std::fs::write(
        &p,
        "## Where we left off\nB\n\n## On hold\nnone\n\n## User preferences\nshort\n",
    )
    .unwrap();
    run(
        s.cmd()
            .env("HC_TERMINAL_ID", TERM)
            .env("CLAUDE_CODE_SESSION_ID", sid)
            .env(names::env_var("SURFACE"), "sdk")
            .args(["banto", "handoff", "--file"])
            .arg(&p),
        None,
    )
    .ok();
}

/// After a handoff: waits for the `n`-th start of the host (hc run), then puts a fake host in place of `old` on the new
/// conversation's socket and claims epoch `epoch` with it. Returns the host and the new conversation.
fn relaunched(s: &Sandbox, old: FakeHost, n: usize, epoch: i64) -> (FakeHost, String) {
    let args = s.dir.join(format!("hc-run.{n}.args"));
    assert!(
        s.wait_until(std::time::Duration::from_secs(30), || args.exists()),
        "the host starts again"
    );
    let sid = arg_after(&s.hc_run_args(n), "--session-id").unwrap();
    let sock: String = s
        .db()
        .query_row("SELECT sock FROM convs WHERE session_id=?1", [&sid], |r| {
            r.get(0)
        })
        .unwrap();
    drop(old);
    let h = FakeHost::start_at(&std::path::PathBuf::from(sock));
    run(
        s.cmd().args([
            "sdk",
            "claim",
            TERM,
            "--epoch",
            &epoch.to_string(),
            "--pid",
            &std::process::id().to_string(),
            "--cc-version",
            "9.9.9",
        ]),
        None,
    )
    .ok();
    (h, sid)
}

/// A message the old conversation got and left unread is not lost to the new one: with nothing to carry over, the
/// new conversation still gets a start text, which gives it a turn (handoff::wake's note and unread counts come with
/// the first turn).
#[test]
fn sdk_banto_handoff_with_nothing_carried_tells_the_new_conversation_of_unread() {
    let s = Sandbox::seeded();
    s.hc();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let o = run(
        s.lead().args(["post", "info", "--wake"]),
        Some("before the handoff"),
    );
    o.ok();
    let id = o.message_id();
    host_state(&s, "idle", 1);
    assert_eq!(s.delivery_count(id, Some("sent")), 1, "{:?}", h.inputs());
    sdk_handoff(&s);
    host_state(&s, "idle", 1);
    let (h2, _) = relaunched(&s, h, 0, 2);
    host_state(&s, "idle", 2);
    let inputs = h2.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    assert!(
        inputs[0]["text"].as_str().unwrap().contains("inbox"),
        "{inputs:?}"
    );
    assert_eq!(inputs[0]["through_hold"], true);
}

/// A conversation replaced before it got its start text passes that text on to the next conversation.
#[test]
fn sdk_banto_handoff_before_the_start_text_passes_it_on() {
    let s = Sandbox::seeded();
    s.hc();
    let h = FakeHost::start(true);
    *h.close_reply.lock().unwrap() = serde_json::json!({"ok": true,
        "unprocessed": [{"input_id": "in-1", "text": "the words before the first handoff"}]})
    .to_string();
    claimed_banto(&s, &h.path);
    sdk_handoff(&s);
    host_state(&s, "idle", 1);
    let (h2, sid2) = relaunched(&s, h, 0, 2);
    // the user's words keep the new conversation working, so its start text waits for its idle, and it hands off again
    host_state(&s, "working", 2);
    sdk_handoff_as(&s, &sid2);
    host_state(&s, "idle", 2);
    assert!(h2.inputs().is_empty(), "{:?}", h2.inputs());
    let (h3, _) = relaunched(&s, h2, 1, 3);
    host_state(&s, "idle", 3);
    let inputs = h3.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    assert!(
        inputs[0]["text"]
            .as_str()
            .unwrap()
            .contains("the words before the first handoff"),
        "{inputs:?}"
    );
}

/// A terminal banto is not restarted after handoff --file (it only suggests /clear).
#[test]
fn terminal_banto_handoff_does_not_relaunch() {
    let s = Sandbox::seeded();
    s.hc();
    let p = s.dir.join("memo.md");
    std::fs::write(
        &p,
        "## Where we left off\nA\n\n## On hold\nnone\n\n## User preferences\nshort\n",
    )
    .unwrap();
    let o = run(s.banto().args(["banto", "handoff", "--file"]).arg(&p), None);
    o.ok();
    assert!(o.stdout.contains("/clear"), "{}", o.stdout);
    assert_eq!(run_args_count(&s), 0);
    let n: i64 = s
        .db()
        .query_row("SELECT count(*) FROM convs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

/// The banto's bnt with a fake hc, claude and host (start and reopen that start a job's lead in the host).
fn lead_host_cmd(s: &Sandbox) -> std::process::Command {
    for f in ["claude", "bnt-sdk-host"] {
        let p = s.dir.join(f);
        std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        make_executable(&p);
    }
    let mut c = s.banto();
    s.with_hc(&mut c);
    c.env(Tool::Claude.var(), s.dir.join("claude"))
        .env(Tool::SdkHost.var(), s.dir.join("bnt-sdk-host"));
    c
}

/// Claims as the host of a surface sdk lead and reports idle (the owner is this test process).
fn lead_host_idle(s: &Sandbox, term: &str, epoch: i64) {
    run(
        s.cmd().args([
            "sdk",
            "claim",
            term,
            "--epoch",
            &epoch.to_string(),
            "--pid",
            &std::process::id().to_string(),
            "--cc-version",
            "9.9.9",
        ]),
        None,
    )
    .ok();
    run(s.cmd().args(["sdk", "state", term, "idle"]), None).ok();
}

/// A surface sdk lead also gets Artifact in claude's `--tools=` only for an --artifact job.
#[test]
fn sdk_lead_gets_artifact_only_when_asked() {
    for (artifact, short) in [(true, "alpha"), (false, "beta")] {
        let s = Sandbox::new();
        s.hc();
        run(s.banto().args(["banto", "register"]), None).ok();
        let mut c = lead_host_cmd(&s);
        c.args([
            "start",
            "--project",
            "proj",
            "--kind",
            "scratch",
            "--surface",
            "sdk",
        ]);
        if artifact {
            c.arg("--artifact");
        }
        run(
            c.args([short, &format!("{short}-x")]),
            Some("job that builds"),
        )
        .ok();
        let t = tools_of(&s.hc_run_args(0));
        assert!(!t.is_empty(), "no --tools=");
        assert_eq!(t.iter().any(|x| x == "Artifact"), artifact, "{t:?}");
    }
}

/// The start text of an sdk lead goes to POST /input at the idle after the claim, before messages; the message goes at
/// the next idle. After reopen (resume) the start text is not given again, only the resume notice, once.
#[test]
fn sdk_lead_first_prompt_before_message_and_not_again_on_resume() {
    let s = Sandbox::new();
    s.hc();
    run(s.banto().args(["banto", "register"]), None).ok();
    run(
        lead_host_cmd(&s)
            .args(["start", "--project", "proj", "--kind", "scratch"])
            .args(["--surface", "sdk", "alpha", "alpha-x"]),
        Some("first job"),
    )
    .ok();
    let h = FakeHost::start(true);
    let (sid, job): (String, String) = s
        .db()
        .query_row(
            "SELECT session_id, job FROM convs WHERE term='bnt-alpha'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    s.db()
        .execute(
            "UPDATE convs SET sock=?1 WHERE session_id=?2",
            rusqlite::params![h.path.display().to_string(), sid],
        )
        .unwrap();
    let first: String = s
        .db()
        .query_row(
            "SELECT value FROM meta WHERE key=?1",
            [format!("{}{sid}", names::SDK_PROMPT_META)],
            |r| r.get(0),
        )
        .unwrap();
    let message: i64 = s
        .db()
        .query_row(
            "SELECT id FROM messages WHERE job=?1 AND kind='request'",
            [&job],
            |r| r.get(0),
        )
        .unwrap();
    let text = |i: usize| h.inputs()[i]["text"].as_str().unwrap().to_string();

    lead_host_idle(&s, "bnt-alpha", 1);
    assert_eq!(h.inputs().len(), 1, "{:?}", h.inputs());
    assert_eq!(text(0), first);
    run(s.cmd().args(["sdk", "state", "bnt-alpha", "idle"]), None).ok();
    assert_eq!(h.inputs().len(), 2, "{:?}", h.inputs());
    assert!(
        text(1).contains(&format!("request {message}")),
        "{}",
        text(1)
    );

    // reopen after the host died is a resume of the same conversation (generation 2); the start text is not given again
    run(s.cmd().args(["sdk", "state", "bnt-alpha", "lost"]), None).ok();
    s.set_status("bnt-alpha", "finished");
    run(lead_host_cmd(&s).args(["reopen", &job]), None).ok();
    lead_host_idle(&s, "bnt-alpha", 2);
    run(s.cmd().args(["sdk", "state", "bnt-alpha", "idle"]), None).ok();
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 3, "{inputs:?}");
    assert!(!text(2).contains(&first), "{}", text(2));
    assert!(
        text(2).contains(&format!("request {message}")),
        "{}",
        text(2)
    );
}

/// The banto's registered terminal.
fn registered_banto(s: &Sandbox) -> String {
    s.db()
        .query_row("SELECT name FROM terms WHERE role='banto'", [], |r| {
            r.get(0)
        })
        .unwrap()
}

/// With another live banto (registered by this test process) `banto start --sdk` is exit 7. With `--take-over` it
/// starts, the registration moves to the new terminal, and events keep take_over and the previous pid.
#[test]
fn banto_start_sdk_take_over_replaces_live_banto() {
    let s = Sandbox::new();
    run(s.banto().args(["banto", "register"]), None).ok();
    let me = std::process::id().to_string();
    run(&mut start_cmd(&s), None).fails(7);
    assert_eq!(registered_banto(&s), BANTO_TERM);

    run(start_cmd(&s).arg("--take-over"), None).ok();
    let (_, term, _, _, _) = banto_conv(&s);
    assert_ne!(term, BANTO_TERM);
    assert_eq!(registered_banto(&s), term);
    let ev: String = s
        .db()
        .query_row(
            "SELECT data FROM events WHERE json_extract(data, '$.op')='banto-register' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let ev: Value = serde_json::from_str(&ev).unwrap();
    assert_eq!(ev["take_over"], true, "{ev}");
    assert_eq!(ev["prev_pid"].to_string(), me, "{ev}");
    assert_eq!(ev["term"], term.as_str(), "{ev}");
}

/// A take-over carries nothing from the old conversation, so a message delivered to it and unread is told to the new
/// conversation by its start text.
#[test]
fn banto_start_sdk_take_over_tells_the_new_conversation_of_unread() {
    let s = Sandbox::seeded();
    s.hc();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let o = run(
        s.lead().args(["post", "info", "--wake"]),
        Some("before the take-over"),
    );
    o.ok();
    let id = o.message_id();
    host_state(&s, "idle", 1);
    assert_eq!(s.delivery_count(id, Some("sent")), 1, "{:?}", h.inputs());

    run(start_cmd(&s).arg("--take-over"), None).ok();
    let term: String = s
        .db()
        .query_row(
            "SELECT term FROM convs WHERE role='banto' AND term<>?1",
            [TERM],
            |r| r.get(0),
        )
        .unwrap();
    // the socket path under the sandbox is too long for a Unix socket: the fake host listens at a short one
    let h2 = FakeHost::start(true);
    s.db()
        .execute(
            "UPDATE convs SET sock=?1 WHERE term=?2",
            rusqlite::params![h2.path.to_string_lossy(), term],
        )
        .unwrap();
    let pid = std::process::id().to_string();
    for args in [
        vec![
            "sdk",
            "claim",
            &term,
            "--epoch",
            "1",
            "--pid",
            &pid,
            "--cc-version",
            "9.9.9",
        ],
        vec!["sdk", "state", &term, "idle", "--epoch", "1"],
    ] {
        run(s.cmd().args(args), None).ok();
    }
    let inputs = h2.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
}

/// The Stop of a banto that was taken over tells the new terminal once and then no longer nags, even over the context limit.
#[test]
fn taken_over_banto_stop_tells_once_then_stays_quiet() {
    let s = Sandbox::new();
    run(s.banto().args(["banto", "register"]), None).ok();
    run(start_cmd(&s).arg("--take-over"), None).ok();
    let term = registered_banto(&s);
    // a context far over the 1k limit
    let tr = s.dir.join("transcript.jsonl");
    let usage = serde_json::json!({"input_tokens": 50_000, "output_tokens": 10});
    std::fs::write(
        &tr,
        format!(
            "{}\n",
            serde_json::json!({"type": "assistant", "message": {"role": "assistant", "usage": usage}})
        ),
    )
    .unwrap();
    let stop = || {
        let mut c = s.banto();
        c.env(names::env_var("CONTEXT_K"), "1")
            .args(["hook", "stop"]);
        let o = run(
            &mut c,
            Some(
                &serde_json::json!({"session_id": BANTO_SID, "hook_event_name": "Stop",
                    "stop_hook_active": false, "transcript_path": tr})
                .to_string(),
            ),
        );
        o.ok();
        o.stdout.trim().to_string()
    };
    let first: Value = serde_json::from_str(&stop()).expect("the first one blocks");
    assert_eq!(first["decision"], "block");
    assert!(first["reason"].as_str().unwrap().contains(&term), "{first}");
    assert_eq!(stop(), "", "no nag the second time");
}

/// When hc run fails in a start that takes over from a live SDK banto, the old conversation stays open and the registration stays.
#[test]
fn failed_take_over_keeps_previous_sdk_banto_open() {
    let s = Sandbox::new();
    run(s.cmd().args(["status", "--no-hc"]), None).ok();
    claimed_banto(&s, &s.dir.join("no.sock"));
    let mut c = start_cmd(&s);
    std::fs::write(s.dir.join("hc-run-fail"), "").unwrap();
    let o = run(c.arg("--take-over"), None);
    assert_ne!(o.code, 0, "{}", o.stdout);
    assert_eq!(conv_state(&s, TERM).as_deref(), Some("idle"));
    assert_eq!(registered_banto(&s), TERM);
}

/// The banto claude started by `banto start --sdk` (with or without `--take-over`) has the hc address (not the terminal
/// name) in `HC_TERMINAL_ID`. After the host's claim (with the same address), `bnt inbox` with that env passes as the banto.
#[test]
fn sdk_banto_is_banto_by_hc_address() {
    const ADDR: &str = "t2g7";
    for take_over in [false, true] {
        let s = Sandbox::new();
        if take_over {
            run(s.banto().args(["banto", "register"]), None).ok();
        }
        let mut c = start_cmd(&s);
        if take_over {
            c.arg("--take-over");
        }
        run(&mut c, None).ok();
        let (sid, term, _, _, _) = banto_conv(&s);
        assert_ne!(term, ADDR);
        let me = std::process::id().to_string();
        run(
            s.cmd().env("HC_TERMINAL_ID", ADDR).args([
                "sdk",
                "claim",
                &term,
                "--epoch",
                "1",
                "--pid",
                &me,
                "--cc-version",
                "9.9.9",
            ]),
            None,
        )
        .ok();
        run(
            s.cmd()
                .env("HC_TERMINAL_ID", ADDR)
                .env("CLAUDE_CODE_SESSION_ID", &sid)
                .env(names::env_var(names::SURFACE), "sdk")
                .arg("inbox"),
            None,
        )
        .ok();
        // another address is not the banto
        run(
            s.cmd()
                .env("HC_TERMINAL_ID", "t9z9")
                .env("CLAUDE_CODE_SESSION_ID", &sid)
                .arg("inbox"),
            None,
        )
        .fails(3);
    }
}

/// When the ui answers a ledger ask, a wake text goes to the idle SDK banto (not while working; at a later idle). Once
/// per conversation, and not at all after the banto read it in the inbox, even in a new conversation.
#[test]
fn answered_ask_wakes_idle_sdk_banto_until_inbox() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    run(s.cmd().args(["sdk", "state", TERM, "idle"]), None).ok();
    s.db()
        .execute(
            r#"INSERT INTO asks(at, job, asker, questions, state) VALUES (1, ?1, 'banto',
               '[{"question":"q1","header":"","options":[{"label":"A","description":""},{"label":"B","description":""}],"recommend_index":1,"multi_select":false}]',
               'open')"#,
            [JOB],
        )
        .unwrap();
    h.busy.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut ui = s.cmd();
    s.as_ui(&mut ui)
        .args(["ask", "answer", "a1", "--choice", "1=2"]);
    run(&mut ui, None).ok();
    assert!(h.inputs().is_empty(), "{:?}", h.inputs());

    h.busy.store(false, std::sync::atomic::Ordering::SeqCst);
    let idle = |s: &Sandbox| {
        run(s.cmd().args(["sdk", "state", TERM, "idle"]), None)
            .ok()
            .stdout
            .clone()
    };
    let o = idle(&s);
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?} {o}");
    assert!(
        inputs[0]["text"].as_str().unwrap().contains("a1"),
        "{inputs:?}"
    );
    let woke = |s: &Sandbox| -> Option<String> {
        s.db()
            .query_row("SELECT woke_session FROM asks WHERE id=1", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(woke(&s).as_deref(), Some(CONV_SID));
    idle(&s);
    assert_eq!(h.inputs().len(), 1);

    // as if woken in the earlier conversation; the banto reads it in the inbox
    s.db()
        .execute("UPDATE asks SET woke_session='sid-before' WHERE id=1", [])
        .unwrap();
    run(
        s.cmd()
            .env("HC_TERMINAL_ID", TERM)
            .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
            .env(names::env_var(names::SURFACE), "sdk")
            .arg("inbox"),
        None,
    )
    .ok();
    idle(&s);
    assert_eq!(h.inputs().len(), 1, "{:?}", h.inputs());
}

/// An answered ask the banto has not read wakes it once, at the answer: the idle of the conversation that was woken
/// gives nothing more, and neither do the idles of new conversations of the banto, however many there are
#[test]
fn answered_ask_wakes_a_bounded_number_of_times_over_conversations() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    run(s.cmd().args(["sdk", "state", TERM, "idle"]), None).ok();
    s.db()
        .execute(
            r#"INSERT INTO asks(at, job, asker, questions, state) VALUES (1, ?1, 'banto',
               '[{"question":"q1","header":"","options":[{"label":"A","description":""}],"recommend_index":1,"multi_select":false}]',
               'open')"#,
            [JOB],
        )
        .unwrap();
    let mut ui = s.cmd();
    s.as_ui(&mut ui)
        .args(["ask", "answer", "a1", "--choice", "1=1"]);
    run(&mut ui, None).ok();
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    assert!(
        inputs[0]["text"].as_str().unwrap().contains("a1"),
        "{inputs:?}"
    );
    let idle = |s: &Sandbox| {
        run(s.cmd().args(["sdk", "state", TERM, "idle"]), None).ok();
    };
    idle(&s);
    for n in 2..5 {
        // a new conversation of the banto on the same terminal
        s.db()
            .execute(
                "UPDATE convs SET session_id=?1 WHERE term=?2",
                rusqlite::params![format!("sid-{n}"), TERM],
            )
            .unwrap();
        idle(&s);
    }
    assert_eq!(h.inputs().len(), 1, "{:?}", h.inputs());
}

// ---- the register of an SDK banto and where deliveries go ---------------------------------------------------------

const SDK_ADDR: &str = "t4k1";

/// Makes the banto's conversation (terminal TERM) and claims it as the host from the env of the hc address SDK_ADDR (the owner is this test process).
fn claimed_banto_at_addr(s: &Sandbox) {
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, sock)
             VALUES (?1, ?2, NULL, 'banto', 'sdk', 1, '/work', '/no/such.sock')",
            rusqlite::params![CONV_SID, TERM],
        )
        .unwrap();
    run(
        s.cmd().env("HC_TERMINAL_ID", SDK_ADDR).args([
            "sdk",
            "claim",
            TERM,
            "--epoch",
            "1",
            "--pid",
            &std::process::id().to_string(),
            "--cc-version",
            "9.9.9",
        ]),
        None,
    )
    .ok();
}

/// Even when the registration is the conversation's hc address (a ledger left by an older register), the answer of an
/// ask wakes it as an SDK banto (it is not read as non-SDK and left unwoken or withdrawn).
#[test]
fn answered_ask_wakes_sdk_banto_registered_by_addr() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    run(s.cmd().args(["sdk", "state", TERM, "idle"]), None).ok();
    let db = s.db();
    db.execute("UPDATE terms SET name=?1 WHERE role='banto'", [SDK_ADDR])
        .unwrap();
    db.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)",
        [format!("term_addr:{TERM}"), SDK_ADDR.to_string()],
    )
    .unwrap();
    db.execute(
        r#"INSERT INTO asks(at, job, asker, questions, state) VALUES (1, ?1, 'banto',
           '[{"question":"q1","header":"","options":[{"label":"A","description":""},{"label":"B","description":""}],"recommend_index":1,"multi_select":false}]',
           'open')"#,
        [JOB],
    )
    .unwrap();
    let mut ui = s.cmd();
    s.as_ui(&mut ui)
        .args(["ask", "answer", "a1", "--choice", "1=2"]);
    run(&mut ui, None).ok();
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
}

/// When a claimed SDK banto runs `banto register` from the env of its hc address (HC_TERMINAL_ID=address), the
/// registered terminal stays the conversation's terminal name (the address does not overwrite it).
#[test]
fn sdk_banto_register_from_hc_address_keeps_conv_term() {
    let s = Sandbox::new();
    run(s.cmd().args(["status", "--no-hc"]), None).ok();
    claimed_banto_at_addr(&s);
    for sdk in [false, true] {
        let mut c = s.cmd();
        c.env("HC_TERMINAL_ID", SDK_ADDR)
            .env("CLAUDE_CODE_SESSION_ID", CONV_SID);
        if sdk {
            c.env(names::env_var(names::SURFACE), "sdk");
        }
        run(c.args(["banto", "register"]), None).ok();
        let o = run(s.cmd().args(["status", "--json", "--no-hc"]), None);
        o.ok();
        let v: Value = serde_json::from_str(&o.stdout).unwrap();
        assert_eq!(v["banto"], "term-sdk-1", "sdk={sdk}: {}", o.stdout);
    }
}

/// The SessionStart of an SDK banto's claude before its claim does not read its own conversation waiting for the claim as
/// "another banto", and finishes the restart (the handoff memo). Started with `--take-over`, the registration is a
/// claim-waiting one without a pid until the claim.
#[test]
fn sdk_banto_wake_before_claim_is_not_refused_by_itself() {
    let s = Sandbox::new();
    run(s.banto().args(["banto", "register"]), None).ok();
    run(start_cmd(&s).arg("--take-over"), None).ok();
    let (sid, _, _, _, state) = banto_conv(&s);
    assert_eq!(state, None);
    let dir = s.root().join(names::BANTO_DIR);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(names::HANDOFF_FILE), "## Where we left off\nA\n").unwrap();
    std::fs::write(dir.join(names::HANDOFF_PENDING_FILE), "").unwrap();
    run(
        s.cmd()
            .env("HC_TERMINAL_ID", SDK_ADDR)
            .env(names::env_var(names::SURFACE), "sdk")
            .args(["hook", "session-start"]),
        Some(
            &serde_json::json!({"session_id": sid, "source": "startup", "hook_event_name": "SessionStart"})
                .to_string(),
        ),
    )
    .ok();
    let woke: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM events WHERE ev=?1 AND json_extract(data, '$.op')='wake'",
            [names::BANTO_HANDOFF_EVENT],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(woke, 1);
}

/// When the banto's registration is an SDK banto's hc address (no conversation, no watcher), a delivery to the banto is
/// not silent: it leaves an incident and shows in banto_watch of status.
#[test]
fn banto_message_to_sdk_address_registration_is_not_silent() {
    let s = Sandbox::seeded();
    claimed_banto_at_addr(&s);
    // the state that an older register left by overwriting with the address (pid and session_id are the banto claude's)
    let db = s.db();
    db.execute("UPDATE terms SET name=?1 WHERE role='banto'", [SDK_ADDR])
        .unwrap();
    db.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)",
        rusqlite::params![
            format!("term_pid:{SDK_ADDR}"),
            std::process::id().to_string()
        ],
    )
    .unwrap();
    run(s.lead().args(["post", "info", "--wake"]), Some("note")).ok();
    let n: i64 = db
        .query_row(
            "SELECT count(*) FROM events WHERE ev='incident' AND json_extract(data, '$.term')=?1",
            [SDK_ADDR],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    let o = run(s.cmd().args(["status", "--json", "--no-hc"]), None);
    o.ok();
    let v: Value = serde_json::from_str(&o.stdout).unwrap();
    assert!(v["banto_watch"].is_string(), "{}", o.stdout);
}

/// The SDK banto gets the free-slot wake from `sdk tick` once the load gate opens, once only
#[test]
fn sdk_tick_wakes_sdk_banto_once_after_the_gate_opens() {
    let s = Sandbox::seeded();
    s.hc();
    run(
        s.banto().args([
            "queue",
            "add",
            "--project",
            "p",
            "--kind",
            "scratch",
            "qa",
            "qa-theme",
        ]),
        Some("queued request"),
    )
    .ok();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let load = s.dir.join("loadavg");
    let banto = |args: &[&str]| {
        let mut c = s.cmd();
        s.with_hc(&mut c);
        gate_env(&mut c, "0", "0");
        c.env(names::env_var(names::DEV_LOADAVG_FILE), &load)
            .env(names::env_var("MAX_LEADS"), "4")
            .env("HC_TERMINAL_ID", TERM)
            .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
            .args(args);
        run(&mut c, None)
    };
    std::fs::write(&load, "25").unwrap();
    banto(&["start", "--from-queue", "1"]).fails(12);
    banto(&["sdk", "tick", TERM, "--epoch", "1"]).ok();
    assert!(h.inputs().is_empty(), "{:?}", h.inputs());

    std::fs::write(&load, "10").unwrap();
    banto(&["sdk", "tick", TERM, "--epoch", "1"]).ok();
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    let want = format!(
        "{bin} free slot: leads 1/4, queue 1 can start (qa-theme). {bin} start --from-queue 1",
        bin = names::BIN
    );
    assert!(
        inputs[0]["text"].as_str().unwrap().contains(&want),
        "{inputs:?}"
    );

    banto(&["sdk", "tick", TERM, "--epoch", "1"]).ok();
    banto(&["sdk", "state", TERM, "idle"]).ok();
    assert_eq!(h.inputs().len(), 1, "{:?}", h.inputs());
}

/// One input per tick: with two terminals the second one is told in the next tick
#[test]
fn a_tick_tells_of_one_terminal() {
    let s = Sandbox::seeded();
    s.hc();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let worker = banto_cli::context::Role::Worker("api".into());
    for (role, term) in [
        (banto_cli::context::Role::Lead, LEAD_TERM),
        (worker, "bnt-demox-api"),
    ] {
        let mut hook = Sandbox::hook_process();
        s.open_prompt(&role, term, hook.id());
        drop(hook.stdin.take());
        hook.wait().unwrap();
        s.set_status(term, "blocked");
    }
    let told = || -> i64 {
        s.db()
            .query_row("SELECT count(*) FROM perms WHERE told_at > 0", [], |r| {
                r.get(0)
            })
            .unwrap()
    };
    for (inputs, rows) in [(1, 1), (2, 2), (2, 2)] {
        let mut c = s.cmd();
        s.with_hc(&mut c);
        run(c.args(["sdk", "tick", TERM, "--epoch", "1"]), None).ok();
        assert_eq!((h.inputs().len(), told()), (inputs, rows));
    }
}

/// The tick of an Agent SDK banto tells of a permission prompt whose hook was killed, once
#[test]
fn a_tick_tells_of_a_prompt_whose_hook_was_killed() {
    let s = Sandbox::seeded();
    s.hc();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let mut hook = Sandbox::hook_process();
    let id = s.open_prompt(&banto_cli::context::Role::Lead, LEAD_TERM, hook.id());
    drop(hook.stdin.take());
    hook.wait().unwrap();
    s.set_status(LEAD_TERM, "blocked");
    let tick = || {
        let mut c = s.cmd();
        s.with_hc(&mut c);
        run(c.args(["sdk", "tick", TERM, "--epoch", "1"]), None).ok();
    };
    tick();
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    let told = || -> i64 {
        s.db()
            .query_row(
                "SELECT count(*) FROM events WHERE ev='perm-tell' AND data->>'id'=?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(told(), 1);
    tick();
    assert_eq!(told(), 1);
}

// ---- Rewake for answered asks that were not relayed ----------------------------

/// A lead question message and an ask on it, answered `ago_ms` before now. Returns the message ID
fn answered_ask(s: &Sandbox, ago_ms: i64) -> i64 {
    let q = run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    );
    q.ok();
    let qid = q.message_id();
    answer_ask_on(s, qid, ago_ms);
    qid
}

/// An ask on message `qid`, answered `ago_ms` before now
fn answer_ask_on(s: &Sandbox, qid: i64, ago_ms: i64) {
    let now = banto_cli::timefmt::now_ms();
    s.db()
        .execute(
            r#"INSERT INTO asks(at, job, ref, asker, questions, state, answers, answered_at, answered_by)
               VALUES (1, ?1, ?2, 'banto',
               '[{"question":"q1","header":"","options":[{"label":"A","description":""}],"recommend_index":1,"multi_select":false}]',
               'answered', '[{"question":"q1","answer":"A"}]', ?3, 'ui')"#,
            rusqlite::params![JOB, qid, now - ago_ms],
        )
        .unwrap();
}

fn tick(s: &Sandbox) {
    run(s.cmd().args(["sdk", "tick", TERM, "--epoch", "1"]), None).ok();
}

/// An answer left unrelayed for 4 minutes wakes the idle SDK banto again, naming the message; after the third
/// rewake it stops even when the interval has passed
#[test]
fn sdk_tick_rewakes_banto_for_unrelayed_answer_up_to_the_limit() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let qid = answered_ask(&s, 4 * 60_000);
    // The question message itself was passed to the banto when it was posted
    let before = h.inputs().len();
    tick(&s);
    let inputs = h.inputs();
    assert_eq!(inputs.len(), before + 1, "{inputs:?}");
    let want = format!("{} post answer {qid}", names::BIN);
    assert!(
        inputs[before]["text"].as_str().unwrap().contains(&want),
        "{inputs:?}"
    );
    let rewind = |s: &Sandbox| {
        s.db()
            .execute(
                "UPDATE meta SET value = substr(value, 1, instr(value, ':'))
                   || (CAST(substr(value, instr(value, ':') + 1) AS INTEGER) - 660000)
                 WHERE key LIKE 'ask_rewake:%'",
                [],
            )
            .unwrap();
    };
    for _ in 0..3 {
        rewind(&s);
        tick(&s);
    }
    assert_eq!(h.inputs().len(), before + 3, "{:?}", h.inputs());
}

/// When one unrelayed answer is due for a rewake and another is not due yet, the rewake names both, so the banto
/// relays both in one turn
#[test]
fn sdk_tick_rewake_names_every_unrelayed_answer() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let due = answered_ask(&s, 4 * 60_000);
    let young = s.insert_message("question", "lead", "banto", "another question");
    answer_ask_on(&s, young, 60_000);
    // the banto read both questions
    run(
        s.cmd()
            .env("HC_TERMINAL_ID", TERM)
            .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
            .env(names::env_var(names::SURFACE), "sdk")
            .arg("inbox"),
        None,
    )
    .ok();
    let before = h.inputs().len();
    tick(&s);
    let inputs = h.inputs();
    assert_eq!(inputs.len(), before + 1, "{inputs:?}");
    let text = inputs[before]["text"].as_str().unwrap();
    for qid in [due, young] {
        let want = format!("{} post answer {qid}", names::BIN);
        assert!(text.contains(&want), "{text}");
    }
}

/// No rewake for an answer younger than 3 minutes, nor after `post answer` relayed it
#[test]
fn sdk_tick_does_not_rewake_young_or_relayed_answer() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let qid = answered_ask(&s, 60_000);
    let before = h.inputs().len();
    tick(&s);
    assert_eq!(h.inputs().len(), before, "{:?}", h.inputs());
    s.db()
        .execute("UPDATE asks SET answered_at = answered_at - 240000", [])
        .unwrap();
    run(
        s.cmd()
            .env("HC_TERMINAL_ID", TERM)
            .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
            .env(names::env_var(names::SURFACE), "sdk")
            .arg("inbox"),
        None,
    )
    .ok();
    run(
        s.cmd()
            .env("HC_TERMINAL_ID", TERM)
            .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
            .env(names::env_var(names::SURFACE), "sdk")
            .args(["post", "answer", &qid.to_string()]),
        Some("go with A"),
    )
    .ok();
    tick(&s);
    assert_eq!(h.inputs().len(), before, "{:?}", h.inputs());
}

// ---- The stale notice for the SDK banto --------------------------------------------

/// Message to a worker left undelivered past 30 minutes wakes the idle SDK banto from `sdk tick`, naming the message, and
/// the same message does not wake it again on the next tick
#[test]
fn sdk_tick_gives_stale_notice_once() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let now = banto_cli::timefmt::now_ms();
    let id = s.insert_message_at("request", "lead", "worker:a", "do it", now - 31 * 60_000);
    let before = h.inputs().len();
    tick(&s);
    let inputs = h.inputs();
    assert_eq!(inputs.len(), before + 1, "{inputs:?}");
    let text = inputs[before]["text"].as_str().unwrap();
    assert!(text.contains(&format!("{id} request → worker:a")), "{text}");
    tick(&s);
    assert_eq!(h.inputs().len(), before + 1, "{:?}", h.inputs());
}

/// The tick marks a wake only after the host took it: while the host is working the stale notice is not passed and
/// not marked, so the tick after the host is idle again gives it
#[test]
fn sdk_tick_gives_the_stale_notice_after_the_host_was_working() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let now = banto_cli::timefmt::now_ms();
    let id = s.insert_message_at("request", "lead", "worker:a", "do it", now - 31 * 60_000);
    let before = h.inputs().len();
    h.busy.store(true, std::sync::atomic::Ordering::SeqCst);
    tick(&s);
    assert_eq!(h.inputs().len(), before, "{:?}", h.inputs());
    h.busy.store(false, std::sync::atomic::Ordering::SeqCst);
    tick(&s);
    let inputs = h.inputs();
    assert_eq!(inputs.len(), before + 1, "{inputs:?}");
    let text = inputs[before]["text"].as_str().unwrap();
    assert!(text.contains(&format!("{id} request → worker:a")), "{text}");
}

/// When the reason the tick judged outside the banto's delivery lock is no longer due inside it, the next reason
/// gets its turn in the same tick: the rewake is judged first, the answer is relayed before the tick takes the lock,
/// and the tick gives the stale notice instead
#[test]
fn sdk_tick_gives_the_next_reason_when_the_first_is_gone_inside_the_lock() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let qid = answered_ask(&s, 4 * 60_000);
    let now = banto_cli::timefmt::now_ms();
    let id = s.insert_message_at("request", "lead", "worker:a", "do it", now - 31 * 60_000);
    let before = h.inputs().len();
    let hold = s.dir.join("tick-hold");
    std::fs::write(&hold, "").unwrap();
    let mut c = s.dev();
    c.env(names::env_var(names::DEV_TICK_HOLD), &hold)
        .args(["sdk", "tick", TERM, "--epoch", "1"]);
    let mut t = Bg::spawn(&mut c, "");
    let ready = hold.with_extension("ready");
    assert!(
        s.wait_until(std::time::Duration::from_secs(10), || ready.exists()),
        "the tick judged outside the lock"
    );
    // the banto relays the answer: the ref message is done, so the rewake is no longer due
    s.db()
        .execute(
            "UPDATE messages SET read_at=1, done_at=1 WHERE id=?1",
            [qid],
        )
        .unwrap();
    std::fs::remove_file(&hold).unwrap();
    let o = t
        .wait_for(std::time::Duration::from_secs(20))
        .expect("the tick ends");
    assert_eq!(o.code, 0, "{}", o.stderr);
    let inputs = h.inputs();
    assert_eq!(inputs.len(), before + 1, "{inputs:?}");
    let text = inputs[before]["text"].as_str().unwrap();
    assert!(text.contains(&format!("{id} request → worker:a")), "{text}");
}

// ---- Relayed asks are not shown again ----------------------------------------

/// Three asks on three lead questions are answered on the UI one after another: a1 wakes the banto and the banto
/// reads it with inbox without relaying it, a2 wakes it again, then a3. The last wake notice and the head of `bnt
/// inbox` name a1, a2 and a3, not only the last answer.
#[test]
fn wake_and_inbox_name_every_unrelayed_answered_ask() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    run(s.cmd().args(["sdk", "state", TERM, "idle"]), None).ok();
    for n in 1..=3 {
        let q = run(
            s.lead().args(["post", "question"]),
            Some(&decisions_body(n, false)),
        );
        q.ok();
        s.db()
            .execute(
                r#"INSERT INTO asks(at, job, ref, asker, questions, state) VALUES (1, ?1, ?2, 'banto',
                   '[{"question":"q1","header":"","options":[{"label":"A","description":""}],"recommend_index":1,"multi_select":false}]',
                   'open')"#,
                rusqlite::params![JOB, q.message_id()],
            )
            .unwrap();
    }
    let answer = |s: &Sandbox, id: &str| {
        let mut ui = s.cmd();
        s.as_ui(&mut ui)
            .args(["ask", "answer", id, "--choice", "1=1"]);
        run(&mut ui, None).ok();
    };
    let inbox = |s: &Sandbox| {
        let o = run(
            s.cmd()
                .env("HC_TERMINAL_ID", TERM)
                .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
                .env(names::env_var(names::SURFACE), "sdk")
                .arg("inbox"),
            None,
        );
        o.ok();
        o.stdout.clone()
    };
    answer(&s, "a1");
    inbox(&s);
    answer(&s, "a2");
    answer(&s, "a3");
    let inputs = h.inputs();
    let last = inputs.last().unwrap()["text"].as_str().unwrap().to_string();
    let out = inbox(&s);
    for id in ["a1", "a2", "a3"] {
        assert!(last.contains(id), "{id} not in the wake: {inputs:?}");
        assert!(out.contains(id), "{id} not in inbox: {out}");
    }
}

/// The user answers an ask on the UI, the banto relays it with `post answer`, and the next conversation of the
/// banto is neither woken for the ask nor shown it by `inbox` (its seen_at is set back to NULL, so only the relay keeps it
/// out)
#[test]
fn relayed_ask_is_not_woken_nor_shown_in_next_session() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    run(s.cmd().args(["sdk", "state", TERM, "idle"]), None).ok();
    let q = run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    );
    q.ok();
    let qid = q.message_id();
    s.db()
        .execute(
            r#"INSERT INTO asks(at, job, ref, asker, questions, state) VALUES (1, ?1, ?2, 'banto',
               '[{"question":"q1","header":"","options":[{"label":"A","description":""}],"recommend_index":1,"multi_select":false}]',
               'open')"#,
            rusqlite::params![JOB, qid],
        )
        .unwrap();
    let mut ui = s.cmd();
    s.as_ui(&mut ui)
        .args(["ask", "answer", "a1", "--choice", "1=1"]);
    run(&mut ui, None).ok();
    let banto = |s: &Sandbox| {
        let mut c = s.cmd();
        c.env("HC_TERMINAL_ID", TERM)
            .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
            .env(names::env_var(names::SURFACE), "sdk");
        c
    };
    // the banto reads the user's answer before it answers the question
    run(banto(&s).arg("inbox"), None).ok();
    run(
        banto(&s).args(["post", "answer", &qid.to_string()]),
        Some("go with A"),
    )
    .ok();
    // The conversation that was woken is gone (a new session of the banto)
    s.db()
        .execute(
            "UPDATE asks SET woke_session='sid-before', seen_at=NULL WHERE id=1",
            [],
        )
        .unwrap();
    let before = h.inputs().len();
    run(s.cmd().args(["sdk", "state", TERM, "idle"]), None).ok();
    assert_eq!(h.inputs().len(), before, "{:?}", h.inputs());
    let o = run(banto(&s).arg("inbox"), None);
    o.ok();
    assert!(!o.stdout.contains("a1"), "{}", o.stdout);
}

// ---- Held jobs waiting on auto-merge ------------------------------------------------------------------------

const HELD_HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

/// A PR closed without a merge (a merged PR is reopened by the reader itself, with no wake)
fn closed_pr() -> String {
    serde_json::json!({"state": "CLOSED", "autoMergeRequest": null, "headRefOid": HELD_HEAD,
                       "statusCheckRollup": []})
    .to_string()
}

/// A tick with the fake gh.
fn tick_gh(s: &Sandbox, gh: &std::path::Path) {
    let mut c = s.cmd();
    c.env(names::env_var("GH_BIN"), gh)
        .args(["sdk", "tick", TERM, "--epoch", "1"]);
    run(&mut c, None).ok();
}

/// Ticks until the host got one more input than `before` (a tick spawns the reader `bnt hook held-pr` and judges what
/// the ledger has, so the wake comes on a later tick).
fn tick_until_woken(s: &Sandbox, h: &FakeHost, gh: &std::path::Path, before: usize) -> bool {
    s.wait_until(std::time::Duration::from_secs(10), || {
        tick_gh(s, gh);
        h.inputs().len() > before
    })
}

/// A held job whose PR auto-merge waited on is CLOSED: `sdk tick` has it read with gh (in a child) and wakes the idle
/// SDK banto with `reopen <job>`, and the next tick does not wake it again for the same reason.
#[test]
fn sdk_tick_wakes_once_for_a_held_job_whose_pr_closed() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let gh = s.fake_gh();
    s.hold_with_pr(JOB, 7, HELD_HEAD);
    std::fs::write(s.dir.join("gh/pr-7.json"), closed_pr()).unwrap();
    let before = h.inputs().len();
    assert!(
        tick_until_woken(&s, &h, &gh, before),
        "a tick wakes once the reader wrote the closed PR"
    );
    let inputs = h.inputs();
    assert_eq!(inputs.len(), before + 1, "{inputs:?}");
    let text = inputs[before]["text"].as_str().unwrap();
    assert!(text.contains(&format!("reopen {JOB}")), "{text}");
    tick_gh(&s, &gh);
    assert_eq!(h.inputs().len(), before + 1, "{:?}", h.inputs());
}

/// Woken for a closed PR, the banto reopens the job and the lead holds it again while gh cannot read the PR; once gh
/// reads it CLOSED again the banto is woken again: the mark of the wake belongs to one hold, not to the job.
#[test]
fn sdk_tick_wakes_again_after_reopen_and_hold_again() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let gh = s.fake_gh();
    let pr = s.dir.join("gh/pr-7.json");
    s.hold_with_pr(JOB, 7, HELD_HEAD);
    std::fs::write(&pr, closed_pr()).unwrap();
    let before = h.inputs().len();
    assert!(
        tick_until_woken(&s, &h, &gh, before),
        "the first hold wakes for closed"
    );
    s.hc();
    let mut reopen = s.cmd();
    s.with_hc(&mut reopen)
        .env("HC_TERMINAL_ID", TERM)
        .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
        .env(names::env_var(names::SURFACE), "sdk")
        .args(["reopen", JOB]);
    run(&mut reopen, None).ok();
    assert_eq!(s.state(JOB), "active");
    std::fs::remove_file(&pr).unwrap();
    s.hold_with_pr(JOB, 7, HELD_HEAD);
    std::fs::write(&pr, closed_pr()).unwrap();
    let before = h.inputs().len();
    assert!(
        tick_until_woken(&s, &h, &gh, before),
        "the hold again wakes for closed again"
    );
    let text = h.inputs()[before]["text"].as_str().unwrap().to_string();
    assert!(text.contains(&format!("reopen {JOB}")), "{text}");
}

/// A delivery to an SDK lead whose `bnt wait` waits for messages posts no input to the host: it leaves the message to
/// the wait (deliveries result waiting), and the wait returns with it.
#[test]
fn sdk_lead_waiting_in_wait_gets_no_input_and_the_wait_returns_the_message() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, owner_pid, sock, state, state_at)
             VALUES ('sid-lead', ?1, ?2, 'lead', 'sdk', 1, '/work', ?3, ?4, 'idle', 1)",
            rusqlite::params![
                LEAD_TERM,
                JOB,
                std::process::id(),
                h.path.display().to_string()
            ],
        )
        .unwrap();
    // the wait reads once, then sleeps until its limit (one long poll), so the post comes while it waits
    let ready = s.dir.join("wait-ready");
    let mut c = s.lead();
    c.env(names::env_var("DEV"), "1")
        .env(names::env_var("DEV_WAIT_READY"), &ready)
        .env(names::env_var("WAIT_POLL_MS"), "600000")
        .args(["wait", "--message", "--timeout", "5"]);
    let mut bg = Bg::spawn(&mut c, "");
    assert!(
        s.wait_until(std::time::Duration::from_secs(10), || ready.exists()),
        "the wait began"
    );
    let o = run(
        s.banto().args(["post", "request", JOB]),
        Some("for the waiting lead"),
    );
    o.ok();
    let id = o.message_id();
    assert!(h.inputs().is_empty(), "{:?}", h.inputs());
    assert_eq!(s.delivery_count(id, Some("waiting")), 1, "{}", o.stdout);
    let w = bg
        .wait_for(std::time::Duration::from_secs(20))
        .expect("the wait returns");
    assert_eq!(w.code, 0, "{}\n{}", w.stdout, w.stderr);
    assert!(w.stdout.contains("for the waiting lead"), "{}", w.stdout);
    assert!(h.inputs().is_empty(), "{:?}", h.inputs());
}

/// A lead's wait that reaches its limit while a delivery to its SDK host is in POST /input returns at its limit without
/// waiting for that input to end, and does not take the message: the message reaches the lead once, through the input.
#[test]
fn sdk_lead_wait_at_its_limit_does_not_wait_for_an_input_in_progress() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, owner_pid, sock, state, state_at)
             VALUES ('sid-lead', ?1, ?2, 'lead', 'sdk', 1, '/work', ?3, ?4, 'idle', 1)",
            rusqlite::params![
                LEAD_TERM,
                JOB,
                std::process::id(),
                h.path.display().to_string()
            ],
        )
        .unwrap();
    let hold = s.dir.join("input-hold");
    std::fs::write(&hold, "").unwrap();
    *h.input_hold.lock().unwrap() = Some(hold.clone());
    let mut post = Bg::spawn(s.banto().args(["post", "request", JOB]), "in the input");
    let ready = hold.with_extension("ready");
    assert!(
        s.wait_until(std::time::Duration::from_secs(10), || ready.exists()),
        "the delivery is in its POST /input"
    );
    let mut c = s.lead();
    c.env(names::env_var("WAIT_POLL_MS"), "100")
        .args(["wait", "--message", "--timeout", "1"]);
    let mut bg = Bg::spawn(&mut c, "");
    let w = bg
        .wait_for(std::time::Duration::from_secs(10))
        .expect("the wait ends while the input is held");
    assert_eq!(w.code, 16, "{}\n{}", w.stdout, w.stderr);
    assert!(!w.stdout.contains("in the input"), "{}", w.stdout);
    assert!(hold.exists());
    std::fs::remove_file(&hold).unwrap();
    let p = post
        .wait_for(std::time::Duration::from_secs(10))
        .expect("the post ends");
    assert_eq!(p.code, 0, "{}\n{}", p.stdout, p.stderr);
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    let text = inputs[0]["text"].as_str().unwrap();
    assert!(
        text.contains(&format!("request {}", p.message_id())),
        "{text}"
    );
}

/// A wake text that bnt passes to the SDK banto reaches its UserPromptSubmit, but it is not what the user said: the
/// held-PR wake names the job and its PR, and still `post answer --approve merge --via text --said` with words from it is
/// refused (exit 15, no approval) and the wake is not recorded as a user-prompt event. The same words typed by the user
/// pass.
#[test]
fn own_wake_text_is_not_evidence_for_an_approval() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let q = run(
        s.lead().args(["post", "question"]),
        Some(&asking_body("merge", false)),
    )
    .message_id();
    let gh = s.fake_gh();
    s.hold_with_pr(JOB, 7, HELD_HEAD);
    std::fs::write(s.dir.join("gh/pr-7.json"), closed_pr()).unwrap();
    let before = h.inputs().len();
    assert!(tick_until_woken(&s, &h, &gh, before), "the held-PR wake");
    let wake = h.inputs()[before]["text"].as_str().unwrap().to_string();
    // as if the banto reopened the job (a held job's question is not answered)
    s.db()
        .execute("UPDATE jobs SET state='active' WHERE name=?1", [JOB])
        .unwrap();
    let banto = |s: &Sandbox| {
        let mut c = s.cmd();
        c.env("HC_TERMINAL_ID", TERM)
            .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
            .env(names::env_var(names::SURFACE), "sdk");
        c
    };
    let prompt = |s: &Sandbox, text: &str| {
        let input = serde_json::json!({
            "session_id": CONV_SID, "hook_event_name": "UserPromptSubmit", "prompt": text,
        });
        run(
            banto(s).args(["hook", names::HOOK_USER_PROMPT]),
            Some(&input.to_string()),
        )
        .ok();
    };
    let said = format!("held job {JOB} PR #7");
    assert!(wake.contains(&said), "{wake}");
    let answer = |s: &Sandbox| {
        run(
            banto(s).args([
                "post",
                "answer",
                &q.to_string(),
                "--approve",
                "merge",
                "--via",
                "text",
                "--said",
                &said,
            ]),
            Some("go on"),
        )
    };
    let count = |s: &Sandbox, ev: &str| -> i64 {
        s.db()
            .query_row("SELECT count(*) FROM events WHERE ev=?1", [ev], |r| {
                r.get(0)
            })
            .unwrap()
    };
    prompt(&s, &wake);
    assert_eq!(count(&s, names::USER_PROMPT_EVENT), 0);
    answer(&s).fails(15);
    assert_eq!(count(&s, "approve"), 0);
    prompt(&s, &format!("{said}: merge it"));
    answer(&s).ok();
    assert_eq!(count(&s, "approve"), 1);
}

// ---- alarms ----------------------------------------------------------------------------------------------------

/// The texts the host got after the first `before` inputs.
fn texts_after(h: &FakeHost, before: usize) -> Vec<String> {
    h.inputs()[before..]
        .iter()
        .map(|i| i["text"].as_str().unwrap().to_string())
        .collect()
}

/// A lead stops on its usage limit (the alarm agent-limited): the next tick wakes the idle SDK banto once with the
/// alarm, where the tick before it had nothing to give
#[test]
fn sdk_tick_wakes_once_for_a_new_alarm() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let before = h.inputs().len();
    tick(&s);
    assert_eq!(texts_after(&h, before), Vec::<String>::new());
    s.lead_turn_end(true);
    tick(&s);
    let texts = texts_after(&h, before);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains(JOB), "{texts:?}");
    // the wake reaches the banto's UserPromptSubmit, but it is not the user's words
    let input = serde_json::json!({
        "session_id": CONV_SID, "hook_event_name": "UserPromptSubmit", "prompt": texts[0],
    });
    let mut c = s.cmd();
    c.env("HC_TERMINAL_ID", TERM)
        .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
        .env(names::env_var(names::SURFACE), "sdk")
        .args(["hook", names::HOOK_USER_PROMPT]);
    run(&mut c, Some(&input.to_string())).ok();
    let prompts: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM events WHERE ev=?1",
            [names::USER_PROMPT_EVENT],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(prompts, 0);
}

/// While the same alarm stays, later ticks do not wake the banto for it again
#[test]
fn sdk_tick_does_not_wake_again_while_the_alarm_stays() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    s.lead_turn_end(true);
    let before = h.inputs().len();
    tick(&s);
    assert_eq!(texts_after(&h, before).len(), 1);
    tick(&s);
    tick(&s);
    assert_eq!(texts_after(&h, before).len(), 1, "{:?}", h.inputs());
}

/// The alarm goes away (the lead's next turn ends normally) and comes back (the limit again): it wakes the banto once
/// more
#[test]
fn sdk_tick_wakes_again_when_the_alarm_comes_back() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    s.lead_turn_end(true);
    let before = h.inputs().len();
    tick(&s);
    assert_eq!(texts_after(&h, before).len(), 1);
    s.lead_turn_end(false);
    tick(&s);
    assert_eq!(texts_after(&h, before).len(), 1, "{:?}", h.inputs());
    s.lead_turn_end(true);
    tick(&s);
    let texts = texts_after(&h, before);
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[1].contains(JOB), "{texts:?}");
}

/// Moves the wakes in the ledger's list of woken alarms `min` minutes into the past.
fn age_alarm_wakes(s: &Sandbox, min: i64) {
    let db = s.db();
    let list: String = db
        .query_row(
            "SELECT value FROM meta WHERE key=?1",
            [names::WOKEN_ALARMS_META],
            |r| r.get(0),
        )
        .unwrap();
    let mut list: serde_json::Value = serde_json::from_str(&list).unwrap();
    for w in list.as_array_mut().unwrap() {
        w["woken_at"] = (w["woken_at"].as_i64().unwrap() - min * 60_000).into();
    }
    db.execute(
        "UPDATE meta SET value=?2 WHERE key=?1",
        rusqlite::params![names::WOKEN_ALARMS_META, list.to_string()],
    )
    .unwrap();
}

/// The lead goes on and fails again and again: its fourth failure within 30 minutes does not wake the banto, also when
/// ticks saw the alarm gone between the failures. The third wake says so. The failure is woken for once when the 30
/// minutes have passed, and never again. Another agent's failure wakes meanwhile
#[test]
fn sdk_tick_holds_the_fourth_failure_until_the_window_has_passed() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let before = h.inputs().len();
    for n in 1..=3 {
        s.lead_turn_end(true);
        tick(&s);
        let texts = texts_after(&h, before);
        assert_eq!(texts.len(), n, "{texts:?}");
        assert_eq!(texts[n - 1].contains("do not retry"), n == 3, "{texts:?}");
        s.lead_turn_end(false);
        tick(&s);
    }
    s.lead_turn_end(true);
    tick(&s);
    assert_eq!(texts_after(&h, before).len(), 3, "{:?}", h.inputs());

    s.db()
        .execute(
            "INSERT INTO tasks(job, task, wave, verify, review) VALUES (?1, 'a', 1, 'true', 0)",
            [JOB],
        )
        .unwrap();
    s.bind(JOB, "worker", Some("a"), "bind-a", Some("sid-a"));
    let input = serde_json::json!({
        "session_id": "sid-a", "hook_event_name": "StopFailure", "error": "server_error",
    });
    let mut c = s.worker("a", "bind-a", "sid-a");
    c.args(["hook", names::HOOK_STOP_FAILURE]);
    run(&mut c, Some(&input.to_string())).ok();
    tick(&s);
    let texts = texts_after(&h, before);
    assert_eq!(texts.len(), 4, "{texts:?}");
    assert!(texts[3].contains("worker:a"), "{texts:?}");
    assert!(!texts[3].contains("lead of job"), "{texts:?}");

    age_alarm_wakes(&s, 29);
    tick(&s);
    assert_eq!(texts_after(&h, before).len(), 4, "{:?}", h.inputs());
    age_alarm_wakes(&s, 1);
    tick(&s);
    let texts = texts_after(&h, before);
    assert_eq!(texts.len(), 5, "{texts:?}");
    assert!(texts[4].contains("lead of job"), "{texts:?}");
    age_alarm_wakes(&s, 31);
    tick(&s);
    tick(&s);
    assert_eq!(texts_after(&h, before).len(), 5, "{:?}", h.inputs());
}

/// The same alarm kind and task for a second agent (the reviewer of task a on its usage limit while the worker's alarm
/// stays) is a new subject: it wakes the banto once more
#[test]
fn sdk_tick_wakes_for_a_second_agent_of_the_same_task() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    s.db()
        .execute(
            "INSERT INTO tasks(job, task, wave, verify, review) VALUES (?1, 'a', 1, 'true', 1)",
            [JOB],
        )
        .unwrap();
    let limited = |role: &str| {
        let (bind, sid) = (format!("bind-{role}-a"), format!("sid-{role}-a"));
        s.bind(JOB, role, Some("a"), &bind, Some(&sid));
        let input = serde_json::json!({
            "session_id": sid, "hook_event_name": "StopFailure",
            "error": "rate_limit", "last_assistant_message": "API Error: Rate limit reached",
        });
        let mut c = s.worker("a", &bind, &sid);
        c.env(names::env_var("ROLE"), role)
            .args(["hook", names::HOOK_STOP_FAILURE]);
        run(&mut c, Some(&input.to_string())).ok();
    };
    let before = h.inputs().len();
    limited("worker");
    tick(&s);
    assert_eq!(texts_after(&h, before).len(), 1, "{:?}", h.inputs());
    limited("reviewer");
    tick(&s);
    let texts = texts_after(&h, before);
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[1].contains("reviewer:a"), "{texts:?}");
}

// ---- the banto stopped on its usage limit gets no ask or free-slot wake ----------------------------------------------

/// A turn of the SDK banto ends: on its usage limit (`limited`: the StopFailure hook writes the mark) or normally (the
/// Stop hook takes the mark away)
fn banto_turn_end(s: &Sandbox, limited: bool) {
    let (event, hook) = if limited {
        ("StopFailure", names::HOOK_STOP_FAILURE)
    } else {
        ("Stop", "stop")
    };
    let input = serde_json::json!({
        "session_id": CONV_SID, "hook_event_name": event,
        "error": "rate_limit", "last_assistant_message": "API Error: Rate limit reached",
    });
    let mut c = s.cmd();
    c.env("HC_TERMINAL_ID", TERM)
        .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
        .env(names::env_var(names::SURFACE), "sdk")
        .args(["hook", hook]);
    run(&mut c, Some(&input.to_string()));
}

/// The SDK banto on its usage limit is not woken for an answered ask, neither at the answer nor at its host's idle;
/// after its next normal turn the idle wakes it once
#[test]
fn limited_banto_gets_the_ask_wake_once_after_its_next_turn() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    run(s.cmd().args(["sdk", "state", TERM, "idle"]), None).ok();
    s.db()
        .execute(
            r#"INSERT INTO asks(at, job, asker, questions, state) VALUES (1, ?1, 'banto',
               '[{"question":"q1","header":"","options":[{"label":"A","description":""}],"recommend_index":1,"multi_select":false}]',
               'open')"#,
            [JOB],
        )
        .unwrap();
    banto_turn_end(&s, true);
    let mut ui = s.cmd();
    s.as_ui(&mut ui)
        .args(["ask", "answer", "a1", "--choice", "1=1"]);
    run(&mut ui, None).ok();
    let idle = |s: &Sandbox| {
        run(s.cmd().args(["sdk", "state", TERM, "idle"]), None).ok();
    };
    idle(&s);
    assert!(h.inputs().is_empty(), "{:?}", h.inputs());

    banto_turn_end(&s, false);
    idle(&s);
    idle(&s);
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    assert!(
        inputs[0]["text"].as_str().unwrap().contains("a1"),
        "{inputs:?}"
    );
}

/// The SDK banto on its usage limit gets no free-slot wake from its host's tick or idle; after its next normal turn
/// the idle wakes it once
#[test]
fn limited_banto_gets_the_free_slot_wake_once_after_its_next_turn() {
    let s = Sandbox::seeded();
    s.hc();
    run(
        s.banto().args([
            "queue",
            "add",
            "--project",
            "p",
            "--kind",
            "scratch",
            "qa",
            "qa-theme",
        ]),
        Some("queued request"),
    )
    .ok();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let load = s.dir.join("loadavg");
    std::fs::write(&load, "10").unwrap();
    let banto = |args: &[&str]| {
        let mut c = s.cmd();
        s.with_hc(&mut c);
        gate_env(&mut c, "0", "0");
        c.env(names::env_var(names::DEV_LOADAVG_FILE), &load)
            .env(names::env_var("MAX_LEADS"), "4")
            .env("HC_TERMINAL_ID", TERM)
            .env("CLAUDE_CODE_SESSION_ID", CONV_SID)
            .args(args);
        run(&mut c, None).ok();
    };
    banto_turn_end(&s, true);
    banto(&["sdk", "tick", TERM, "--epoch", "1"]);
    banto(&["sdk", "state", TERM, "idle"]);
    assert!(h.inputs().is_empty(), "{:?}", h.inputs());

    banto_turn_end(&s, false);
    banto(&["sdk", "state", TERM, "idle"]);
    banto(&["sdk", "tick", TERM, "--epoch", "1"]);
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    assert!(
        inputs[0]["text"].as_str().unwrap().contains("free slot"),
        "{inputs:?}"
    );
}

/// The SDK banto on its usage limit gets no stale notice from its host's tick; after its next normal turn the tick
/// gives it once
#[test]
fn limited_banto_gets_the_stale_notice_once_after_its_next_turn() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let now = banto_cli::timefmt::now_ms();
    let id = s.insert_message_at("request", "lead", "worker:a", "do it", now - 31 * 60_000);
    let before = h.inputs().len();
    banto_turn_end(&s, true);
    tick(&s);
    assert_eq!(texts_after(&h, before), Vec::<String>::new());

    banto_turn_end(&s, false);
    tick(&s);
    tick(&s);
    let texts = texts_after(&h, before);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(
        texts[0].contains(&format!("{id} request → worker:a")),
        "{texts:?}"
    );
}

/// The SDK banto on its usage limit gets no unread message from its host's tick, and the held ticks leave no delivery
/// row; after its next normal turn the tick gives it once
#[test]
fn limited_banto_gets_the_unread_message_once_after_its_next_turn() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let before = h.inputs().len();
    banto_turn_end(&s, true);
    let id = s.insert_message("question", "lead", "banto", "which?");
    tick(&s);
    tick(&s);
    assert_eq!(texts_after(&h, before), Vec::<String>::new());
    assert_eq!(s.delivery_count(id, None), 0);

    banto_turn_end(&s, false);
    tick(&s);
    tick(&s);
    let texts = texts_after(&h, before);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains(&format!("question {id}")), "{texts:?}");
    assert_eq!(s.delivery_count(id, Some("sent")), 1);
}

/// The SDK banto on its usage limit gets no alarm wake (a lead on its usage limit) from its host's tick; after its
/// next normal turn the tick gives it once
#[test]
fn limited_banto_gets_the_alarm_wake_once_after_its_next_turn() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let before = h.inputs().len();
    banto_turn_end(&s, true);
    s.lead_turn_end(true);
    tick(&s);
    assert_eq!(texts_after(&h, before), Vec::<String>::new());

    banto_turn_end(&s, false);
    tick(&s);
    tick(&s);
    let texts = texts_after(&h, before);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains(JOB), "{texts:?}");
}

/// An idle host that holds its queue after a usage limit (`limit_hold`) takes a post even with inputs queued (the post
/// releases the hold); an idle host with a queue and no hold does not.
#[test]
fn deliver_posts_to_an_idle_host_that_holds_its_queue_after_a_limit() {
    let s = Sandbox::seeded();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    h.set_state("queued", serde_json::json!(1));
    h.set_state("limit_hold", serde_json::json!(false));
    let id = s.insert_message("question", "lead", "banto", "note");
    run(s.cmd().args(["sdk", "state", TERM, "idle"]), None).ok();
    assert!(h.inputs().is_empty(), "{:?}", h.inputs());
    assert_eq!(s.delivery_count(id, Some("sent")), 0);

    h.set_state("limit_hold", serde_json::json!(true));
    let o = run(s.cmd().args(["sdk", "state", TERM, "idle"]), None);
    o.ok();
    assert_eq!(h.inputs().len(), 1, "{:?} {}", h.inputs(), o.stdout);
    assert_eq!(s.delivery_count(id, Some("sent")), 1, "{}", o.stdout);
}

/// An ask built from a final's decision gives each part of the decision (the full title, not the cut header) as its own
/// key in `asks[].questions[]` of `show <job> --json`, read from the ask, so they stay after the final is withdrawn
#[test]
fn ask_ref_on_final_carries_decision_fields() {
    let s = Sandbox::seeded();
    let o = run(
        s.lead().args(["post", "final"]),
        Some(
            "Done.\n\n## Decision 1: Merge the fix\n- Decide: merge it now or later\n- Options: A) merge now / B) wait\n- Recommend: A\n- Why: the checks pass\n- If not chosen: the fix waits a day\n- Approval: merge\n- Undo: revert the PR\n- Unverified: the phone screen\n\n## Work\n- fixed the wait\n\n## Checks\n- mise run ci passed\n\n## History\n- none\n",
        ),
    );
    o.ok();
    let f = o.message_id();
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, state, state_at)
             VALUES ('sid-ask', ?1, NULL, 'banto', 'sdk', 1, '/work', 'idle', 1)",
            [BANTO_TERM],
        )
        .unwrap();
    run(
        ledger_banto(&s).args(["ask", "--ref", &f.to_string()]),
        None,
    )
    .ok();
    run(s.lead().args(["withdraw", &f.to_string()]), None).ok();
    let o = run(ledger_banto(&s).args(["show", JOB, "--json"]), None);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.lines().next().unwrap()).unwrap();
    let q = &v["asks"][0]["questions"][0];
    assert_eq!(
        (
            &q["title"],
            &q["decide"],
            &q["recommend"],
            &q["reason"],
            &q["if_not"],
            &q["approve"],
            &q["undo"],
            &q["unverified"]
        ),
        (
            &Value::from("Merge the fix"),
            &Value::from("merge it now or later"),
            &Value::from("A"),
            &Value::from("the checks pass"),
            &Value::from("the fix waits a day"),
            &serde_json::json!(["merge"]),
            &Value::from("revert the PR"),
            &Value::from("the phone screen")
        ),
        "{v}"
    );
}

// ---- the backlog hold ------------------------------------------------------------------------------------------

/// A backlog hold whose date has come wakes the idle SDK banto once from the tick, with the item; later ticks do not
#[test]
fn sdk_tick_wakes_once_for_a_backlog_hold_that_is_over() {
    let s = Sandbox::seeded();
    run(s.banto().args(["backlog", "add", "read the notes"]), None).ok();
    run(
        s.banto().args([
            "backlog",
            "hold",
            "B1",
            "--reason",
            "until:2000-01-01 later",
        ]),
        None,
    )
    .ok();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let before = h.inputs().len();
    tick(&s);
    tick(&s);
    let texts = texts_after(&h, before);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains("backlog B1 read the notes"), "{texts:?}");
}

/// A queue hold whose after: job ended with failure wakes the idle SDK banto once from the tick, naming the item and
/// how the job ended; later ticks do not wake again
#[test]
fn sdk_tick_wakes_once_for_a_queue_hold_whose_job_failed() {
    let s = Sandbox::seeded();
    run(
        s.banto().args([
            "queue",
            "add",
            "--project",
            "p",
            "--kind",
            "scratch",
            "x",
            "title",
        ]),
        Some("queued job"),
    )
    .ok();
    run(
        s.banto().args([
            "queue",
            "hold",
            "1",
            "--reason",
            &format!("after:{JOB} then go"),
        ]),
        None,
    )
    .ok();
    s.db()
        .execute(
            "UPDATE jobs SET state='done', result='failure' WHERE name=?1",
            [JOB],
        )
        .unwrap();
    let h = FakeHost::start(true);
    claimed_banto(&s, &h.path);
    let before = h.inputs().len();
    tick(&s);
    tick(&s);
    let texts = texts_after(&h, before);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains("queue q1 "), "{texts:?}");
    assert!(
        texts[0].contains(&format!("{JOB} (done, failure)")),
        "{texts:?}"
    );
}
