//! The model against the code: `nextOf` of spec/JobLife.qnt and `jobstate::next` give the same answer for every input
//! (every state, event, unread and wait_ok). The answers of the model come from spec/joblife-table.itf.json, which
//! scripts/joblife-table writes with quint and `mise run spec` checks against the model
//! (docs/decisions/20261206-joblife-conformance.md).

#![allow(clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use banto_cli::jobstate::{self, Columns, End, JobEvent, Read, Refusal, Transition};
use banto_cli::lifecycle::Outcome;
use banto_cli::records::JobState;
use serde_json::Value;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/spec/joblife-table.itf.json");

/// The states of the model ("none": no job yet).
const STATES: [&str; 8] = [
    "none",
    "starting",
    "active",
    "awaiting_final",
    "waiting",
    "closing",
    "held",
    "done",
];

/// The events of the model.
const EVENTS: [&str; 17] = [
    "Start",
    "FirstCall",
    "PostFinal",
    "ReadRequest",
    "ReadAnswerToFinal",
    "ReadAnswer",
    "ReadOther",
    "FinishWait",
    "FinishBegin",
    "FinishBeginUnfinished",
    "FinishCloseDone",
    "FinishCloseHold",
    "ReopenDown",
    "ReopenLive",
    "ReopenUnknown",
    "Close",
    "WithdrawFinal",
];

/// One input of nextOf: the state, the event, unread (u) and wait_ok (w).
type Input = (String, String, bool, bool);
/// One answer of nextOf: the state after, the rule and the columns, or ("", the refusal, "").
type Answer = (String, String, String);

// ---- the mapping between the words of the model and the values of the code, in one place ----

fn state_of(s: &str) -> Option<JobState> {
    if s == "none" {
        return None;
    }
    Some(
        JobState::parse(s)
            .unwrap_or_else(|| panic!("a state of the model that the code does not have: {s}")),
    )
}

fn event_of(ev: &str, unread: bool, wait_ok: bool) -> JobEvent {
    // The model has no result of a close, so FinishClose gets one fixed Outcome. The result is not compared: it only
    // rides along in Columns::Close, and next never looks at it.
    let result = Outcome::Success;
    match ev {
        "Start" => JobEvent::Start,
        "FirstCall" => JobEvent::FirstCall,
        "PostFinal" => JobEvent::PostFinal { unread },
        "ReadRequest" => JobEvent::Read(Read::Request),
        "ReadAnswerToFinal" => JobEvent::Read(Read::AnswerToFinal),
        "ReadAnswer" => JobEvent::Read(Read::Answer),
        "ReadOther" => JobEvent::Read(Read::Other),
        "FinishWait" => JobEvent::FinishWait { wait_ok, unread },
        "FinishBegin" => JobEvent::FinishBegin {
            unread,
            unfinished: false,
        },
        "FinishBeginUnfinished" => JobEvent::FinishBegin {
            unread,
            unfinished: true,
        },
        "FinishCloseDone" => JobEvent::FinishClose {
            end: End::Done,
            result,
            unread,
        },
        "FinishCloseHold" => JobEvent::FinishClose {
            end: End::Hold,
            result,
            unread,
        },
        "ReopenDown" => JobEvent::Reopen { live: Some(false) },
        "ReopenLive" => JobEvent::Reopen { live: Some(true) },
        "ReopenUnknown" => JobEvent::Reopen { live: None },
        "Close" => JobEvent::Close,
        "WithdrawFinal" => JobEvent::WithdrawFinal,
        _ => panic!("an event of the model that the test does not map: {ev}"),
    }
}

/// The answer of the code in the words of the model. Compared: the state after, the rule, the kind of refusal and the
/// kind of columns. Not compared: the epoch (it follows from the rule), the result and closed_at that Close writes,
/// and the state inside NoRule and Already (the model does not carry them).
fn answer_of(r: Result<Transition, Refusal>) -> Answer {
    match r {
        Ok(t) => {
            let columns = match t.columns {
                Columns::Keep => "keep",
                Columns::UseUpWaitOk => "useUpWaitOk",
                Columns::Close(_) => "close",
                Columns::Reopen => "reopen",
            };
            (t.to.to_string(), t.rule.to_string(), columns.into())
        }
        Err(e) => {
            let refusal = match e {
                Refusal::NoRule(_) => "!NoRule",
                Refusal::Already(_) => "!Already",
                Refusal::Closed => "!Closed",
                Refusal::Unread => "!Unread",
                Refusal::Unfinished => "!Unfinished",
                Refusal::NoWaitOk => "!NoWaitOk",
                Refusal::Live => "!Live",
                Refusal::LiveUnknown => "!LiveUnknown",
                Refusal::NoJob => "!NoJob",
            };
            (String::new(), refusal.into(), String::new())
        }
    }
}

// ---- reading the fixture (ITF: a tuple is {"#tup": [...]}, a map {"#map": [[key, value], ...]}) ----

fn tup(v: &Value) -> &[Value] {
    v["#tup"].as_array().expect("an ITF tuple")
}

fn word(v: &Value) -> String {
    v.as_str().expect("a string").to_string()
}

fn flag(v: &Value) -> bool {
    v.as_bool().expect("a bool")
}

fn read_fixture() -> Vec<(Input, Answer)> {
    let text = std::fs::read_to_string(FIXTURE).expect("read the fixture");
    let itf: Value = serde_json::from_str(&text).expect("the fixture is JSON");
    let entries = itf["states"][0]["table"]["#map"]
        .as_array()
        .expect("the table is an ITF map");
    entries
        .iter()
        .map(|e| {
            let k = tup(&e[0]);
            let a = tup(&e[1]);
            (
                (word(&k[0]), word(&k[1]), flag(&k[2]), flag(&k[3])),
                (word(&a[0]), word(&a[1]), word(&a[2])),
            )
        })
        .collect()
}

#[test]
fn next_gives_what_the_model_gives_for_every_input() {
    let table = read_fixture();

    // every input once, so a shrunk fixture does not pass
    let mut every = BTreeSet::new();
    for s in STATES {
        for ev in EVENTS {
            for u in [false, true] {
                for w in [false, true] {
                    every.insert((s.to_string(), ev.to_string(), u, w));
                }
            }
        }
    }
    let inputs: BTreeSet<Input> = table.iter().map(|(i, _)| i.clone()).collect();
    assert_eq!(inputs.len(), table.len(), "the fixture has an input twice");
    assert_eq!(inputs, every, "the fixture does not hold every input once");

    let mut wrong = Vec::new();
    for ((s, ev, u, w), model) in &table {
        let code = answer_of(jobstate::next(state_of(s), event_of(ev, *u, *w)));
        if code != *model {
            wrong.push(format!(
                "{s} x {ev} (unread {u}, wait_ok {w}): model {model:?}, code {code:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
