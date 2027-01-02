//! The model against the code: traces of the module MailTrace of spec/Mail.qnt (`quint run --mbt`, through
//! quint-connect) are replayed against the message code (src/deliver.rs, src/wait.rs and the inbox of src/message.rs)
//! in a throwaway HOME and state root with the fake hc, and after every step each message (not posted, not sent, sent,
//! read) and each recipient's wait (waiting, what it returned) are the same on both sides
//! (docs/decisions/20261210-mail-trace-replay.md). It runs `quint` from PATH (mise provides it). The seed is fixed, so
//! a failure comes back on every run; change `seed` to sample other traces.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail, ensure};
use banto_cli::context::{self, Ctx};
use banto_cli::deliver::{self, Delivery};
use banto_cli::env::Env;
use banto_cli::error::Res;
use banto_cli::ledger::Ledger;
use banto_cli::message::{self, MessageKind, MessageState, NewMessage, Shown};
use banto_cli::names;
use banto_cli::wait::{self, Begin, Came, WaitLock, Want};
use common::{BIND, JOB, LEAD_TERM, SID, Sandbox, TEST_PATH, TEST_TZ, Tool};
use quint_connect::{Driver, Result, State, Step, runner, switch};
use serde::Deserialize;

/// A message of the model (M = 1..3).
type Msg = i64;

/// The worker's task, bind and session.
const TASK: &str = "t1";
const WORKER_BIND: &str = "bind-worker-1";
const WORKER_SID: &str = "session-worker-1";

/// How long a wait that must return on a message may take: it returns on its first look, so the limit is only reached
/// when the code does not return on the message (then the hold door at the limit shows it).
const TAKE_LIMIT: Duration = Duration::from_secs(20);

fn ok<T>(r: Res<T>) -> Result<T> {
    r.map_err(|e| anyhow!("{e}"))
}

/// A recipient of the model ("lead" or "worker").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
enum Who {
    #[serde(rename = "lead")]
    Lead,
    #[serde(rename = "worker")]
    Worker,
}

const WHO: [Who; 2] = [Who::Lead, Who::Worker];

impl Who {
    fn addr(self) -> String {
        match self {
            Who::Lead => "lead".to_string(),
            Who::Worker => format!("worker:{TASK}"),
        }
    }

    /// The sender of the messages to it (the model has none; any role that may post to it).
    fn sender(self) -> &'static str {
        match self {
            Who::Lead => "banto",
            Who::Worker => "lead",
        }
    }
}

impl TryFrom<String> for Who {
    type Error = anyhow::Error;
    fn try_from(s: String) -> Result<Who> {
        match s.as_str() {
            "lead" => Ok(Who::Lead),
            "worker" => Ok(Who::Worker),
            _ => bail!("not a recipient: {s}"),
        }
    }
}

/// A message as both sides see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    NotPosted,
    /// unread, and no delivery counts (no `sent` row of a push or of a wait)
    NotSent,
    /// unread and delivered (pushed to the terminal, or taken by a wait)
    Sent,
    /// read (or done) without a delivery
    Read,
    /// read after a delivery
    ReadSent,
}

/// What the test compares: each message, the recipients whose wait is waiting, and what each recipient's wait returned
/// (a worker's until it printed, a lead's until it marked them read).
#[derive(Debug, Deserialize)]
#[serde(from = "Model")]
struct View {
    msgs: BTreeMap<Msg, Seen>,
    waiting: BTreeSet<Who>,
    returned: BTreeMap<Who, BTreeSet<Msg>>,
    /// the steps of the trace that led here (only the code side has them; not compared)
    #[serde(skip)]
    trail: Vec<String>,
}

impl PartialEq for View {
    /// quint-connect prints the two states only when it is built with QUINT_VERBOSE, so a mismatch prints them here.
    fn eq(&self, other: &View) -> bool {
        let same = self.msgs == other.msgs
            && self.waiting == other.waiting
            && self.returned == other.returned;
        if !same {
            let (model, code) = if self.trail.is_empty() {
                (self, other)
            } else {
                (other, self)
            };
            eprintln!(
                "after step {} of the trace ({}):\n  model: messages {:?}, waiting {:?}, returned {:?}\n  code:  messages {:?}, waiting {:?}, returned {:?}",
                code.trail.len(),
                code.trail.join(", "),
                model.msgs,
                model.waiting,
                model.returned,
                code.msgs,
                code.waiting,
                code.returned
            );
        }
        same
    }
}

/// The variables of spec/Mail.qnt that the view reads.
#[derive(Deserialize)]
struct Model {
    #[serde(rename = "MailTrace::Mail::st")]
    st: BTreeMap<Msg, String>,
    #[serde(rename = "MailTrace::Mail::sent")]
    sent: BTreeMap<Msg, bool>,
    #[serde(rename = "MailTrace::Mail::wph")]
    wph: BTreeMap<Who, String>,
    #[serde(rename = "MailTrace::Mail::wset")]
    wset: BTreeMap<Who, BTreeSet<Msg>>,
}

impl From<Model> for View {
    /// A wait is waiting in "loop"; it returned its set in "got" (taken) and "shown" (a lead's wait printed them).
    fn from(m: Model) -> View {
        let msgs =
            m.st.iter()
                .map(|(id, st)| {
                    let sent = m.sent[id];
                    let seen = match (st.as_str(), sent) {
                        ("none", _) => Seen::NotPosted,
                        ("unread", false) => Seen::NotSent,
                        ("unread", true) => Seen::Sent,
                        ("read", false) => Seen::Read,
                        ("read", true) => Seen::ReadSent,
                        (other, _) => panic!("message state {other} is not in the trace"),
                    };
                    (*id, seen)
                })
                .collect();
        View {
            msgs,
            waiting: WHO.into_iter().filter(|r| m.wph[r] == "loop").collect(),
            returned: WHO
                .into_iter()
                .map(|r| {
                    let s = match m.wph[&r].as_str() {
                        "got" | "shown" => m.wset[&r].clone(),
                        _ => BTreeSet::new(),
                    };
                    (r, s)
                })
                .collect(),
            trail: Vec::new(),
        }
    }
}

/// One trace in the code: a seeded state root with a lead and a worker on fake hc terminals, the waits the test holds
/// between their start and their return, and what they returned.
struct Run {
    sandbox: Sandbox,
    ledger: Ledger,
    /// the environment of a delivery (no role)
    env: Env,
    /// model message -> ledger ID
    ids: BTreeMap<Msg, i64>,
    /// a wait between its start and its return: its lock (begin_wait)
    waits: BTreeMap<Who, WaitLock>,
    /// what a wait returned (ledger IDs), and what a lead's wait printed (to mark)
    returned: BTreeMap<Who, Vec<i64>>,
    shown: Vec<Shown>,
}

struct Replay {
    /// the state root right after the setup, copied into each trace's sandbox (bnt's setup commands run once)
    seed: Sandbox,
    run: Option<Run>,
    trail: Vec<String>,
}

impl Run {
    /// A fresh sandbox with the fake hc and a copy of the seeded state root.
    fn new(seed: &Sandbox) -> Run {
        let sandbox = Sandbox::new();
        copy_dir(&seed.root(), &sandbox.root());
        sandbox.hc();
        let env = env_of(&sandbox, &[]);
        let ledger = Ledger::open(&sandbox.root()).unwrap();
        let run = Run {
            sandbox,
            env,
            ids: BTreeMap::new(),
            waits: BTreeMap::new(),
            returned: BTreeMap::new(),
            shown: Vec::new(),
            ledger,
        };
        for r in WHO {
            run.set_status(r, "idle");
        }
        run
    }

    fn term(&self, r: Who) -> String {
        match r {
            Who::Lead => LEAD_TERM.to_string(),
            Who::Worker => {
                let conn = self.sandbox.db();
                context::latest_term(&conn, &r.addr(), Some(JOB))
                    .unwrap()
                    .expect("the worker has a terminal")
                    .name
            }
        }
    }

    /// The agent's state as the fake hc shows it (the environment of the model: agent).
    fn set_status(&self, r: Who, word: &str) {
        self.sandbox.set_status(&self.term(r), word);
    }

    /// The role's context, as `bnt inbox` and `bnt wait` of that agent resolve it.
    fn ctx(&mut self, r: Who) -> Result<Ctx> {
        let env = match r {
            Who::Lead => env_of(
                &self.sandbox,
                &[("ROLE", "lead"), ("JOB", JOB), ("BIND", BIND)],
            )
            .with("CLAUDE_CODE_SESSION_ID", SID),
            Who::Worker => env_of(
                &self.sandbox,
                &[
                    ("ROLE", "worker"),
                    ("JOB", JOB),
                    ("TASK", TASK),
                    ("BIND", WORKER_BIND),
                ],
            )
            .with("CLAUDE_CODE_SESSION_ID", WORKER_SID),
        };
        ok(self.ledger.read(|tx| context::resolve(tx, &env)))
    }

    fn msg_of(&self, id: i64) -> Result<Msg> {
        self.ids
            .iter()
            .find(|(_, v)| **v == id)
            .map(|(m, _)| *m)
            .ok_or_else(|| anyhow!("message {id} is not one of the trace"))
    }

    fn id(&self, m: Msg) -> Result<i64> {
        self.ids
            .get(&m)
            .copied()
            .ok_or_else(|| anyhow!("message {m} was not posted"))
    }

    /// A push wakes the agent (the model's push moves an idle agent to working).
    fn after_delivery(&self, r: Who, d: &[Delivery]) {
        if d.iter().any(|d| matches!(d, Delivery::Sent { .. })) {
            self.set_status(r, "working");
        }
    }

    /// wait::wait of `bnt wait --message` with the given limit; its lock is the one taken at its start.
    fn wait(&mut self, r: Who, limit: Duration, limit_hold: Option<&Path>) -> Result<Option<Came>> {
        let lock = self
            .waits
            .remove(&r)
            .context("a wait returns that did not start")?;
        // the replay runs one step at a time, so nothing happens between the lock's drop and wait's own begin_wait
        drop(lock);
        let want = Want {
            message: true,
            pr: None,
            worker: None,
            verify: None,
            any: false,
            verify_slots: 0,
            queue_times: banto_cli::slotq::Times::default(),
            gate: None,
            perm_settle: Duration::ZERO,
            pass: Vec::new(),
        };
        let came = ok(wait::wait(
            &mut self.ledger,
            None,
            &r.addr(),
            Some(JOB),
            &want,
            limit,
            Duration::from_millis(10),
            None,
            limit_hold,
            None,
            None,
            wait::ReadDoors::default(),
            Duration::from_secs(60),
        ))?;
        // the wait's Bash call ends: its agent gets a turn
        self.set_status(r, "working");
        Ok(came)
    }

    fn keep_returned(&mut self, r: Who, came: Option<Came>) -> Result {
        let ids = match came {
            None => Vec::new(),
            Some(Came::Message(u)) => u.iter().map(|(id, ..)| *id).collect(),
            Some(other) => bail!("the wait returned {other:?}, not messages"),
        };
        if !ids.is_empty() {
            self.returned.insert(r, ids);
        }
        Ok(())
    }
}

/// One job with its bound lead and worker and a registered banto (bnt dev seed-job, dev bind, banto register).
fn seeded() -> Sandbox {
    let s = Sandbox::seeded();
    s.bind(JOB, "worker", Some(TASK), WORKER_BIND, Some(WORKER_SID));
    s
}

/// Copies the folder `from` (files and folders only) to `to`.
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let goal = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &goal);
        } else {
            std::fs::copy(e.path(), goal).unwrap();
        }
    }
}

/// The environment of the code in the sandbox (HOME, the state root, TZ, PATH and the fake hc) and `BANTO_<k>` = v.
fn env_of(s: &Sandbox, banto: &[(&str, &str)]) -> Env {
    let mut pairs: Vec<(String, String)> = vec![
        ("HOME".into(), s.dir.display().to_string()),
        ("TZ".into(), TEST_TZ.into()),
        ("PATH".into(), TEST_PATH.into()),
        (names::env_var(names::ROOT), s.root().display().to_string()),
        (Tool::Hc.var(), s.dir.join("hc").display().to_string()),
        (
            Tool::Claude.var(),
            s.dir.join("no-claude").display().to_string(),
        ),
        (names::env_var(names::HC_CHECK_TIMEOUT_MS), "30000".into()),
    ];
    pairs.extend(
        banto
            .iter()
            .map(|(k, v)| (names::env_var(k), v.to_string())),
    );
    Env::from_pairs(pairs)
}

impl State<Replay> for View {
    fn from_driver(d: &Replay) -> Result<View> {
        let run = d.run.as_ref().context("no trace")?;
        let conn = run.sandbox.db();
        let mut msgs = BTreeMap::new();
        for m in 1..=3 {
            let seen = match run.ids.get(&m) {
                None => Seen::NotPosted,
                Some(id) => {
                    let row = ok(message::get_message(&conn, *id))?.context("no message")?;
                    let sent = ok(deliver::was_sent(&conn, *id))?;
                    match (row.state, sent) {
                        (MessageState::Unread, false) => Seen::NotSent,
                        (MessageState::Unread, true) => Seen::Sent,
                        (MessageState::Read | MessageState::Done, false) => Seen::Read,
                        (MessageState::Read | MessageState::Done, true) => Seen::ReadSent,
                        (MessageState::Withdrawn, _) => bail!("message {m} was withdrawn"),
                    }
                }
            };
            msgs.insert(m, seen);
        }
        let root = run.sandbox.root();
        let waiting = WHO
            .into_iter()
            .filter(|r| wait::waiting_for_message(&root, JOB, &r.addr()))
            .collect();
        let mut returned = BTreeMap::new();
        for r in WHO {
            let ids = run.returned.get(&r).cloned().unwrap_or_default();
            returned.insert(
                r,
                ids.iter()
                    .map(|id| run.msg_of(*id))
                    .collect::<Result<_>>()?,
            );
        }
        Ok(View {
            msgs,
            waiting,
            returned,
            trail: d.trail.clone(),
        })
    }
}

impl Driver for Replay {
    type State = View;

    fn step(&mut self, step: &Step) -> Result {
        switch!(step {
            traceInit => self.init(),
            post(m: Msg) => self.on_msg("post", m, Replay::post)?,
            deliverPost(m: Msg) => self.on_msg("deliverPost", m, Replay::deliver_post)?,
            redeliver(r: String) => self.on_who("redeliver", r, Replay::redeliver)?,
            deliverEnd(r: String) => self.on_who("deliverEnd", r, |_, _| Ok(()))?,
            waitStart(r: String) => self.on_who("waitStart", r, Replay::wait_start)?,
            waitTake(r: String) => self.on_who("waitTake", r, Replay::wait_take)?,
            waitTimeout(r: String) => self.on_who("waitTimeout", r, Replay::wait_timeout)?,
            waitPrint(r: String) => self.on_who("waitPrint", r, Replay::wait_print)?,
            waitMark(r: String) => self.on_who("waitMark", r, Replay::wait_mark)?,
            inbox(r: String) => self.on_who("inbox", r, Replay::inbox)?,
            agentStop(r: String) => self.on_who("agentStop", r, |run, r| { run.set_status(r, "idle"); Ok(()) })?,
            agentTurn(r: String) => self.on_who("agentTurn", r, |run, r| { run.set_status(r, "working"); Ok(()) })?,
        })
    }
}

/// The recipient of a model message (rcpt of MailTrace's traceInit).
fn rcpt(m: Msg) -> Who {
    if m == 3 { Who::Lead } else { Who::Worker }
}

impl Replay {
    fn new() -> Replay {
        Replay {
            seed: seeded(),
            run: None,
            trail: Vec::new(),
        }
    }

    /// A new trace: the waits go first (their drop writes into the old root), then a fresh sandbox.
    fn init(&mut self) {
        self.run = None;
        self.trail.clear();
        self.run = Some(Run::new(&self.seed));
    }

    /// One step, written down for the message of a mismatch.
    fn step_of(&mut self, label: String, f: impl FnOnce(&mut Run) -> Result) -> Result {
        self.trail.push(label);
        let run = self.run.as_mut().context("a step before traceInit")?;
        f(run).map_err(|e| {
            anyhow!(
                "{e:#}\n  at step {} of the trace ({})",
                self.trail.len(),
                self.trail.join(", ")
            )
        })
    }

    fn on_msg(&mut self, action: &str, m: Msg, f: fn(&mut Run, Msg) -> Result) -> Result {
        self.step_of(format!("{action}({m})"), |run| f(run, m))
    }

    fn on_who(&mut self, action: &str, r: String, f: fn(&mut Run, Who) -> Result) -> Result {
        let who = Who::try_from(r)?;
        self.step_of(format!("{action}({})", who.addr()), |run| f(run, who))
    }

    /// message::insert_message (bnt post without its own delivery, which is deliverPost).
    fn post(run: &mut Run, m: Msg) -> Result {
        let r = rcpt(m);
        let body = format!("message {m}");
        let new = NewMessage {
            job: JOB,
            kind: MessageKind::Info,
            sender: r.sender(),
            recipient: &r.addr(),
            ref_: None,
            body: &body,
            decisions: None,
            approve: None,
            wait_ok: false,
            dedup: false,
            head: None,
        };
        let posted = ok(run
            .ledger
            .write(|tx| message::insert_message(tx, &new, banto_cli::timefmt::now_ms())))?;
        ensure!(
            run.ids.insert(m, posted.id()).is_none(),
            "message {m} posted twice"
        );
        Ok(())
    }

    /// deliver::deliver_to of the posted message (deliver_posted without the recheck child it starts for a working
    /// recipient: that recheck is a redeliver here).
    fn deliver_post(run: &mut Run, m: Msg) -> Result {
        let r = rcpt(m);
        let id = run.id(m)?;
        let env = run.env.clone();
        let d = ok(deliver::deliver_to(
            &mut run.ledger,
            &env,
            JOB,
            &r.addr(),
            &[(id, MessageKind::Info)],
        ))?;
        run.after_delivery(r, &[d]);
        Ok(())
    }

    /// deliver::redeliver of every message posted to `r` (it drops the read and delivered ones itself, as the watcher's
    /// call does).
    fn redeliver(run: &mut Run, r: Who) -> Result {
        let ids: Vec<i64> = run
            .ids
            .iter()
            .filter(|(m, _)| rcpt(**m) == r)
            .map(|(_, id)| *id)
            .collect();
        let env = run.env.clone();
        let d = ok(deliver::redeliver(&mut run.ledger, &env, &ids))?;
        run.after_delivery(r, &d);
        Ok(())
    }

    /// wait::begin_wait, the start of wait::wait: the lock is held until the wait returns (waitTake, waitTimeout).
    fn wait_start(run: &mut Run, r: Who) -> Result {
        let lock = match ok(wait::begin_wait(&run.sandbox.root(), JOB, &r.addr()))? {
            Begin::Held(w) => w,
            other => bail!("begin_wait gave {other:?} where the model's wait starts"),
        };
        ensure!(run.waits.insert(r, lock).is_none(), "two waits of {r:?}");
        Ok(())
    }

    /// wait::wait returns on the unread messages before its limit. The hold door at the limit is set, so a wait that
    /// returns only at its limit (a wait that does not return on the message) leaves its ready mark.
    fn wait_take(run: &mut Run, r: Who) -> Result {
        let hold = run.sandbox.dir.join("limit-hold");
        std::fs::write(&hold, "")?;
        let came = run.wait(r, TAKE_LIMIT, Some(&hold));
        std::fs::remove_file(&hold)?;
        let came = came?;
        ensure!(
            !hold.with_extension("ready").exists(),
            "the wait of {r:?} returned at its limit, not on the messages"
        );
        ensure!(
            matches!(came, Some(Came::Message(_))),
            "the wait of {r:?} returned {came:?} where the model takes messages"
        );
        run.keep_returned(r, came)
    }

    /// wait::wait at its limit (a zero limit: its first look and then the reread at the limit).
    fn wait_timeout(run: &mut Run, r: Who) -> Result {
        let came = run.wait(r, Duration::ZERO, None)?;
        run.keep_returned(r, came)
    }

    /// A lead's wait prints the unread bodies (message::inbox_peek); a worker's prints the IDs it took.
    fn wait_print(run: &mut Run, r: Who) -> Result {
        run.returned.remove(&r);
        if r == Who::Lead {
            let ctx = run.ctx(r)?;
            let res = ok(run.ledger.read(|tx| message::inbox_peek(tx, &ctx)))?;
            run.returned
                .insert(r, res.shown.iter().map(|s| s.message.id).collect());
            run.shown = res.shown;
        }
        run.set_status(r, "working");
        Ok(())
    }

    /// A lead's wait marks what it printed read (message::inbox_mark).
    fn wait_mark(run: &mut Run, r: Who) -> Result {
        let ctx = run.ctx(r)?;
        let shown = std::mem::take(&mut run.shown);
        ok(run.ledger.write(|tx| message::inbox_mark(tx, &ctx, &shown)))?;
        run.returned.remove(&r);
        Ok(())
    }

    /// bnt inbox (message::inbox_claim).
    fn inbox(run: &mut Run, r: Who) -> Result {
        let ctx = run.ctx(r)?;
        ok(run.ledger.write(|tx| message::inbox_claim(tx, &ctx)))?;
        Ok(())
    }
}

/// The run of `quint run --mbt` that gives the traces (the arguments of `#[quint_run]`).
const SPEC: &str = "spec/Mail.qnt";
const MAIN: &str = "MailTrace";
const INIT: &str = "traceInit";
const STEP: &str = "traceStep";
const MAX_SAMPLES: usize = 12;
const MAX_STEPS: usize = 30;
const SEED: &str = "0x3a11";

/// What `#[quint_run]` expands to, except the panic (as tests/spec_slots.rs: the whole error chain and the result of the
/// same `quint run` again).
#[test]
fn mail_traces_match_deliver_and_wait() {
    let config = runner::Config {
        test_name: "mail_traces_match_deliver_and_wait".to_string(),
        gen_config: runner::RunConfig {
            spec: SPEC.to_string(),
            main: Some(MAIN.to_string()),
            init: Some(INIT.to_string()),
            step: Some(STEP.to_string()),
            max_samples: Some(MAX_SAMPLES),
            max_steps: Some(MAX_STEPS),
            seed: SEED.to_string(),
        },
    };
    if let Err(e) = runner::run_test(Replay::new(), config) {
        panic!("{e:#}\n\n{}", quint_again());
    }
}

/// The same `quint run` as quint-connect's (its RunConfig::to_command), with the environment of the test process as
/// quint-connect gives it, into a throwaway folder: its exit code, stdout and stderr.
fn quint_again() -> String {
    let out = Sandbox::new();
    let samples = MAX_SAMPLES.to_string();
    let itf: PathBuf = out.dir.join("run_{seq}.itf.json");
    let r = Command::new("quint")
        .arg("run")
        .arg(SPEC)
        .args([
            "--seed",
            SEED,
            "--max-samples",
            &samples,
            "--n-traces",
            &samples,
        ])
        .arg("--out-itf")
        .arg(itf)
        .args([
            "--mbt",
            "--verbosity",
            "0",
            "--main",
            MAIN,
            "--init",
            INIT,
            "--step",
            STEP,
        ])
        .args(["--max-steps", &MAX_STEPS.to_string()])
        .output();
    match r {
        Ok(o) => format!(
            "quint run again: {}\n--- stdout\n{}--- stderr\n{}",
            o.status,
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
        Err(e) => format!("quint run again did not start: {e}"),
    }
}
