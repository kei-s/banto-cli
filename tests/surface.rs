//! The per-job mark `--surface sdk|term`: the lead of a surface sdk job starts in the Agent SDK host, while workers and
//! reviewers stay in terminals.
//!
//! hc, claude and the host (bnt-sdk-host) are fakes; the fake host only has to be an executable that exists (only the
//! arguments of hc run are checked). The delivery and cleanup tests write the socket of a fake host that listens in
//! the test (`common::fakehost`) into the convs row.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use banto_cli::agent::claude;
use banto_cli::names;
use common::fakehost::*;
use common::*;

const T: &str = "t1";

/// A box with a fake hc, a fake claude and a fake host, and a registered banto.
fn lab() -> Sandbox {
    let s = Sandbox::new();
    s.hc();
    for f in ["claude", "bnt-sdk-host"] {
        let p = s.dir.join(f);
        std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        make_executable(&p);
    }
    run(s.banto().args(["banto", "register"]), None).ok();
    s
}

fn wire<'a>(s: &Sandbox, c: &'a mut Command) -> &'a mut Command {
    s.with_claude(c)
        .env(Tool::SdkHost.var(), s.dir.join("bnt-sdk-host"))
}

fn banto_wired(s: &Sandbox) -> Command {
    let mut c = s.banto();
    wire(s, &mut c);
    c
}

fn start_scratch(s: &Sandbox, extra: &[&str]) -> Out {
    let mut c = banto_wired(s);
    c.args(["start", "--project", "proj", "--kind", "scratch"])
        .args(extra)
        .args(["alpha", "alpha-x"]);
    run(&mut c, Some("first job"))
}

fn surface_of(s: &Sandbox, job: &str) -> String {
    s.db()
        .query_row(
            "SELECT coalesce(surface, 'term') FROM jobs WHERE name=?1",
            [job],
            |r| r.get(0),
        )
        .unwrap()
}

/// The lead of surface sdk starts the host with hc run (role lead, the lead hooks, bind) and convs gets a lead, sdk, job row.
#[test]
fn start_surface_sdk_launches_lead_host() {
    let s = lab();
    start_scratch(&s, &["--surface", "sdk"]).ok();
    let name = s.job_name("alpha-x");
    assert_eq!(surface_of(&s, &name), "sdk");
    let a = s.hc_run_args(0);
    let host = a
        .iter()
        .position(|x| x == &s.dir.join("bnt-sdk-host").display().to_string())
        .unwrap_or_else(|| panic!("the host was not started: {a:?}"));
    let h = &a[host..];
    assert!(has_pair(h, "--role", "lead"), "{a:?}");
    assert!(has_pair(h, "--term", "bnt-alpha"), "{a:?}");
    let bind: String = s
        .db()
        .query_row("SELECT bind FROM terms WHERE name='bnt-alpha'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(
        a[..host].contains(&format!("{}={bind}", names::env_var("BIND"))),
        "{a:?}"
    );
    assert!(
        has_pair(
            h,
            "--plugin-dir",
            &s.dir.join(claude::PLUGIN_DIR_REL).display().to_string()
        ),
        "{a:?}"
    );
    let (sid, role, surface, job): (String, String, String, Option<String>) = s
        .db()
        .query_row(
            "SELECT session_id, role, surface, job FROM convs WHERE term='bnt-alpha'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        (role.as_str(), surface.as_str(), job.as_deref()),
        ("lead", "sdk", Some(name.as_str()))
    );
    assert!(has_pair(h, "--session-id", &sid), "{a:?}");
}

/// Without `--surface`, `[launch] surface` of config.toml decides.
#[test]
fn start_surface_default_from_config() {
    let s = lab();
    s.write_config("[launch]\nsurface = \"sdk\"\n");
    start_scratch(&s, &[]).ok();
    assert_eq!(surface_of(&s, &s.job_name("alpha-x")), "sdk");
}

/// The `--surface` of queue add is kept until start --from-queue.
#[test]
fn queue_add_keeps_surface() {
    let s = lab();
    run(
        banto_wired(&s)
            .args(["queue", "add", "--project", "p", "--kind", "scratch"])
            .args(["--surface", "sdk", "alpha", "alpha-x"]),
        Some("queued job"),
    )
    .ok();
    run(banto_wired(&s).args(["start", "--from-queue", "1"]), None).ok();
    assert_eq!(surface_of(&s, &s.job_name("alpha-x")), "sdk");
}

const BRIEF: &str = "GOAL: build something\nSCOPE: src/\nACCEPTANCE:\n- it passes\nVERIFY: true\nSETUP: none\nFORBIDDEN: ~/.claude\nNOTES:\n- see\nREVIEW: no\n";

/// A worker of a surface sdk job is a terminal claude (hc run starts claude directly; convs has no worker sdk row).
#[test]
fn worker_stays_terminal_in_sdk_job() {
    let s = lab();
    run(
        s.dev().args(["dev", "seed-job", JOB, "--kind", "scratch"]),
        None,
    )
    .ok();
    s.bind(JOB, "lead", None, BIND, Some(SID));
    s.set_status(LEAD_TERM, "idle");
    s.db()
        .execute("UPDATE jobs SET surface='sdk' WHERE name=?1", [JOB])
        .unwrap();
    s.write_brief(T, BRIEF);
    let mut c = s.lead();
    wire(&s, &mut c)
        .env(names::env_var("SHELL"), "/bin/bash")
        .env(names::env_var("TRUST_POLL_MS"), "50")
        .env(names::env_var("TRUST_WAIT_MS"), "2000")
        .args(["worker", T]);
    run(&mut c, None).ok();
    let a = s.hc_run_args(0);
    assert!(
        a.contains(&s.dir.join("claude").display().to_string()),
        "{a:?}"
    );
    assert!(
        !a.contains(&s.dir.join("bnt-sdk-host").display().to_string()),
        "{a:?}"
    );
    assert!(has_pair(
        &a,
        "--label",
        &format!("{}=worker", names::label("role"))
    ));
    let n: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM convs WHERE role='worker' AND surface='sdk'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0);
}

// ---- delivery, cleanup and reopen ----------------------------------------------------------------------------------

/// The lead's terminal name (the short of seed-job).
const HTERM: &str = LEAD_TERM;
const HSID: &str = "sid-lead-sdk";

/// A surface sdk job and its bound lead (terminal demox).
fn sdk_job() -> Sandbox {
    let s = lab();
    run(
        s.dev().args(["dev", "seed-job", JOB, "--project", "none"]),
        None,
    )
    .ok();
    s.bind(JOB, "lead", None, BIND, Some(SID));
    s.set_status(HTERM, "idle");
    s.db()
        .execute("UPDATE jobs SET surface='sdk' WHERE name=?1", [JOB])
        .unwrap();
    s
}

/// Writes the lead's conversation row (surface sdk) straight into the ledger.
fn lead_conv(
    s: &Sandbox,
    sid: &str,
    epoch: i64,
    sock: Option<&Path>,
    state: Option<&str>,
    owner: Option<u32>,
) {
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, owner_pid, sock, state, state_at)
             VALUES (?1, ?2, ?3, 'lead', 'sdk', ?4, '/work', ?5, ?6, ?7, 1)",
            rusqlite::params![
                sid,
                HTERM,
                JOB,
                epoch,
                owner,
                sock.map(|p| p.display().to_string()),
                state
            ],
        )
        .unwrap();
}

fn conv_row(s: &Sandbox, sid: &str) -> (i64, Option<String>) {
    s.db()
        .query_row(
            "SELECT epoch, state FROM convs WHERE session_id=?1",
            [sid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
}

fn lead_wired(s: &Sandbox) -> Command {
    let mut c = s.lead();
    wire(s, &mut c);
    c
}

fn sends(s: &Sandbox) -> usize {
    s.hc_calls()
        .iter()
        .filter(|c| c.starts_with("send"))
        .count()
}

/// A message to an idle sdk lead goes to the host as POST /input (hc's status is not read and hc send is not used).
#[test]
fn deliver_to_sdk_lead_idle_posts_input() {
    let s = sdk_job();
    let h = FakeHost::start(true);
    lead_conv(
        &s,
        HSID,
        1,
        Some(&h.path),
        Some("idle"),
        Some(std::process::id()),
    );
    // the terminal says working (a reader would not send); an sdk lead reads the state in convs
    s.set_status(HTERM, "working");
    let o = run(
        banto_wired(&s).args(["post", "request", JOB]),
        Some("do the next"),
    );
    o.ok();
    let id = o.message_id();
    let inputs = h.inputs();
    assert_eq!(inputs.len(), 1, "{inputs:?} {}", o.stdout);
    assert!(
        inputs[0]["text"]
            .as_str()
            .unwrap()
            .contains(&format!("request {id}")),
        "{inputs:?}"
    );
    assert_eq!(sends(&s), 0, "{:?}", s.hc_calls());
    assert_eq!(s.delivery_count(id, Some("sent")), 1, "{}", o.stdout);
}

/// Nothing is sent to a working sdk lead (convs state wins even if the host says idle); it stays undelivered until the
/// Stop hook hands it over.
#[test]
fn deliver_to_sdk_lead_working_waits_for_stop() {
    let s = sdk_job();
    let h = FakeHost::start(true);
    lead_conv(
        &s,
        HSID,
        1,
        Some(&h.path),
        Some("working"),
        Some(std::process::id()),
    );
    let o = run(
        banto_wired(&s).args(["post", "request", JOB]),
        Some("do the next"),
    );
    o.ok();
    let id = o.message_id();
    assert!(h.inputs().is_empty(), "{:?} {}", h.inputs(), o.stdout);
    assert_eq!(sends(&s), 0, "{:?}", s.hc_calls());
    assert_eq!(s.delivery_count(id, Some("sent")), 0, "{}", o.stdout);
    let stop = run(
        lead_wired(&s).args(["hook", "stop"]),
        Some(&format!(r#"{{"session_id":"{SID}"}}"#)),
    );
    stop.ok();
    assert!(stop.stdout.contains("\"block\""), "{}", stop.stdout);
    assert!(stop.stdout.contains(&id.to_string()), "{}", stop.stdout);
}

/// A child that ends and cleans up (plays claude); also stopped on Drop.
struct Owner(Arc<Mutex<std::process::Child>>);

impl Owner {
    fn spawn() -> Owner {
        let c = Command::new("/bin/sleep")
            .arg("600")
            .env_clear()
            .spawn()
            .unwrap();
        Owner(Arc::new(Mutex::new(c)))
    }
    fn pid(&self) -> u32 {
        self.0.lock().unwrap().id()
    }
    fn stop(c: &Arc<Mutex<std::process::Child>>) {
        let mut c = c.lock().unwrap();
        let _ = c.kill();
        let _ = c.wait();
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        Owner::stop(&self.0);
    }
}

/// finish sends POST /close to the sdk lead's host, kills and removes the terminal after claude ended, and closes the row.
#[test]
fn finish_closes_sdk_host() {
    let s = sdk_job();
    let owner = Owner::spawn();
    let log = s.dir.join("hc-calls.log");
    let at_close = Arc::new(Mutex::new(None::<usize>));
    let (o2, a2) = (owner.0.clone(), at_close.clone());
    let h = FakeHost::start_with_close(Box::new(move || {
        let n = std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .count();
        *a2.lock().unwrap() = Some(n);
        Owner::stop(&o2);
    }));
    lead_conv(&s, HSID, 1, Some(&h.path), Some("idle"), Some(owner.pid()));
    run(
        lead_wired(&s).args(["finish", "done", "--result", "success"]),
        Some("finished"),
    )
    .ok();
    let rm = format!("rm --json {HTERM}");
    assert!(
        s.wait_until(Duration::from_secs(30), || s.hc_calls().contains(&rm)),
        "{:?}",
        s.hc_calls()
    );
    assert_eq!(h.closes.load(std::sync::atomic::Ordering::SeqCst), 1);
    let at = at_close.lock().unwrap().expect("no POST /close");
    let calls = s.hc_calls();
    let kill = calls
        .iter()
        .position(|c| c == &format!("kill --json {HTERM}"))
        .unwrap_or_else(|| panic!("{calls:?}"));
    assert!(
        kill >= at,
        "kill before /close: {calls:?} ({at} lines at /close)"
    );
    assert_eq!(conv_row(&s, HSID).1.as_deref(), Some("closed"));
}

/// reopen starts the sdk lead again from the host with a resume of the same session id (generation +1) and closes the
/// old conversation of the same terminal name.
#[test]
fn reopen_sdk_restarts_host() {
    let s = sdk_job();
    lead_conv(&s, "sid-older", 1, None, Some("idle"), None);
    lead_conv(&s, HSID, 2, None, Some("lost"), None);
    s.set_status(HTERM, "finished");
    run(banto_wired(&s).args(["reopen", JOB]), None).ok();
    let a = s.hc_run_args(0);
    let host = a
        .iter()
        .position(|x| x == &s.dir.join("bnt-sdk-host").display().to_string())
        .unwrap_or_else(|| panic!("the host was not started: {a:?}"));
    let h = &a[host..];
    assert!(has_pair(h, "--resume", HSID), "{a:?}");
    assert!(!h.iter().any(|x| x == "--session-id"), "{a:?}");
    assert!(has_pair(h, "--epoch", "3"), "{a:?}");
    assert_eq!(conv_row(&s, HSID), (3, None));
    assert_eq!(conv_row(&s, "sid-older").1.as_deref(), Some("closed"));
}

/// The screen's `bnt reopen` (role ui), with the fakes of an sdk job.
fn ui_reopen(s: &Sandbox, job: &str) -> Out {
    let mut c = s.cmd();
    s.as_ui(wire(s, &mut c));
    s.trace_redeliver(&mut c).args(["reopen", job, "--json"]);
    let o = run(&mut c, None);
    s.wait_redelivers_done();
    o
}

fn json_of(o: &Out) -> serde_json::Value {
    serde_json::from_str(o.stdout.trim()).unwrap_or_else(|e| panic!("{e}: {}", o.stdout))
}

/// Everything a refused reopen must leave as it was: the jobs, convs, terms, events and messages rows.
fn ledger_rows(s: &Sandbox) -> Vec<String> {
    let db = s.db();
    let mut out = Vec::new();
    for t in ["jobs", "convs", "terms", "events", "messages"] {
        let mut st = db
            .prepare(&format!("SELECT * FROM {t} ORDER BY rowid"))
            .unwrap();
        let n = st.column_count();
        let rows = st
            .query_map([], |r| {
                (0..n)
                    .map(|i| {
                        r.get::<_, rusqlite::types::Value>(i)
                            .map(|v| format!("{v:?}"))
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap();
        for r in rows {
            out.push(format!("{t}: {}", r.unwrap().join("|")));
        }
    }
    out
}

/// The screen restarts the lead of an active sdk job whose conversation is lost (its host terminal stayed live): the
/// host is started again with a resume of the same session (a new generation, before its claim), the job stays active,
/// and the JSON says so.
#[test]
fn ui_reopens_lost_sdk_lead() {
    let s = sdk_job();
    lead_conv(&s, HSID, 1, None, Some("lost"), None);
    let o = ui_reopen(&s, JOB);
    o.ok();
    let v = json_of(&o);
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["job"], JOB, "{v}");
    assert_eq!(v["role"], "lead", "{v}");
    assert_eq!(v["term"], HTERM, "{v}");
    assert_eq!(v["resumed"], true, "{v}");
    assert_eq!(v["session_id"], HSID, "{v}");
    assert_eq!(v["state"], "active", "{v}");
    assert_eq!(conv_row(&s, HSID), (2, None));
    let a = s.hc_run_args(0);
    assert!(has_pair(&a, "--resume", HSID), "{a:?}");
    let state: String = s
        .db()
        .query_row("SELECT state FROM jobs WHERE name=?1", [JOB], |r| r.get(0))
        .unwrap();
    assert_eq!(state, "active");
}

/// The screen cannot restart a lead that runs: exit 4, reason lead-alive, and the ledger is as it was (no host started).
#[test]
fn ui_reopen_refuses_live_lead() {
    let s = sdk_job();
    lead_conv(&s, HSID, 1, None, Some("idle"), Some(std::process::id()));
    s.age_own_agents();
    let before = ledger_rows(&s);
    let o = ui_reopen(&s, JOB);
    o.fails(4);
    let v = json_of(&o);
    assert_eq!(
        (v["ok"].clone(), v["reason"].clone()),
        (false.into(), "lead-alive".into()),
        "{v}"
    );
    assert_eq!(ledger_rows(&s), before);
    assert!(
        !s.hc_calls().iter().any(|c| c.starts_with("run")),
        "{:?}",
        s.hc_calls()
    );
}

/// A held job is the banto's to reopen and a job that does not exist is no job: the screen is refused with those reasons
/// and nothing changes.
#[test]
fn ui_reopen_refuses_held_and_missing_job() {
    let s = sdk_job();
    lead_conv(&s, HSID, 1, None, Some("lost"), None);
    s.db()
        .execute("UPDATE jobs SET state='held' WHERE name=?1", [JOB])
        .unwrap();
    s.age_own_agents();
    let before = ledger_rows(&s);
    let o = ui_reopen(&s, JOB);
    o.fails(6);
    assert_eq!(json_of(&o)["reason"], "job-held", "{}", o.stdout);
    let o = ui_reopen(&s, "20261116-nothing");
    o.fails(2);
    assert_eq!(json_of(&o)["reason"], "no-job", "{}", o.stdout);
    assert_eq!(ledger_rows(&s), before);
}

/// When a later sdk job uses a terminal name whose generation reopen raised (the closed rows of the earlier job stay),
/// the new row's generation is the next after the highest and the host's claim passes.
#[test]
fn start_sdk_on_term_with_higher_closed_epoch_claims() {
    let s = lab();
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, state, state_at)
             VALUES ('sid-done', 'bnt-alpha', '20261101-alpha-old', 'lead', 'sdk', 2, '/work', 'closed', 1)",
            [],
        )
        .unwrap();
    start_scratch(&s, &["--surface", "sdk"]).ok();
    let a = s.hc_run_args(0);
    let epoch = a
        .windows(2)
        .find(|w| w[0] == "--epoch")
        .map(|w| w[1].clone())
        .unwrap_or_else(|| panic!("{a:?}"));
    run(
        s.cmd().args([
            "sdk",
            "claim",
            "bnt-alpha",
            "--epoch",
            &epoch,
            "--pid",
            &std::process::id().to_string(),
            "--cc-version",
            "9.9.9",
        ]),
        None,
    )
    .ok();
    let job: Option<String> = s
        .db()
        .query_row(
            "SELECT job FROM convs WHERE term='bnt-alpha' AND state='idle'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(job, Some(s.job_name("alpha-x")));
}
