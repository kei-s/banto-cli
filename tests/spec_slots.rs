//! The model against the code: traces of the module SlotsTrace of spec/Slots.qnt (`quint run --mbt`, through
//! quint-connect) are replayed against src/slotq.rs in a throwaway state root, and after every step the slots and the
//! queue that the code left on disk equal those of the model (docs/decisions/20261210-slots-trace-kinds.md). It runs
//! `quint` from PATH (mise provides it). The seed is fixed, so a failure comes back on every run; change `seed` to
//! sample other traces.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::process::Command;

use anyhow::{Context as _, anyhow, bail, ensure};
use banto_cli::error::Res;
use banto_cli::names;
use banto_cli::slot::{self, Held};
use banto_cli::slotq::{self, Kind, Seat, Times};
use common::Sandbox;
use quint_connect::{Driver, Result, State, Step, runner, switch};
use serde::Deserialize;

/// The slots of the model (N of SlotsTrace in spec/Slots.qnt).
const SLOTS: u32 = 2;
/// Long enough that no reservation or kept seat runs out by itself during a run: only `expire` ends one.
const TIMES: Times = Times {
    reserve_ms: 3_600_000,
    keep_ms: 3_600_000,
};

/// A party of the model (P = 1..3).
type Party = i64;

/// The kind of a party (KINDS of SlotsTrace).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum PartyKind {
    /// `bnt slot --`
    Slot,
    /// a lead's `bnt verify` and `bnt wait --verify`
    Verify,
    /// a lead's `bnt land`, which runs verify itself
    Land,
}

/// The name a party uses in the queue and as the holder of a slot: a bnt slot's own, or a verify's (bnt land joins the
/// queue under the name of its verify, as src/cli/land.rs does).
fn key(x: Party, k: PartyKind) -> String {
    match k {
        PartyKind::Slot => format!("party-{x} (slot)"),
        PartyKind::Verify | PartyKind::Land => slotq::verify_key(&format!("party-{x}"), "t"),
    }
}

fn party_of(key: &str) -> Result<Party> {
    key.strip_prefix("party-")
        .and_then(|k| {
            k.strip_suffix(" (slot)")
                .or_else(|| k.strip_suffix("/t (verify)"))
        })
        .and_then(|k| k.parse().ok())
        .ok_or_else(|| anyhow!("not a party: {key}"))
}

fn ok<T>(r: Res<T>) -> Result<T> {
    r.map_err(|e| anyhow!("{e}"))
}

/// A queue entry as both sides see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Waiting,
    Reserved,
    Kept,
}

/// What the test compares: who holds a slot, and the queue in its order.
#[derive(Debug, Deserialize)]
#[serde(from = "Model")]
struct View {
    holding: BTreeSet<Party>,
    queue: Vec<(Party, Place)>,
    /// the kinds and the steps of the trace that led here (only the code side has them; not compared)
    #[serde(skip)]
    trail: Vec<String>,
}

impl PartialEq for View {
    /// quint-connect prints the two states only when it is built with QUINT_VERBOSE, so a mismatch prints them here.
    fn eq(&self, other: &View) -> bool {
        let same = self.holding == other.holding && self.queue == other.queue;
        if !same {
            let (model, code) = if self.trail.is_empty() {
                (self, other)
            } else {
                (other, self)
            };
            eprintln!(
                "after step {} of the trace ({}):\n  model: holding {:?}, queue {:?}\n  code:  holding {:?}, queue {:?}",
                code.trail.len() - 1,
                code.trail.join(", "),
                model.holding,
                model.queue,
                code.holding,
                code.queue
            );
        }
        same
    }
}

/// The variables of spec/Slots.qnt that the view reads.
#[derive(Deserialize)]
struct Model {
    #[serde(rename = "SlotsTrace::Slots::slot")]
    slot: BTreeMap<Party, bool>,
    #[serde(rename = "SlotsTrace::Slots::q")]
    q: BTreeMap<Party, Q>,
    #[serde(rename = "SlotsTrace::Slots::alive")]
    alive: BTreeMap<Party, bool>,
    #[serde(rename = "SlotsTrace::Slots::keep")]
    keep: BTreeMap<Party, bool>,
    #[serde(rename = "SlotsTrace::Slots::aheadOf")]
    ahead_of: BTreeMap<Party, BTreeSet<Party>>,
}

/// A queue file of the model.
#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
enum Q {
    #[serde(rename = "none")]
    Out,
    #[serde(rename = "wait")]
    Wait,
    #[serde(rename = "res")]
    Res,
}

impl From<Model> for View {
    /// The entries slotq::peek shows: a reservation, a live waiter or a kept seat (a waiter whose seat ran out stays in
    /// the model until the next advance, but peek leaves it out), in the order of their files.
    fn from(m: Model) -> View {
        let place = |x: &Party| match m.q[x] {
            Q::Out => None,
            Q::Res => Some(Place::Reserved),
            Q::Wait if m.alive[x] => Some(Place::Waiting),
            Q::Wait if m.keep[x] => Some(Place::Kept),
            Q::Wait => None,
        };
        let mut queue: Vec<(Party, Place)> =
            m.q.keys().filter_map(|x| Some((*x, place(x)?))).collect();
        queue.sort_by_key(|(x, _)| m.ahead_of[x].len());
        View {
            holding: m
                .slot
                .iter()
                .filter(|(_, h)| **h)
                .map(|(x, _)| *x)
                .collect(),
            queue,
            trail: Vec::new(),
        }
    }
}

/// The parties as processes of the code: a waiter's `Seat` and a holder's `Held`, over one throwaway state root.
struct Replay {
    kinds: BTreeMap<Party, PartyKind>,
    /// the seat of a bnt slot or bnt wait --verify, and of bnt land until it runs verify
    seats: BTreeMap<Party, Seat>,
    /// the seat a bnt land keeps while its verify runs (it leaves it when the verify ends)
    lands: BTreeMap<Party, Seat>,
    held: BTreeMap<Party, Held>,
    sandbox: Sandbox,
    trail: Vec<String>,
}

impl State<Replay> for View {
    fn from_driver(d: &Replay) -> Result<View> {
        let root = d.sandbox.root();
        let holding = ok(slot::busy(&root, SLOTS))?
            .iter()
            .map(|(_, who)| party_of(who))
            .collect::<Result<_>>()?;
        let queue = ok(slotq::peek(&root))?
            .iter()
            .map(|v| {
                let place = match v.state {
                    slotq::State::Waiting => Place::Waiting,
                    slotq::State::Reserved(_) => Place::Reserved,
                    slotq::State::Kept(_) => Place::Kept,
                };
                Ok((party_of(&v.key)?, place))
            })
            .collect::<Result<_>>()?;
        Ok(View {
            holding,
            queue,
            trail: d.trail.clone(),
        })
    }
}

impl Driver for Replay {
    type State = View;

    fn step(&mut self, step: &Step) -> Result {
        switch!(step {
            traceInit(kinds: BTreeMap<Party, PartyKind>) => self.init(kinds),
            join(x: Party) => self.run("join", x, Replay::join)?,
            take(x: Party) => self.run("take", x, Replay::take)?,
            refused(x: Party) => self.run("refused", x, Replay::refused)?,
            unreserved(x: Party) => self.run("unreserved", x, Replay::unreserved)?,
            reserved(x: Party) => self.run("reserved", x, Replay::reserved)?,
            landRun(x: Party) => self.run("landRun", x, Replay::land_run)?,
            verifyStart(x: Party) => self.run("verifyStart", x, |d, x| d.verify_start(x, true))?,
            verifyRefused(x: Party) => self.run("verifyRefused", x, |d, x| d.verify_start(x, false))?,
            childBusy(x: Party) => self.run("childBusy", x, Replay::child_busy)?,
            waitLimit(x: Party) => self.run("waitLimit", x, Replay::wait_limit)?,
            finish(x: Party) => self.run("finish", x, Replay::finish)?,
            expire(x: Party) => self.run("expire", x, Replay::expire)?,
        })
    }
}

impl Replay {
    fn new() -> Replay {
        Replay {
            kinds: BTreeMap::new(),
            seats: BTreeMap::new(),
            lands: BTreeMap::new(),
            held: BTreeMap::new(),
            sandbox: Sandbox::new(),
            trail: Vec::new(),
        }
    }

    /// One step of a party, written down for the message of a mismatch.
    fn run(&mut self, action: &str, x: Party, f: fn(&mut Replay, Party) -> Result) -> Result {
        self.trail.push(format!("{action}({x})"));
        f(self, x).map_err(|e| {
            anyhow!(
                "{e:#}\n  at step {} of the trace ({})",
                self.trail.len() - 1,
                self.trail.join(", ")
            )
        })
    }

    /// A new trace: the seats and slots go first (a seat's drop writes into its state root), then a fresh root.
    fn init(&mut self, kinds: BTreeMap<Party, PartyKind>) {
        self.seats.clear();
        self.lands.clear();
        self.held.clear();
        self.trail = vec![format!("traceInit({kinds:?})")];
        self.kinds = kinds;
        self.sandbox = Sandbox::new();
    }

    fn kind(&self, x: Party) -> Result<PartyKind> {
        self.kinds
            .get(&x)
            .copied()
            .with_context(|| format!("party {x} has no kind"))
    }

    fn key(&self, x: Party) -> Result<String> {
        Ok(key(x, self.kind(x)?))
    }

    /// Seat::join: bnt slot waits in the queue (Kind::Slot); bnt wait --verify and bnt land wait for a reservation
    /// (Kind::Verify). A land whose verify child found no slot still has its seat and waits with it again.
    fn join(&mut self, x: Party) -> Result {
        let k = self.kind(x)?;
        let seat = match (k, self.lands.remove(&x)) {
            (PartyKind::Land, Some(mut s)) => {
                ok(s.reserved())?;
                s
            }
            (_, None) => {
                let kind = match k {
                    PartyKind::Slot => Kind::Slot,
                    PartyKind::Verify | PartyKind::Land => Kind::Verify,
                };
                ok(Seat::join(
                    &self.sandbox.root(),
                    SLOTS,
                    TIMES,
                    &key(x, k),
                    kind,
                ))?
            }
            (_, Some(_)) => bail!("party {x} of kind {k:?} has a land's seat"),
        };
        ensure!(
            self.seats.insert(x, seat).is_none(),
            "party {x} joined twice"
        );
        Ok(())
    }

    /// The model takes a slot only when the queue admits it, so it must succeed: Seat::take in the loop of bnt slot,
    /// or slotq::take in the verify child (src/verify.rs) of a verify or a land.
    fn take(&mut self, x: Party) -> Result {
        let h = match self.kind(x)? {
            PartyKind::Slot => {
                let mut seat = self.seats.remove(&x).context("take without a seat")?;
                ok(seat.take())?
            }
            PartyKind::Verify | PartyKind::Land => self.child_take(x)?,
        };
        let Some(h) = h else {
            bail!("party {x}: no slot was taken where the model took one");
        };
        self.held.insert(x, h);
        Ok(())
    }

    /// slotq::take with the name of the verify, as the verify child does.
    fn child_take(&self, x: Party) -> Result<Option<Held>> {
        ok(slotq::take(
            &self.sandbox.root(),
            SLOTS,
            &TIMES,
            &self.key(x)?,
        ))
    }

    /// Seat::take in the loop of bnt slot when the model's queue does not admit the party or no slot is free: it gets
    /// none (and moves the queue on).
    fn refused(&mut self, x: Party) -> Result {
        let seat = self.seats.get_mut(&x).context("take without a seat")?;
        if ok(seat.take())?.is_some() {
            bail!("party {x}: Seat::take gave a slot where the model refuses one");
        }
        Ok(())
    }

    /// Seat::reserved in the loop of bnt wait --verify or bnt land: no reservation yet.
    fn unreserved(&mut self, x: Party) -> Result {
        let seat = self.seats.get_mut(&x).context("a wait without a seat")?;
        if let Some(ms) = ok(seat.reserved())? {
            bail!(
                "party {x}: Seat::reserved gave a reservation ({ms} ms) where the model has none"
            );
        }
        Ok(())
    }

    /// Seat::reserved gives the reservation, which the model gave.
    fn got_reservation(&mut self, x: Party) -> Result<Seat> {
        let mut seat = self.seats.remove(&x).context("a wait without a seat")?;
        if ok(seat.reserved())?.is_none() {
            bail!("party {x}: Seat::reserved gave no reservation where the model has one");
        }
        Ok(seat)
    }

    /// bnt wait --verify returns with the reservation: its seats go (a reserved seat is not kept; the file stays).
    fn reserved(&mut self, x: Party) -> Result {
        drop(self.got_reservation(x)?);
        Ok(())
    }

    /// bnt land gets its reservation and runs verify at once; it keeps the seat while the verify runs, and the child
    /// takes the slot through the reservation (the step `take`).
    fn land_run(&mut self, x: Party) -> Result {
        let seat = self.got_reservation(x)?;
        self.lands.insert(x, seat);
        Ok(())
    }

    /// bnt verify asks the queue (verify::refuse_if_busy: slotq::may_take); the model says whether it admits it.
    fn verify_start(&mut self, x: Party, admitted: bool) -> Result {
        let may = ok(slotq::may_take(
            &self.sandbox.root(),
            SLOTS,
            &TIMES,
            &self.key(x)?,
        ))?;
        ensure!(
            may == admitted,
            "party {x}: slotq::may_take gave {may} where the model gives {admitted}"
        );
        Ok(())
    }

    /// The verify child finds no slot (slotq::take gives none). A land keeps its seat and waits again (`join`).
    fn child_busy(&mut self, x: Party) -> Result {
        if self.child_take(x)?.is_some() {
            bail!("party {x}: the verify child took a slot where the model refuses one");
        }
        Ok(())
    }

    /// The wait reaches its limit: the Seat is dropped, which keeps the seat unless it is reserved.
    fn wait_limit(&mut self, x: Party) -> Result {
        self.seats.remove(&x).context("wait limit without a seat")?;
        Ok(())
    }

    /// The command ends: the slot's flock goes. A land leaves its seat once its verify ended.
    fn finish(&mut self, x: Party) -> Result {
        self.held.remove(&x).context("finish without a slot")?;
        if let Some(s) = self.lands.remove(&x) {
            s.leave();
        }
        Ok(())
    }

    /// Time runs out for the party's reservation or kept seat: its end in the queue file moves to the past (the
    /// file is rewritten in place, as slotq does, so a flock on it stays). Only this entry ends, as in the model.
    fn expire(&mut self, x: Party) -> Result {
        let dir = self
            .sandbox
            .root()
            .join(names::LOCKS_DIR)
            .join(names::VERIFY_QUEUE_DIR);
        for f in fs::read_dir(&dir)? {
            let p = f?.path();
            let mut e: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p)?)?;
            if e["key"] != self.key(x)? {
                continue;
            }
            let end = ["reserved_until", "keep_until"]
                .into_iter()
                .find(|k| e[k].is_i64())
                .context("expire: the entry has no end")?;
            e[end] = 1.into();
            let mut w = fs::File::options().write(true).open(&p)?;
            w.set_len(0)?;
            std::io::Write::write_all(&mut w, format!("{e}\n").as_bytes())?;
            return Ok(());
        }
        bail!("expire: party {x} has no queue file")
    }
}

/// The run of `quint run --mbt` that gives the traces (the arguments of `#[quint_run]`).
const SPEC: &str = "spec/Slots.qnt";
const MAIN: &str = "SlotsTrace";
const INIT: &str = "traceInit";
const STEP: &str = "traceStep";
const MAX_SAMPLES: usize = 60;
const MAX_STEPS: usize = 30;
const SEED: &str = "0x5107";

/// What `#[quint_run]` expands to, except the panic: quint-connect's error says only "Quint returned non-zero code."
/// when printed with `{}`, and it drops quint's stdout. On a failure the panic prints the whole error chain (quint's
/// stderr) and the result of the same `quint run` again (exit code, stdout and stderr), so the reason of a failure in
/// CI is in its log.
#[test]
fn slots_traces_match_slotq() {
    let config = runner::Config {
        test_name: "slots_traces_match_slotq".to_string(),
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
        .arg(out.dir.join("run_{seq}.itf.json"))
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
