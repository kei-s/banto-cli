//! The permission prompts in the ledger: `bnt perm answer`, `perm list`, `show p<N>` and `open_perms` of `status --json`.
//! No hook makes rows yet, so the tests open them with `banto_cli::perm`. The process that "waits" for the answer is the
//! test itself, or a child that the test ends.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use banto_cli::context::Role;
use banto_cli::error::Res;
use banto_cli::ledger::Ledger;
use banto_cli::names;
use banto_cli::perm::{self, ClosedWhy, New};
use banto_cli::timefmt::now_ms;
use common::*;
use serde_json::{Value, json};

const HOUR_MS: i64 = 60 * 60 * 1000;

fn write<T>(s: &Sandbox, f: impl FnOnce(&rusqlite::Connection, &Path) -> Res<T>) -> T {
    let root = s.root();
    let mut l = Ledger::open(&root).unwrap();
    l.write_quiet(|tx| f(tx, &root)).unwrap()
}

/// Opens a prompt of the worker `api` of [`JOB`] that the process `hook` waits on.
fn open_by(s: &Sandbox, hook: u32, tool: &str, input: &Value) -> i64 {
    write(s, |tx, root| {
        let new = New {
            expires_at: now_ms() + HOUR_MS,
            job: JOB,
            role: &Role::Worker("api".into()),
            term: "bnt-demox-api",
            cwd: "/work/private-folder",
            session_id: "session-api",
            agent_id: None,
            agent_pid: None,
            hook_pid: hook,
            tool,
            input,
        };
        perm::open(tx, root, &new, now_ms())
    })
}

/// A prompt for `ls` that this test waits on.
fn open(s: &Sandbox) -> i64 {
    open_by(s, std::process::id(), "Bash", &json!({"command": "ls"}))
}

fn col<T: rusqlite::types::FromSql>(s: &Sandbox, id: i64, c: &str) -> T {
    s.db()
        .query_row(&format!("SELECT {c} FROM perms WHERE id=?1"), [id], |r| {
            r.get(0)
        })
        .unwrap()
}

fn json_of(o: &Out) -> Value {
    serde_json::from_str(o.stdout.trim()).unwrap_or_else(|e| panic!("{e}: {}", o.stdout))
}

/// The screen's `bnt perm answer p<id>` with the right hash.
fn answer_cmd(s: &Sandbox, id: i64, args: &[&str]) -> Command {
    let hash: String = col(s, id, "hash");
    let mut c = s.cmd();
    s.as_ui(&mut c)
        .args(["perm", "answer", &format!("p{id}"), "--json", "--hash"])
        .arg(hash)
        .args(args);
    c
}

/// Runs it; the exit code, the `reason` and the whole JSON.
fn answer(s: &Sandbox, id: i64, args: &[&str], stdin: Option<&str>) -> (i32, String, Value) {
    let o = run(&mut answer_cmd(s, id, args), stdin);
    let v = json_of(&o);
    (o.code, v["reason"].as_str().unwrap().to_string(), v)
}

/// Runs `f` while a hook takes the answer of `id` as soon as it is there.
fn with_hook_taking<T>(s: &Sandbox, id: i64, f: impl FnOnce() -> T) -> T {
    let root = s.root();
    let hook = std::thread::spawn(move || {
        let mut l = Ledger::open(&root).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while !l
            .write_quiet(|tx| perm::mark_delivered(tx, id, now_ms()))
            .unwrap()
        {
            assert!(std::time::Instant::now() < end, "no answer came");
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let out = f();
    hook.join().unwrap();
    out
}

fn open_perms(s: &Sandbox) -> Value {
    let o = run(s.cmd().args(["status", "--json", "--no-hc"]), None);
    json_of(o.ok())["open_perms"].clone()
}

fn file(s: &Sandbox, name: &str) -> PathBuf {
    s.root().join(names::PERMS_DIR).join(name)
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

/// The `decision` of every event of a kind.
fn decisions(s: &Sandbox, ev: &str) -> Vec<Value> {
    let db = s.db();
    let mut st = db
        .prepare("SELECT data FROM events WHERE ev=?1 ORDER BY seq")
        .unwrap();
    st.query_map([ev], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|d| serde_json::from_str::<Value>(&d.unwrap()).unwrap()["decision"].clone())
        .collect()
}

/// A process that lives until it is dropped or its stdin closes.
fn live_child() -> Child {
    Command::new("/bin/cat")
        .env_clear()
        .stdin(Stdio::piped())
        .spawn()
        .unwrap()
}

fn end(mut c: Child) {
    drop(c.stdin.take());
    c.wait().unwrap();
}

#[test]
fn an_answer_reaches_the_hook_and_is_given_once() {
    let s = Sandbox::seeded();
    let id = open(&s);
    let (code, reason, v) = with_hook_taking(&s, id, || {
        answer(
            &s,
            id,
            &["--allow", "--from", "tailnet:user@example.com"],
            None,
        )
    });
    assert_eq!((code, reason.as_str()), (0, "perm-delivered"), "{v}");
    assert_eq!(
        (&v["posted"], &v["delivered"], &v["rerun"]),
        (&json!(true), &json!(true), &json!(false))
    );
    assert_eq!(v["perm"]["state"], "allowed");
    assert_eq!(v["perm"]["scope"], "once");
    assert_eq!(v["perm"]["answered_from"], "tailnet:user@example.com");
    assert_eq!(open_perms(&s), json!([]));

    let (code, _, v) = answer(&s, id, &["--allow"], None);
    assert_eq!((code, &v["rerun"]), (0, &json!(true)), "{v}");
    let (code, reason, v) = answer(&s, id, &["--deny"], None);
    assert_eq!((code, reason.as_str()), (7, "answered"), "{v}");
    assert_eq!(v["posted"], false);
    assert_eq!(v["perm"]["state"], "allowed");

    assert_eq!(decisions(&s, "perm-open"), [Value::Null]);
    assert_eq!(decisions(&s, "perm-answer"), [json!("allow")]);
    assert_eq!(decisions(&s, "perm-done"), [json!("allow")]);
}

#[test]
fn a_deny_is_recorded_with_its_reason_for_the_hook_to_take() {
    let s = Sandbox::seeded();
    let id = open(&s);
    let (code, reason, v) = answer(&s, id, &["--deny"], Some("use the staging key\n"));
    assert_eq!((code, reason.as_str()), (0, "perm-recorded"), "{v}");
    assert_eq!(
        (&v["posted"], &v["delivered"], &v["perm"]["state"]),
        (&json!(true), &json!(false), &json!("denied"))
    );
    let kept = perm::read_reason(&s.root(), id).unwrap();
    assert_eq!(kept.as_deref(), Some("use the staging key"));
    assert!(!v.to_string().contains("staging"));
}

#[test]
fn an_answer_that_does_not_fit_is_refused_and_the_prompt_stays_open() {
    let s = Sandbox::seeded();
    let id = open(&s);
    let p = format!("p{id}");
    let ui = |args: &[&str], stdin: Option<&str>| {
        let mut c = s.cmd();
        let o = run(
            s.as_ui(&mut c)
                .args(["perm", "answer", "--json"])
                .args(args),
            stdin,
        );
        let v = json_of(&o);
        assert_eq!(
            (&v["posted"], &v["delivered"]),
            (&json!(false), &json!(false))
        );
        (o.code, v["reason"].as_str().unwrap().to_string())
    };
    let hash: String = col(&s, id, "hash");
    for (args, stdin, want) in [
        (
            vec![p.as_str(), "--hash", "0", "--allow"],
            None,
            (5, "perm-hash"),
        ),
        (
            vec![&p, "--hash", &hash, "--allow", "--scope", "job"],
            None,
            (5, "perm-scope"),
        ),
        (
            vec!["p99", "--hash", &hash, "--allow"],
            None,
            (15, "no-perm"),
        ),
        (vec![&p, "--hash", &hash], None, (2, "usage")),
        (
            vec![&p, "--hash", &hash, "--allow", "--deny"],
            None,
            (2, "usage"),
        ),
        (vec![&p, "--allow"], None, (2, "usage")),
        (
            vec![&p, "--hash", &hash, "--allow", "--from", "someone"],
            None,
            (2, "usage"),
        ),
        // a text with --allow would reach nobody
        (
            vec![&p, "--hash", &hash, "--allow"],
            Some("ok"),
            (2, "usage"),
        ),
    ] {
        let (code, reason) = ui(&args, stdin);
        assert_eq!((code, reason.as_str()), want, "{args:?}");
    }
    let long = "a".repeat(16 * 1024 + 1);
    assert_eq!(ui(&[&p, "--hash", &hash, "--deny"], Some(&long)).0, 8);
    assert_eq!(col::<String>(&s, id, "state"), "open");
    assert_eq!(open_perms(&s)[0]["id"], id);
}

/// What cannot be shown whole cannot be allowed on the screen, and can be denied
#[test]
fn an_input_that_cannot_be_shown_is_only_denied() {
    let s = Sandbox::seeded();
    let me = std::process::id();
    let long = open_by(&s, me, "Write", &json!({"content": "a".repeat(64 * 1024)}));
    let lost = open(&s);
    std::fs::remove_file(file(&s, &format!("p{lost}.json"))).unwrap();
    for id in [long, lost] {
        let (code, reason, _) = answer(&s, id, &["--allow"], None);
        assert_eq!((code, reason.as_str()), (15, "perm-unseen"), "p{id}");
    }
    let seen: Vec<Value> = open_perms(&s)
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["viewable"].clone())
        .collect();
    assert_eq!(seen, [false, false]);
    for id in [long, lost] {
        let (code, ..) = with_hook_taking(&s, id, || answer(&s, id, &["--deny"], None));
        assert_eq!(code, 0, "p{id}");
    }
}

#[test]
fn a_prompt_answered_in_the_terminal_or_too_old_is_closed() {
    let s = Sandbox::seeded();
    let (terminal, old) = (open(&s), open(&s));
    write(&s, |tx, _| {
        perm::close(tx, terminal, ClosedWhy::Terminal, now_ms())
    });
    s.db()
        .execute(
            "UPDATE perms SET expires_at=?2 WHERE id=?1",
            [old, now_ms() - 1],
        )
        .unwrap();
    assert_eq!(open_perms(&s), json!([]));
    // the old one first: the cleaner of an answer would close it for the next one
    for (id, why) in [(old, "timeout"), (terminal, "terminal")] {
        let (code, reason, v) = answer(&s, id, &["--allow"], None);
        assert_eq!((code, reason.as_str()), (7, "perm-closed"), "{v}");
        assert_eq!(v["perm"]["closed_why"], why, "{v}");
    }
}

/// The hook ended, or another process got its pid
#[test]
fn a_prompt_without_its_hook_is_not_open_and_cannot_be_answered() {
    let s = Sandbox::seeded();
    let hook = live_child();
    let gone = open_by(&s, hook.id(), "Bash", &json!({"command": "ls"}));
    let reused = open(&s);
    assert_eq!(open_perms(&s).as_array().unwrap().len(), 2);
    end(hook);
    s.db()
        .execute(
            "UPDATE perms SET hook_started=hook_started-1 WHERE id=?1",
            [reused],
        )
        .unwrap();
    assert_eq!(open_perms(&s), json!([]));
    // the status only reads
    assert_eq!(col::<String>(&s, gone, "state"), "open");
    for id in [gone, reused] {
        let (code, reason, v) = answer(&s, id, &["--allow"], None);
        assert_eq!((code, reason.as_str()), (7, "perm-closed"), "{v}");
        assert_eq!(v["perm"]["closed_why"], "hook-gone", "{v}");
        assert!(!file(&s, &format!("p{id}.json")).exists());
    }
}

#[test]
fn a_prompt_of_a_held_or_done_job_is_refused_with_the_state_of_the_job() {
    for (state, want) in [("held", "job-held"), ("done", "job-done")] {
        let s = Sandbox::seeded();
        let id = open(&s);
        s.db()
            .execute("UPDATE jobs SET state=?1 WHERE name=?2", [state, JOB])
            .unwrap();
        assert_eq!(open_perms(&s), json!([]));
        // the second answer finds the row closed by the first
        for _ in 0..2 {
            let (code, reason, v) = answer(&s, id, &["--allow"], None);
            assert_eq!((code, reason.as_str()), (6, want), "{v}");
        }
    }
}

#[test]
fn the_end_and_the_hold_of_a_job_close_its_prompts() {
    for (route, result) in [("done", "success"), ("hold", "failure")] {
        let s = Sandbox::seeded();
        let id = open(&s);
        run(
            s.lead().args(["finish", route, "--result", result]),
            Some("the end\n"),
        )
        .ok();
        assert_eq!(col::<String>(&s, id, "closed_why"), "job-ended", "{route}");
        assert!(!file(&s, &format!("p{id}.json")).exists(), "{route}");
    }
}

#[test]
fn only_the_screen_answers() {
    let s = Sandbox::seeded();
    s.bind(JOB, "worker", Some("api"), "bind-api", Some("session-api"));
    let id = open(&s);
    let hash: String = col(&s, id, "hash");
    let p = format!("p{id}");
    let args = ["perm", "answer", &p, "--hash", &hash, "--allow", "--json"];
    for (who, mut c) in [
        ("banto", s.banto()),
        ("lead", s.lead()),
        ("worker", s.worker("api", "bind-api", "session-api")),
        ("no role", s.cmd()),
    ] {
        let o = run(c.args(args), None);
        assert_eq!(
            (o.code, &json_of(&o)["reason"]),
            (3, &json!("context")),
            "{who}"
        );
    }
    assert_eq!(col::<String>(&s, id, "state"), "open");
}

/// Not even the cleaner runs for a role that may not answer
#[test]
fn a_refused_role_changes_nothing() {
    let s = Sandbox::seeded();
    s.bind(JOB, "worker", Some("api"), "bind-api", Some("session-api"));
    let hook = live_child();
    let id = open_by(&s, hook.id(), "Bash", &json!({"command": "ls"}));
    end(hook);
    let mut c = s.worker("api", "bind-api", "session-api");
    let p = format!("p{id}");
    run(
        c.args(["perm", "answer", &p, "--hash", "0", "--allow"]),
        None,
    )
    .fails(3);
    assert_eq!(col::<String>(&s, id, "state"), "open");
    assert_eq!(decisions(&s, "perm-close").len(), 0);
    assert!(file(&s, &format!("p{id}.json")).exists());
}

/// Who opened the file before it is written again reads the old text to its end
#[test]
fn a_rewrite_never_shows_a_half_written_file() {
    let s = Sandbox::seeded();
    let id = open(&s);
    let path = file(&s, &format!("p{id}.json"));
    let before = std::fs::read_to_string(&path).unwrap();
    let mut reader = std::fs::File::open(&path).unwrap();
    perm::set_screen(&s.root(), id, "the screen").unwrap();
    let mut read = String::new();
    reader.read_to_string(&mut read).unwrap();
    assert_eq!(read, before);
    let now = perm::read_private(&s.root(), id).unwrap();
    assert_eq!(now.screen.as_deref(), Some("the screen"));
    assert_eq!(mode(&path), 0o600);
}

/// Two screens deny at once: one answer is recorded, with its own reason
#[test]
fn two_denies_at_once_keep_the_reason_of_the_winner() {
    let s = Sandbox::seeded();
    let ids: Vec<i64> = (0..4).map(|_| open(&s)).collect();
    let spawned: Vec<(i64, [(String, Bg); 2])> = ids
        .iter()
        .map(|&id| {
            let one = |who: &str| {
                let reason = format!("{who} says no to p{id}");
                let bg = Bg::spawn(&mut answer_cmd(&s, id, &["--deny"]), &reason);
                (reason, bg)
            };
            (id, [one("first"), one("second")])
        })
        .collect();
    for (id, both) in spawned {
        let mut winners = Vec::new();
        for (reason, mut bg) in both {
            let o = bg.wait_for(Duration::from_secs(30)).expect("it ends");
            if json_of(o.ok())["rerun"] == false {
                winners.push(reason);
            }
        }
        let kept = perm::read_reason(&s.root(), id).unwrap();
        assert_eq!(winners, [kept.unwrap()]);
    }
}

/// Every private file is made by one function; the deny makes the folder again here with an umask that hides nothing
#[test]
fn private_files_are_only_for_the_user() {
    let s = Sandbox::seeded();
    let id = open(&s);
    let dir = s.root().join(names::PERMS_DIR);
    let json = file(&s, &format!("p{id}.json"));
    assert_eq!((mode(&dir), mode(&json)), (0o700, 0o600));
    assert_eq!(mode(&file(&s, names::PERM_SALT_FILE)), 0o600);

    let deny = |id: i64| {
        let mut c = answer_cmd(&s, id, &["--deny"]);
        // SAFETY: umask is async-signal-safe and changes only the child
        unsafe {
            c.pre_exec(|| {
                libc::umask(0);
                Ok(())
            });
        }
        run(&mut c, Some("no")).ok();
        let reason = file(&s, &format!("p{id}.reason"));
        assert_eq!((mode(&dir), mode(&reason)), (0o700, 0o600));
    };
    let wide = open(&s);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    deny(wide);
    std::fs::remove_dir_all(&dir).unwrap();
    deny(id);
}

#[test]
fn what_an_agent_wrote_is_only_in_the_private_file() {
    let s = Sandbox::seeded();
    let input =
        json!({"command": "GITHUB_TOKEN=ghp_xxx gh api x", "description": "reads secret-xyz"});
    let id = open_by(&s, std::process::id(), "Bash", &input);
    perm::set_screen(&s.root(), id, "touch in secret-screen").unwrap();

    let status = run(s.cmd().args(["status", "--json", "--no-hc"]), None);
    let shown = &json_of(status.ok())["open_perms"][0];
    assert_eq!(shown["summary"], "Bash: gh");
    let list = run(s.cmd().args(["perm", "list", "--json"]), None);
    assert_eq!(json_of(list.ok())["perms"][0]["summary"], "Bash: gh");

    let mut l = Ledger::open(&s.root()).unwrap();
    let backup = l
        .maybe_backup(now_ms() + 24 * HOUR_MS)
        .unwrap()
        .expect("a backup");
    let show = run(s.cmd().args(["show", &format!("p{id}"), "--json"]), None);
    let show = json_of(show.ok());
    assert_eq!(show["perm"]["input"], input);
    assert_eq!(show["perm"]["description"], "reads secret-xyz");
    assert_eq!(show["perm"]["screen"], "touch in secret-screen");
    let text = run(s.cmd().args(["show", &format!("p{id}")]), None);
    assert!(text.ok().stdout.contains("ghp_xxx"));

    let (code, _, v) = with_hook_taking(&s, id, || {
        answer(&s, id, &["--deny"], Some("because of secret-reason"))
    });
    assert_eq!(code, 0);
    let events = run(s.cmd().args(["events", "--json"]), None);
    let wal = s.root().join(format!("{}-wal", names::DB_FILE));
    assert!(std::fs::metadata(&wal).unwrap().len() > 0);
    let read = |p: &Path| String::from_utf8_lossy(&std::fs::read(p).unwrap()).into_owned();
    for (place, text) in [
        ("ledger", read(&s.root().join(names::DB_FILE))),
        ("WAL", read(&wal)),
        ("backup", read(&backup)),
        ("status --json", status.stdout),
        ("perm list", list.stdout),
        ("perm answer", v.to_string()),
        ("events", events.stdout),
    ] {
        for secret in ["ghp_xxx", "secret-xyz", "secret-screen", "secret-reason"] {
            assert!(!text.contains(secret), "{secret} is in the {place}");
        }
    }
    let status = run(s.cmd().args(["status", "--json", "--no-hc"]), None);
    assert!(!status.stdout.contains("private-folder"));
    // nothing of it is left once the hook has the answer
    let left: Vec<_> = std::fs::read_dir(s.root().join(names::PERMS_DIR))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, [names::PERM_SALT_FILE]);
}

/// The cleaner runs with every `perm answer`, also with one that finds no prompt
#[test]
fn the_cleaner_takes_only_files_that_nobody_needs() {
    let s = Sandbox::seeded();
    let hook = live_child();
    let waiting = open(&s);
    let taken_later = open(&s);
    let undelivered = open_by(&s, hook.id(), "Bash", &json!({"command": "ls"}));
    for id in [taken_later, undelivered] {
        answer(&s, id, &["--deny"], Some("no"));
    }
    end(hook);
    let closed = open(&s);
    write(&s, |tx, _| {
        perm::close(tx, closed, ClosedWhy::TurnEnded, now_ms())
    });
    // the `.tmp` ones: a process died while it wrote them
    let half = format!("p{waiting}.json.1-0.tmp");
    for name in [
        "p99.json",
        "p99.reason",
        "p99.json.1-0.tmp",
        "notes.txt",
        "notes.tmp",
        "px.json",
        &half,
    ] {
        std::fs::write(file(&s, name), "{}").unwrap();
    }
    let mut c = s.cmd();
    run(
        s.as_ui(&mut c)
            .args(["perm", "answer", "p98", "--hash", "0", "--allow"]),
        None,
    )
    .fails(15);

    let mut left: Vec<String> = std::fs::read_dir(s.root().join(names::PERMS_DIR))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    let mut want = vec![
        format!("p{waiting}.json"),
        half,
        "notes.tmp".into(),
        format!("p{taken_later}.json"),
        format!("p{taken_later}.reason"),
        "notes.txt".into(),
        "px.json".into(),
        "salt".into(),
    ];
    want.sort();
    assert_eq!(left, want);
    let end = |id| {
        (
            col::<String>(&s, id, "state"),
            col::<Option<String>>(&s, id, "closed_why"),
        )
    };
    assert_eq!(
        end(undelivered),
        ("closed".into(), Some("undelivered".into()))
    );
    assert_eq!(end(taken_later), ("denied".into(), None));
    assert_eq!(end(waiting), ("open".into(), None));
}

#[test]
fn open_perms_has_its_keys_and_is_narrowed_by_job() {
    let s = Sandbox::seeded();
    let id = open(&s);
    write(&s, |tx, _| perm::set_deadline(tx, id, Some(5)));
    let hash: String = col(&s, id, "hash");
    assert_eq!(
        open_perms(&s),
        json!([{
            "id": id, "label": format!("p{id}"), "job": JOB, "role": "worker:api", "term": "bnt-demox-api",
            "tool": "Bash", "summary": "Bash: ls", "hash": hash, "bytes": r#"{"command":"ls"}"#.len(),
            "viewable": true, "scopes": ["once"], "at": col::<i64>(&s, id, "at"),
            "expires_at": col::<i64>(&s, id, "expires_at"), "deadline_at": 5, "agent_id": null,
        }])
    );
    let other = "20261201-other";
    run(
        s.dev().args(["dev", "seed-job", other, "--short", "other"]),
        None,
    )
    .ok();
    s.bind(other, "lead", None, "bind-other", Some("session-other"));
    let seen = |mut c: Command| {
        let o = run(c.args(["status", "--json", "--no-hc"]), None);
        json_of(o.ok())["open_perms"].as_array().unwrap().len()
    };
    assert_eq!(seen(s.lead()), 1);
    assert_eq!(seen(s.lead_with(other, "bind-other", "session-other")), 0);
}

#[test]
fn list_gives_the_waiting_prompts_or_all_newest_first() {
    let s = Sandbox::seeded();
    let ids: Vec<i64> = (0..3).map(|_| open(&s)).collect();
    write(&s, |tx, _| {
        perm::close(tx, ids[1], ClosedWhy::Terminal, now_ms())
    });
    for (id, at) in ids.iter().zip([100, 200, 300]) {
        s.db()
            .execute("UPDATE perms SET at=?2 WHERE id=?1", [*id, at])
            .unwrap();
    }
    let list = |args: &[&str]| -> Vec<i64> {
        let o = run(s.cmd().args(["perm", "list", "--json"]).args(args), None);
        let v = json_of(o.ok());
        let rows = v["perms"].as_array().unwrap();
        rows.iter().map(|p| p["id"].as_i64().unwrap()).collect()
    };
    assert_eq!(list(&[]), [ids[2], ids[0]]);
    assert_eq!(list(&["--since", "101"]), [ids[2]]);
    assert_eq!(list(&["--all"]), [ids[2], ids[1], ids[0]]);
    assert_eq!(list(&["--all", "--since", "200"]), [ids[2], ids[1]]);
    run(s.cmd().args(["show", "p99", "--json"]), None).fails(15);
}

/// A hook that runs after the tool finds the row of its call, and a caller tells the banto once
#[test]
fn a_call_is_found_by_its_input_and_told_once() {
    let s = Sandbox::seeded();
    let id = open(&s);
    let find = |input: Value| {
        write(&s, |tx, root| {
            perm::last_of_call(tx, root, "session-api", "Bash", &input)
        })
        .map(|p| p.id)
    };
    assert_eq!(find(json!({"command": "ls"})), Some(id));
    assert_eq!(find(json!({"command": "ls -l"})), None);
    let twice = |f: fn(&rusqlite::Connection, i64, i64) -> Res<bool>| {
        [(); 2].map(|()| write(&s, |tx, _| f(tx, id, now_ms())))
    };
    assert_eq!(twice(perm::mark_ran), [true, false]);
    assert_eq!(twice(perm::mark_told), [true, false]);
    assert_eq!(decisions(&s, "perm-tell").len(), 1);
}

// reach-default: permission-ui
#[test]
fn the_setting_is_off_by_default() {
    let s = Sandbox::seeded();
    let o = run(s.cmd().arg("doctor"), None);
    let off = |l: &str| l.starts_with("Unavailable: permission prompts");
    assert!(o.stdout.lines().any(off), "{}", o.stdout);
}

#[test]
fn the_setting_is_read_from_the_config() {
    let s = Sandbox::seeded();
    s.write_config("[permission]\nui = true\n");
    let o = run(s.cmd().arg("doctor"), None);
    let off = |l: &str| l.starts_with("Unavailable: permission prompts");
    assert!(!o.stdout.lines().any(off), "{}", o.stdout);
}
