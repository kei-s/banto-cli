//! `bnt land` (lead): runs the lead's fixed steps in one command, before and after the merge approval
//! (docs/decisions/20261202-lead-land.md, docs/decisions/20261204-land-after-approval.md). When the merge needs no
//! approval ([`mergeask::look`]), it goes on from the integration verify and the PR to the merge in the same run.
//!
//! - Each round reads the ledger again and picks the step from the lead's Next ([`guide::lead_next_of`], the typed
//!   [`Act`]). It keeps no task state of its own
//! - Reports: it acts on them and leaves them unread until it prints them at its end (spec/Mail.qnt LandAct, LandEnd).
//!   It reads its Next with the reports passed ([`guide::Reports::Pass`])
//! - verify runs as a child `bnt verify` that returns at once; the verify child goes on, and land watches its end and
//!   the messages each poll. sync gets no wait for its VERIFY ([`sync::sync_in`]). A message that is not a report
//!   returns land while the verify goes on (the next land picks it up)
//! - A step refused for lack of a VERIFY slot: land takes a seat in the queue and runs the step again as soon as it
//!   has the reservation; it does not hand it back (spec/Slots.qnt LandRun, ReservedRuns)
//! - merge, cleanup, sync, pr create, automerge enable and merge --to-base are the same functions as the commands (the
//!   gates are theirs: the approval and the approved head are checked there, never here)
//! - After the approval, or without one that is needed, it waits for the PR as `bnt wait --pr --message` does
//!   ([`wait::wait`] with a [`wait::PrWatch`]): GitHub's change picks the step ([`crate::ext::gh::PrView::change_in`]):
//!   merged and behind (sync) and mergeable on the serial path (automerge enable) go on; conflict, failed required
//!   checks, closed, auto-merge off and new reviews or comments stop. With auto-merge on it reads the PR once and does
//!   not wait: nothing changed stops with `hold` (the lead hands the wait over with `bnt finish hold`, which closes the
//!   lead's terminal and frees its slot)
//! - A merge step that a reader of the JSON version holds ([`Reason::Readers`]) stops with `readers`; land does not poll
//!   the reader
//! - It stops with `Stopped: <why>` (exit 17) where the lead must decide, and with `Not yet: ` (exit 16) at its limit

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::askall::Asks;
use crate::config::Config;
use crate::context::{Ctx, Role, RoleKind};
use crate::ctx::{Args, no_args, open_ctx};
use crate::env::Env;
use crate::error::{Code, Fail, Reason, Res};
use crate::flow::{self, PrChange};
use crate::guide::{self, Act, Next, Reports, Step};
use crate::ledger::Ledger;
use crate::mergeask;
use crate::message::{self, MessageKind};
use crate::names::{self, BIN, NEXT_MARK, NOT_YET_MARK, RAN_MARK, STOPPED_MARK, land_why};
use crate::records;
use crate::slotq;
use crate::sync;
use crate::verify;
use crate::wait::{self, Came};
use crate::workercmd::{SENDING_NOW, emit_lead_messages, emit_reason};
use crate::workers::{self, INTEGRATION};

/// Where land stopped (exit 17).
struct Stop {
    why: &'static str,
    /// the line after `Stopped: <why>`
    msg: String,
    /// the grounds after it
    lines: Vec<String>,
    /// the next step in place of the Next of next (the fix of a merge or sync conflict, …)
    next: Option<String>,
    /// what option 1 says after the Next
    then: Then,
}

/// What the lead does after the Next of a stop (option 1).
enum Then {
    /// run land again in the background
    Again,
    /// nothing more: the Next itself runs land again in the form it needs
    Next,
    /// the hand-over to `bnt finish hold` (land again would stop the same way)
    Hold,
}

impl Stop {
    fn new(why: &'static str, msg: impl Into<String>) -> Stop {
        Stop {
            why,
            msg: msg.into(),
            lines: Vec::new(),
            next: None,
            then: Then::Again,
        }
    }
}

/// How one land ends.
enum End {
    /// everything before an approval that is needed ran: the draft of the final
    Draft(Vec<String>),
    /// the lead must decide
    Stop(Stop),
    /// the limit (`Not yet: `; what is left)
    NotYet(String),
    /// in the base: the Next of next (install, installed, base-merged)
    Merged,
    /// a delivery shared the wait lock as land began or waited (it may push the messages, or find it should not): it
    /// returns at once and leaves them unread in the inbox or to the push, as bnt wait does ([`Came::Sending`])
    Sending,
}

/// One run of land.
struct Land<'a> {
    env: &'a Env,
    ctx: Ctx,
    job: String,
    root: PathBuf,
    deadline: Instant,
    /// the background form (`--timeout` at or above [`wait::BG_TIMEOUT_S`]): waits for the reviewer's report itself
    long: bool,
    /// the limit is the cache limit ([`wait::CACHE_KEEP_S`]): a `Not yet: ` says so ([`wait::cache_return`])
    keep: bool,
    poll: Duration,
    /// the PR title and body file (`--title` and `--file` go together), written by the lead to the target repository's
    /// rules; without them land stops before the PR ([`land_why::PR_TEXT`])
    pr: Option<(String, PathBuf)>,
    log: PathBuf,
    /// the `Ran: ` lines
    ran: Vec<String>,
    /// the syncs of this run ([`crate::limits::LAND_SYNC_MAX`])
    syncs: u32,
}

pub(super) fn cmd_land(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!(
        "{BIN} {} [--title '<title>'] [--file <body.md>] [--timeout <seconds>] (lead. In the background: --timeout {} once with Bash run_in_background)",
        names::LAND_CMD,
        wait::BG_TIMEOUT_S
    );
    let a = Args::parse(rest, &["title", "file", "timeout"], &[], &usage)?;
    no_args(&a.pos, &usage)?;
    let given = match a.val("timeout") {
        Some(t) => Some(
            t.parse::<f64>()
                .ok()
                .filter(|n| *n > 0.0 && *n <= wait::LONG_MAX_S)
                .ok_or_else(|| Fail::usage("--timeout takes positive seconds", usage.clone()))?,
        ),
        None => None,
    };
    let long = wait::is_bg(given);
    let pr = match (a.val("title"), a.val("file")) {
        (Some(t), Some(f)) => Some((
            t.to_string(),
            std::path::absolute(PathBuf::from(f)).map_err(|e| {
                Fail::usage(
                    format!("cannot make the body file path absolute: {f} ({e})"),
                    "pass an absolute path to --file",
                )
            })?,
        )),
        (None, None) => None,
        (Some(_), None) | (None, Some(_)) => {
            return Err(Fail::usage("--title and --file go together", usage));
        }
    };
    let (mut l, ctx) = open_ctx(env)?;
    ctx.require_role(&[RoleKind::Lead], &format!("{BIN} {}", names::LAND_CMD))?;
    let job = ctx.job_name()?.to_string();
    // the same limit as the lead's bnt wait without --worker (wait::limit): the background form returns at the cache
    // limit while the job is in use (keep)
    let keep = long && l.read(|tx| wait::lead_keeps_cache(tx, &job))?;
    let secs = wait::limit(&Role::Lead, false, given, keep);
    let root = l.root.clone();
    // held while it runs, as the lead's wait holds it: delivery does not hc send, land returns on the message. As bnt
    // wait: another wait holds it (that wait returns with the messages), or a delivery shares it (land returns at once)
    let (_hold, sending) = match wait::begin_wait(&root, &job, &Role::Lead.addr())? {
        wait::Begin::Held(w) => (Some(w), false),
        wait::Begin::Other => (None, false),
        wait::Begin::Sending => (None, true),
    };
    let mut land = Land {
        env,
        log: workers::reports_dir(&root, &job).join(names::LAND_LOG),
        ctx,
        job,
        root,
        deadline: Instant::now() + Duration::from_secs_f64(secs),
        long,
        keep,
        poll: Duration::from_millis(
            env.banto("WAIT_POLL_MS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(wait::POLL_MS),
        ),
        pr,
        ran: Vec::new(),
        syncs: 0,
    };
    land.log_line(&format!("# {BIN} {} {}", names::LAND_CMD, rest.join(" ")));
    let end = if sending {
        Ok(End::Sending)
    } else {
        land.run(&mut l)
    };
    land.finish(&mut l, end)
}

/// The argument of `bnt verify` for a task (the integration is `--integration`).
fn verify_arg(task: &str) -> String {
    if task == INTEGRATION {
        "--integration".into()
    } else {
        task.into()
    }
}

/// The last verify of a task against the one before a step ([`Land::run_since`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NewRun {
    /// no new run (it did not start, or it passed at the same HEAD before)
    None,
    /// a new run that is running
    Running,
    /// a new run that did not run for lack of a VERIFY slot
    Busy,
    /// a new run that ended
    Ended,
}

impl Land<'_> {
    /// The rounds.
    fn run(&mut self, l: &mut Ledger) -> Res<End> {
        // the step run in the round before (the same step again means it did not move; land does not go round)
        let mut did: Option<Act> = None;
        // what the wait before returned with (the same again at once means nothing moved)
        let mut came: Option<Came> = None;
        loop {
            let n = self.next(l)?;
            match n.phase.as_str() {
                "message" => {
                    return Ok(End::Stop(Stop::new(
                        land_why::MESSAGE,
                        "a message to the lead arrived (the body is below)",
                    )));
                }
                "blocked" => {
                    return Ok(End::Stop(Stop::new(
                        land_why::BLOCKED,
                        "a worker or reviewer waits for a permission",
                    )));
                }
                names::LIMITED_PHASE => {
                    return Ok(End::Stop(Stop::new(
                        land_why::LIMITED,
                        "a worker or reviewer stopped on a usage limit",
                    )));
                }
                _ => {}
            }
            if n.act != Act::WaitWorkers && did.as_ref() == Some(&n.act) {
                return Ok(End::Stop(Stop::new(
                    land_why::PHASE,
                    format!("the step did not change after land ran it ({})", n.next),
                )));
            }
            match n.act {
                Act::Lead => {
                    return Ok(End::Stop(Stop::new(
                        land_why::PHASE,
                        format!(
                            "phase {} is a step only the lead takes (land runs the fixed steps)",
                            n.phase
                        ),
                    )));
                }
                Act::WaitWorkers => {
                    did = None;
                    match self.wait_workers(l)? {
                        None => {
                            return Ok(End::NotYet("the workers are working; nothing came".into()));
                        }
                        Some(Came::Sending) => return Ok(End::Sending),
                        // the wait returns once for this stop (it records it told), and the Next has no step for a
                        // reviewer: land stops here with the wait's notice, or the lead would never see it
                        Some(Came::Stopped(wait::Party::Reviewer(task), term, p)) => {
                            let who = wait::Party::Reviewer(task.clone());
                            let n = wait::stopped_notice(
                                &who,
                                &term,
                                p,
                                wait::worker_idle_after(self.env),
                            );
                            let mut s = Stop::new(
                                land_why::WORKER_STOPPED,
                                format!("the reviewer of {task} stopped without a report"),
                            );
                            s.lines = vec![n.came];
                            s.next = Some(n.hand);
                            return Ok(End::Stop(s));
                        }
                        Some(Came::Message(u))
                            if u.iter().any(|(_, k, ..)| *k != MessageKind::Report) =>
                        {
                            return Ok(End::Stop(Stop::new(
                                land_why::MESSAGE,
                                "a message to the lead arrived (the body is below)",
                            )));
                        }
                        Some(c) if came.as_ref() == Some(&c) => {
                            return Ok(End::Stop(Stop::new(
                                land_why::PHASE,
                                format!("the wait returned twice for the same thing ({c:?})"),
                            )));
                        }
                        Some(c) => {
                            self.log_line(&format!("wait returned: {c:?}"));
                            came = Some(c);
                        }
                    }
                }
                Act::Integrate { local } => {
                    came = None;
                    if let Some(end) = self.integrate(l, local)? {
                        return Ok(end);
                    }
                    did = Some(Act::Integrate { local });
                }
                Act::Enable => {
                    came = None;
                    if let Some(end) = self.enable(l)? {
                        return Ok(end);
                    }
                    did = Some(Act::Enable);
                }
                Act::ToBase => {
                    came = None;
                    let o = match flow::merge_to_base(l, self.env, &self.ctx) {
                        Ok(o) => o,
                        Err(f) => return held_by_readers(f),
                    };
                    let what = match (&o.merge, o.already) {
                        (Some(m), false) => format!("merge commit {}", flow::short(m)),
                        _ => format!("already in {}", o.base),
                    };
                    self.ran(&format!("{BIN} merge --to-base ({what})"));
                    did = Some(Act::ToBase);
                }
                Act::PrWait(change) => {
                    let wait = match &change {
                        None | Some(PrChange::Merged) | Some(PrChange::Feedback(..)) => true,
                        Some(c) => {
                            came = None;
                            if let Some(end) = self.pr_change(l, c)? {
                                return Ok(end);
                            }
                            did = Some(Act::PrWait(change.clone()));
                            false
                        }
                    };
                    if wait {
                        did = None;
                        let job = self.job.clone();
                        let watch = l.read(|tx| flow::watch_of(tx, &job))?;
                        match self.wait_pr(l, &watch)? {
                            None => return Ok(pr_quiet(&watch)),
                            Some(Came::Sending) => return Ok(End::Sending),
                            Some(Came::Pr(PrChange::Feedback(n, counts))) => {
                                let mut s = Stop::new(
                                    land_why::PR_FEEDBACK,
                                    format!("a new review or comment on PR #{n}"),
                                );
                                s.lines = vec![
                                    counts
                                        .iter()
                                        .map(|(k, c)| format!("{k} {c}"))
                                        .collect::<Vec<_>>()
                                        .join(", "),
                                ];
                                return Ok(End::Stop(s));
                            }
                            Some(Came::Message(u))
                                if u.iter().any(|(_, k, ..)| *k != MessageKind::Report) =>
                            {
                                return Ok(End::Stop(Stop::new(
                                    land_why::MESSAGE,
                                    "a message to the lead arrived (the body is below)",
                                )));
                            }
                            Some(c) if came.as_ref() == Some(&c) => {
                                return Ok(End::Stop(Stop::new(
                                    land_why::PHASE,
                                    format!("the wait returned twice for the same thing ({c:?})"),
                                )));
                            }
                            Some(c) => {
                                self.log_line(&format!("wait --pr returned: {c:?}"));
                                came = Some(c);
                            }
                        }
                    }
                }
                Act::Merged => return Ok(End::Merged),
                Act::Task(step, task) => {
                    came = None;
                    if let Some(end) = self.task_step(l, &step, &task)? {
                        return Ok(end);
                    }
                    did = Some(Act::Task(step, task));
                }
            }
        }
    }

    /// The step of a task. None when it moved on (the next round picks the next step).
    fn task_step(&mut self, l: &mut Ledger, step: &Step, task: &str) -> Res<Option<End>> {
        let stop = |why, msg: String| Ok(Some(End::Stop(Stop::new(why, msg))));
        match step {
            Step::Verify => self.verify(l, task),
            Step::Verifying => {
                if let Some(end) = self.watch(l, task)? {
                    return Ok(Some(end));
                }
                let what = self.result(l, task)?;
                self.ran(&format!("{BIN} wait --verify {task} ({what})"));
                Ok(None)
            }
            Step::Merge => self.merge(l, task),
            Step::Reviewer => {
                let rc = self.child(&["reviewer", task], &[])?;
                if rc != 0 {
                    return Err(self.child_fail(&format!("{BIN} reviewer {task}"), rc));
                }
                self.ran(&format!("{BIN} reviewer {task} (launched)"));
                if self.long {
                    return Ok(None);
                }
                stop(
                    land_why::REVIEWER_LAUNCHED,
                    format!("launched the reviewer of {task}; its report comes later"),
                )
            }
            Step::Rework(why) if *why == guide::WHY_REVIEWER_REWORK => stop(
                land_why::REVIEWER_FIX,
                format!("the reviewer asks for fixes on {task}"),
            ),
            Step::Rework(_) => {
                let mut s = Stop::new(land_why::REWORK, format!("verify of {task} failed"));
                s.lines = self.verify_lines(l, task)?;
                Ok(Some(End::Stop(s)))
            }
            Step::Ask(why) => {
                let mut s = Stop::new(
                    land_why::REWORK_MAX,
                    format!("{task}: {why}, and rework reached {}", guide::REWORK_MAX),
                );
                s.lines = self.verify_lines(l, task)?;
                Ok(Some(End::Stop(s)))
            }
            Step::Answer(st) => stop(
                land_why::WORKER_ASKS,
                format!("the worker of {task} asks (STATUS: {st})"),
            ),
            Step::StatusUnknown => stop(
                land_why::WORKER_ASKS,
                format!("the report of {task} has no STATUS line"),
            ),
            Step::WorkerStopped(_) => stop(
                land_why::WORKER_STOPPED,
                format!("the worker of {task} stopped without a report"),
            ),
            Step::ReviewerUnread(id) => stop(
                land_why::REVIEWER_UNREAD,
                format!("the reviewer report {id} of {task} has no VERDICT line"),
            ),
            Step::Worker => {
                let job = self.job.clone();
                let gated = l.read(|tx| crate::loadgate::pending_refusals(tx, Some(&job)))?;
                if gated
                    .iter()
                    .any(|w| w.cmd == crate::loadgate::CMD_WORKER && w.task == task)
                {
                    let mut s = Stop::new(
                        land_why::GATE_WAIT,
                        format!("{BIN} worker {task} was refused at the gate (load or free space)"),
                    );
                    s.lines.push(format!(
                        "When the gate opens and your turn comes, a background wait runs {BIN} worker {task} again; if it starts, the wait keeps waiting and its next return begins with the Ran: line"
                    ));
                    s.next = Some(wait::bg_step(""));
                    return Ok(Some(End::Stop(s)));
                }
                stop(
                    land_why::LATER_WAVE,
                    format!("{task} has no worker yet (land does not launch workers)"),
                )
            }
            Step::Merged
            | Step::Removed
            | Step::Checked(_)
            | Step::Later(_)
            | Step::Wait(_)
            | Step::Unread => stop(
                land_why::PHASE,
                format!("nothing for land to run for {task}"),
            ),
        }
    }

    /// `bnt verify <task>` as a child that returns at once, then its end. Run again with the reservation when it was
    /// refused for lack of a VERIFY slot. None when it ended (pass or fail; the next round reads which).
    fn verify(&mut self, l: &mut Ledger, task: &str) -> Res<Option<End>> {
        let arg = verify_arg(task);
        let mut seat: Option<slotq::Seat> = None;
        loop {
            let before = self.last_run_id(l, task)?;
            let rc = self.child(
                &["verify", &arg],
                &[(names::env_var("VERIFY_RETURN_MS"), "0".to_string())],
            )?;
            let new = self.run_since(l, task, before)?;
            if new == NewRun::Busy {
                match self.reserve(l, task, seat.take())? {
                    Ok(s) => {
                        seat = Some(s);
                        continue;
                    }
                    Err(end) => return Ok(Some(end)),
                }
            }
            let running = verify::is_running(&self.root, &self.job, task)?;
            if new == NewRun::None && rc != 0 && !running {
                return Err(self.child_fail(&format!("{BIN} verify {arg}"), rc));
            }
            // the seat stays until the verify ended: the child takes the slot through the reservation
            if let Some(end) = self.watch(l, task)? {
                return Ok(Some(end));
            }
            if let Some(s) = seat {
                s.leave();
            }
            let what = match new {
                NewRun::None => "passed; already passed at the same HEAD".to_string(),
                NewRun::Running | NewRun::Busy | NewRun::Ended => self.result(l, task)?,
            };
            self.ran(&format!("{BIN} verify {arg} ({what})"));
            return Ok(None);
        }
    }

    /// The run of the last verify of `task`.
    fn last_run_id(&self, l: &mut Ledger, task: &str) -> Res<Option<i64>> {
        let job = &self.job;
        Ok(l.read(|tx| verify::last_run(tx, job, task))?.map(|x| x.run))
    }

    /// The last verify of `task` against the run `before` it.
    fn run_since(&self, l: &mut Ledger, task: &str, before: Option<i64>) -> Res<NewRun> {
        let job = &self.job;
        Ok(
            match l
                .read(|tx| verify::last_run(tx, job, task))?
                .filter(|x| Some(x.run) != before)
            {
                None => NewRun::None,
                Some(x) => match x.done {
                    None => NewRun::Running,
                    Some(d) if d.busy => NewRun::Busy,
                    Some(_) => NewRun::Ended,
                },
            },
        )
    }

    /// The result line of the last verify of `task`.
    fn result(&self, l: &mut Ledger, task: &str) -> Res<String> {
        let job = &self.job;
        let d = l
            .read(|tx| verify::last_run(tx, job, task))?
            .and_then(|x| x.done)
            .unwrap_or_else(verify::Done::lost);
        Ok(verify::result_line(task, &d))
    }

    /// Takes a seat in the VERIFY slot queue (or keeps `seat`) and waits for its reservation. Err(End) when a message
    /// came or the limit ran out first.
    fn reserve(
        &mut self,
        l: &mut Ledger,
        task: &str,
        seat: Option<slotq::Seat>,
    ) -> Res<Result<slotq::Seat, End>> {
        let mut seat = match seat {
            Some(s) => s,
            None => slotq::Seat::join(
                &self.root,
                crate::slot::slots_of(self.env),
                slotq::Times::of(self.env),
                &slotq::verify_key(&self.job, task),
                slotq::Kind::Verify,
            )?,
        };
        loop {
            if seat.reserved()?.is_some() {
                return Ok(Ok(seat));
            }
            if let Some(end) = self.pause(l, &format!("a VERIFY slot for {}", verify_arg(task)))? {
                return Ok(Err(end));
            }
        }
    }

    /// Waits while the verify of `task` runs. Some(End) when a message came or the limit ran out first (the verify goes
    /// on; the next land picks it up).
    fn watch(&mut self, l: &mut Ledger, task: &str) -> Res<Option<End>> {
        while verify::is_running(&self.root, &self.job, task)? {
            let what = format!("verify {} is still running", verify_arg(task));
            if let Some(end) = self.pause(l, &what)? {
                return Ok(Some(end));
            }
        }
        Ok(None)
    }

    /// One poll of a wait: Some(End) when a message that is not a report is unread or the limit ran out; else it sleeps
    /// one interval.
    fn pause(&mut self, l: &mut Ledger, what: &str) -> Res<Option<End>> {
        let job = &self.job;
        let lead = Role::Lead.addr();
        let u = l.read(|tx| wait::unread(tx, &lead, Some(job)))?;
        if u.iter().any(|(_, k, ..)| *k != MessageKind::Report) {
            let mut s = Stop::new(
                land_why::MESSAGE,
                "a message to the lead arrived (the body is below)",
            );
            s.lines.push(format!(
                "Left running: {what} (the next {BIN} {} picks it up)",
                names::LAND_CMD
            ));
            return Ok(Some(End::Stop(s)));
        }
        let left = self.left();
        if left.is_zero() {
            return Ok(Some(End::NotYet(what.to_string())));
        }
        std::thread::sleep(self.poll.min(left));
        Ok(None)
    }

    /// `bnt merge <task>`, then `bnt cleanup <task>`.
    fn merge(&mut self, l: &mut Ledger, task: &str) -> Res<Option<End>> {
        let (m, ..) = match flow::merge(l, &self.ctx, task) {
            Ok(o) => o,
            Err(f) if f.reason == Some(Reason::MergeConflict) => {
                let mut s = Stop::new(land_why::MERGE_CONFLICT, f.msg);
                s.next = Some(f.fix);
                return Ok(Some(End::Stop(s)));
            }
            Err(f) => return Err(f),
        };
        let what = match m {
            flow::Merged::New(h) => format!("merged at {}", flow::short(&h)),
            flow::Merged::Already => "already merged".to_string(),
            flow::Merged::NoGit { .. } => "recorded; no integration".to_string(),
        };
        self.ran(&format!("{BIN} merge {task} ({what})"));
        let pick = flow::Pick::Tasks(vec![task.to_string()]);
        match flow::cleanup(l, self.env, &self.ctx, &pick) {
            Ok(done) => {
                for x in done.iter().flat_map(|c| &c.lines) {
                    self.log_line(x);
                }
                self.ran(&format!("{BIN} cleanup {task}"));
            }
            // cleaning up is not a gate of the merge: say so and go on
            Err(f) => self.ran(&format!(
                "{BIN} cleanup {task} (Warning: not done: {}. Later: {BIN} cleanup --merged)",
                f.msg
            )),
        }
        Ok(None)
    }

    /// `bnt automerge enable` (its gates: the merge approval, the approved head and the checks right before a merge).
    /// Some(End) when a reader of the JSON version holds it.
    fn enable(&mut self, l: &mut Ledger) -> Res<Option<End>> {
        let o = match flow::automerge_enable(l, self.env, &self.ctx, None) {
            Ok(o) => o,
            Err(f) => return held_by_readers(f).map(Some),
        };
        self.log_line(&o.line);
        let what = match (&o.way, o.merged) {
            (flow::Way::Auto, _) => format!(
                "auto-merge on: PR {} at {}, {}",
                o.number,
                flow::short(&o.head),
                o.method
            ),
            (flow::Way::Serial, true) => format!(
                "merged serially: PR {} at {}, {}",
                o.number,
                flow::short(&o.head),
                o.method
            ),
            (flow::Way::Serial, false) => format!(
                "queued for the serial merge: PR {} at {}; GitHub shows: {}",
                o.number,
                flow::short(&o.head),
                o.waiting
            ),
        };
        self.ran(&format!("{BIN} automerge enable ({what})"));
        Ok(None)
    }

    /// A change of the PR that is not a wait: behind runs sync, mergeable on the serial path runs automerge enable (None:
    /// the next round reads the PR again); the others are the lead's to decide.
    fn pr_change(&mut self, l: &mut Ledger, c: &PrChange) -> Res<Option<End>> {
        let stop = |why, msg: &str| Ok(Some(End::Stop(Stop::new(why, msg))));
        match c {
            PrChange::Behind => self.sync(l),
            PrChange::Ready => self.enable(l),
            PrChange::Dirty => stop(
                land_why::PR_CONFLICT,
                "the PR conflicts with the base (DIRTY)",
            ),
            PrChange::ChecksFailed(names) => {
                let mut s = Stop::new(land_why::CHECKS_FAILED, "required checks of the PR failed");
                s.lines = names.clone();
                Ok(Some(End::Stop(s)))
            }
            PrChange::Closed => stop(land_why::PR_CLOSED, "the PR was closed without merging"),
            PrChange::AutoOff => stop(land_why::AUTO_OFF, "auto-merge of the PR was turned off"),
            // the caller waits on these (the wait tells a review or comment once and records it told)
            PrChange::Merged | PrChange::Feedback(..) => Ok(None),
        }
    }

    /// Waits as `bnt wait --pr --message` does (the reports passed): a change of the PR or a message. With auto-merge on
    /// (GitHub merges by itself) it reads the PR and the messages once and does not wait: the lead hands the wait over to
    /// `bnt finish hold` and frees its slot; on the serial path (bnt merges) it waits up to the limit.
    fn wait_pr(&mut self, l: &mut Ledger, watch: &flow::Watch) -> Res<Option<Came>> {
        let job = self.job.clone();
        let lead = Role::Lead.addr();
        let pass: Vec<i64> = l
            .read(|tx| wait::unread(tx, &lead, Some(&job)))?
            .into_iter()
            .filter(|(_, k, ..)| *k == MessageKind::Report)
            .map(|(id, ..)| id)
            .collect();
        let want = wait::Want {
            message: true,
            pr: Some(crate::workercmd::pr_watch(l, self.env, &job)?),
            pass,
            ..wait::Want::default()
        };
        let hc_path = crate::hc::check(l, self.env).ok().map(|i| i.path);
        wait::wait(
            l,
            hc_path.as_deref(),
            &lead,
            Some(&job),
            &want,
            match watch {
                flow::Watch::Auto => Duration::ZERO,
                flow::Watch::Serial | flow::Watch::Off => self.left(),
            },
            self.poll,
            None,
            None,
            None,
            None,
            wait::ReadDoors::default(),
            wait::worker_idle_after(self.env),
        )
    }

    /// Everything merged: the integration verify, then (with a remote) sync and the PR, then the draft when the merge or
    /// the PR needs an approval. None when neither does (the next round picks the merge).
    fn integrate(&mut self, l: &mut Ledger, local: bool) -> Res<Option<End>> {
        if let Some(end) = self.verify(l, INTEGRATION)? {
            return Ok(Some(end));
        }
        let job = self.job.clone();
        let last = l.read(|tx| verify::last_run(tx, &job, INTEGRATION))?;
        if !last
            .as_ref()
            .and_then(|x| x.done.as_ref())
            .is_some_and(verify::Done::passed)
        {
            return self
                .integration_failed(l, "the integration verify failed")
                .map(Some);
        }
        // no remote: no sync or PR (bnt merge --to-base is next)
        if local {
            return self.draft_if_asked(l, false);
        }
        if let Some(end) = self.sync(l)? {
            return Ok(Some(end));
        }
        let r = l.read(|tx| records::must_job_full(tx, &job))?;
        let cfg = Config::load(self.env);
        let ask_pr = l.read(|tx| {
            Ok(Asks::read(tx, &cfg, Some(&job))?.has(flow::ASK_PR)
                && crate::approval::approval(tx, &job, "pr")?.is_none())
        })?;
        if r.pr_url.is_none() && ask_pr {
            return self.draft_if_asked(l, true);
        }
        if r.pr_url.is_none() {
            let Some((title, file)) = self.pr.clone() else {
                let run =
                    l.read(|tx| guide::land_run(tx, &job, &Act::Integrate { local: false }))?;
                return Ok(Some(End::Stop(pr_text(run))));
            };
            let o = flow::pr_create(l, self.env, &self.ctx, &title, &file)?;
            let what = if o.created { "created" } else { "exists" };
            self.ran(&format!("{BIN} pr create ({what}: {})", o.url));
        }
        self.draft_if_asked(l, false)
    }

    /// The end with the draft of the final when the PR (`ask_pr`) or the merge needs an approval, else None.
    fn draft_if_asked(&mut self, l: &mut Ledger, ask_pr: bool) -> Res<Option<End>> {
        let job = self.job.clone();
        let r = l.read(|tx| records::must_job_full(tx, &job))?;
        let ask = mergeask::look(l, self.env, &Config::load(self.env), &r)?;
        if !ask_pr && !ask.needed() {
            return Ok(None);
        }
        Ok(Some(End::Draft(self.draft(l, &r, &ask)?)))
    }

    /// The stop of a failed integration verify (also the VERIFY of sync).
    fn integration_failed(&self, l: &mut Ledger, msg: &str) -> Res<End> {
        let mut s = Stop::new(land_why::INTEGRATION_FAILED, msg);
        s.lines = self.verify_lines(l, INTEGRATION)?;
        s.next = Some(format!(
            "fix it in a worker task (cat rework.md | {BIN} post rework <task>), then {} again",
            wait::bg_form(names::LAND_CMD)
        ));
        Ok(End::Stop(s))
    }

    /// `bnt sync` with no wait for its VERIFY: land watches the VERIFY child and the messages, then runs sync again (it
    /// pushes or finds it caught up). None when it ended.
    fn sync(&mut self, l: &mut Ledger) -> Res<Option<End>> {
        let mut seat: Option<slotq::Seat> = None;
        loop {
            if self.syncs >= crate::limits::LAND_SYNC_MAX {
                return Ok(Some(End::Stop(Stop::new(
                    land_why::SYNC_MAX,
                    format!(
                        "ran {BIN} sync {} times in this land and the base keeps moving",
                        crate::limits::LAND_SYNC_MAX
                    ),
                ))));
            }
            let before = self.last_run_id(l, INTEGRATION)?;
            let was_running = verify::is_running(&self.root, &self.job, INTEGRATION)?;
            let f = match sync::sync_in(l, self.env, &self.ctx, Duration::ZERO) {
                Ok(o) => {
                    if let Some(s) = seat {
                        s.leave();
                    }
                    let what = sync_line(&o);
                    self.ran(&format!("{BIN} sync ({what})"));
                    return Ok(None);
                }
                Err(f) if f.reason == Some(Reason::SyncConflict) => {
                    let mut s = Stop::new(land_why::SYNC_CONFLICT, f.msg);
                    s.next = Some(f.fix);
                    return Ok(Some(End::Stop(s)));
                }
                Err(f) if f.reason == Some(Reason::Readers) => {
                    return held_by_readers(f).map(Some);
                }
                Err(f) => f,
            };
            self.log_line(&format!("sync: {} ({})", f.msg, f.fix));
            let new = self.run_since(l, INTEGRATION, before)?;
            if new == NewRun::Busy {
                match self.reserve(l, INTEGRATION, seat.take())? {
                    Ok(s) => {
                        seat = Some(s);
                        continue;
                    }
                    Err(end) => return Ok(Some(end)),
                }
            }
            if new == NewRun::None && !was_running {
                return Err(f);
            }
            self.syncs += 1;
            if let Some(end) = self.watch(l, INTEGRATION)? {
                return Ok(Some(end));
            }
            if let Some(s) = seat.take() {
                s.leave();
            }
            if new != NewRun::None {
                let job = self.job.clone();
                let d = l
                    .read(|tx| verify::last_run(tx, &job, INTEGRATION))?
                    .and_then(|x| x.done);
                if !d.as_ref().is_some_and(verify::Done::passed) {
                    return Ok(Some(self.integration_failed(
                        l,
                        "the VERIFY of sync failed (nothing was pushed)",
                    )?));
                }
            }
        }
    }

    /// The draft of the final (land does not post it; the lead writes the decisions). `ask`: whether the merge needs the
    /// approval; when it does not, the draft asks for the PR.
    fn draft(
        &mut self,
        l: &mut Ledger,
        r: &records::JobFull,
        ask: &mergeask::MergeAsk,
    ) -> Res<Vec<String>> {
        let job = self.job.clone();
        let mut out = vec![format!("Final draft (job {job}):")];
        out.push(match &r.pr_url {
            Some(url) => format!("PR: {url}"),
            None if flow::has_remote(Path::new(r.repo.as_deref().unwrap_or(".")))
                .unwrap_or(true) =>
            {
                format!(
                    "PR: none yet ({} is in always-ask: ask for it in the final with --approve pr)",
                    flow::ASK_PR
                )
            }
            None => {
                format!("PR: none (no remote: after the merge approval, {BIN} merge --to-base)")
            }
        });
        if let Some(d) = l
            .read(|tx| verify::last_run(tx, &job, INTEGRATION))?
            .and_then(|x| x.done)
        {
            out.push(format!(
                "Integration verify: {} at {} (log {})",
                verify::result_line(INTEGRATION, &d),
                d.head.as_deref().map(flow::short).unwrap_or("-"),
                verify::log_path(&self.root, &job, INTEGRATION).display()
            ));
        }
        let readers = crate::readers::final_lines(&crate::readers::check_job(
            self.env,
            &Config::load(self.env),
            r,
        ));
        out.push("Tasks:".into());
        let tasks = l.read(|tx| records::list_tasks(tx, &job))?;
        for t in &tasks {
            let state = match (t.merged_at, t.removed_at) {
                (Some(_), _) => "merged",
                (None, Some(_)) => "discarded",
                (None, None) => "open",
            };
            let marks = l
                .read(|tx| verify::last_marks(tx, &job, &t.task))?
                .map(|m| format!(". {}", m.join(". ")))
                .unwrap_or_default();
            out.push(format!(
                "- {}: {state} (rework {}){marks}",
                t.task, t.rework
            ));
        }
        let (title, approval) = if ask.needed() {
            ("<the merge>", "merge")
        } else {
            ("<the PR>", "pr")
        };
        let exceptions = ask.final_lines();
        let decide = if exceptions.is_empty() {
            "- Decide:".to_string()
        } else {
            format!("- Decide: <the merge, which hits: {}>", ask.names())
        };
        out.push(
            "Draft of the final (write the decisions in the user language; keep the headings):"
                .into(),
        );
        out.extend([
            format!("{} 1: {title}", crate::decisions::DECISION_HEAD),
            decide,
            "- Options:".into(),
            "- Recommend:".into(),
            "- Why:".into(),
            "- If not chosen:".into(),
            format!("- Approval: {approval}"),
            names::WORK_HEAD.into(),
        ]);
        let merged: Vec<&records::TaskRow> =
            tasks.iter().filter(|t| t.merged_at.is_some()).collect();
        for t in &merged {
            out.push(match guide::brief_goal(&self.root, &job, &t.task) {
                Some(goal) => format!("- {}: {goal}", t.task),
                None => format!("- {}", t.task),
            });
        }
        out.push(names::CHECKS_HEAD.into());
        for task in merged
            .iter()
            .map(|t| t.task.as_str())
            .chain(std::iter::once(INTEGRATION))
        {
            if let Some(line) = l.read(|tx| check_item(tx, &job, task))? {
                out.push(line);
            }
        }
        if let Some((head, items)) = readers.split_first() {
            out.push(format!("- {head}"));
            out.extend(items.iter().map(|x| format!("  {x}")));
        }
        if let Some((head, items)) = exceptions.split_first() {
            out.push(format!("- {head}"));
            out.extend(items.iter().map(|x| format!("  {x}")));
        }
        out.push(crate::decisions::HISTORY_HEAD.into());
        if let Some(id) = l.read(|tx| last_answer_to_lead(tx, &job))? {
            out.push(format!("- <what you changed after answer {id}>"));
        }
        out.extend(self.ran.iter().cloned());
        out.push(format!(
            "{NEXT_MARK}write the decisions (the reports are below), then cat final.md | {BIN} post final"
        ));
        Ok(out)
    }

    /// Waits as the lead's bnt wait with no name does, but passes the unread reports (it returns on a new one).
    fn wait_workers(&mut self, l: &mut Ledger) -> Res<Option<Came>> {
        let job = self.job.clone();
        let lead = Role::Lead.addr();
        let pass: Vec<i64> = l
            .read(|tx| wait::unread(tx, &lead, Some(&job)))?
            .into_iter()
            .filter(|(_, k, ..)| *k == MessageKind::Report)
            .map(|(id, ..)| id)
            .collect();
        let want = wait::Want {
            any: true,
            verify_slots: crate::slot::slots_of(self.env),
            queue_times: slotq::Times::of(self.env),
            perm_settle: wait::perm_settle(self.env),
            pass,
            ..wait::Want::default()
        };
        let hc_path = crate::hc::check(l, self.env).ok().map(|i| i.path);
        wait::wait(
            l,
            hc_path.as_deref(),
            &lead,
            Some(&job),
            &want,
            self.left(),
            self.poll,
            None,
            None,
            None,
            None,
            wait::ReadDoors::default(),
            wait::worker_idle_after(self.env),
        )
    }

    /// Runs a child `bnt` (the same environment and `extra`) to its end; its output goes to the land log.
    fn child(&self, args: &[&str], extra: &[(String, String)]) -> Res<i32> {
        let mut c = crate::sys::bnt_cmd(self.env)?;
        c.args(args)
            .envs(extra.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(std::process::Stdio::null());
        let o = c.output()?;
        let rc = o.status.code().unwrap_or(i32::from(Code::Internal.exit()));
        self.log_line(&format!("$ {BIN} {} (exit {rc})", args.join(" ")));
        for x in String::from_utf8_lossy(&o.stdout)
            .lines()
            .chain(String::from_utf8_lossy(&o.stderr).lines())
        {
            self.log_line(x);
        }
        Ok(rc)
    }

    /// A child that failed outside a decision: its exit code as it is.
    fn child_fail(&self, what: &str, rc: i32) -> Fail {
        Fail::new(
            Code::from_status(rc),
            format!(
                "{what} ended with exit {rc} (output in {})",
                self.log.display()
            ),
            format!(
                "read the output in {}, then follow its fix",
                self.log.display()
            ),
        )
    }

    /// The lines of a verify result: the result, the marks, the log.
    fn verify_lines(&self, l: &mut Ledger, task: &str) -> Res<Vec<String>> {
        let job = &self.job;
        let mut v = vec![self.result(l, task)?];
        if let Some(m) = l.read(|tx| verify::last_marks(tx, job, task))? {
            v.push(m.join(". "));
        }
        v.push(format!(
            "Log: {}",
            verify::log_path(&self.root, job, task).display()
        ));
        Ok(v)
    }

    /// The lead's Next with the unread reports passed.
    fn next(&self, l: &mut Ledger) -> Res<Next> {
        let cfg = Config::load(self.env);
        guide::lead_next_of(l, self.env, &self.ctx, &cfg, false, Reports::Pass)
    }

    fn ran(&mut self, what: &str) {
        let line = format!("{RAN_MARK}{what}");
        self.log_line(&line);
        self.ran.push(line);
    }

    /// One line to the land log (one write; a failure does not stop land).
    fn log_line(&self, line: &str) {
        use std::io::Write as _;
        if let Some(d) = self.log.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
        {
            let _ = f.write_all(format!("{} {line}\n", crate::timefmt::now_ms()).as_bytes());
        }
    }

    fn left(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// Prints how it ended: the `Ran: ` lines, the end, the unread messages (marked read after they were written: the
    /// reports land passed and any other), then the Next of next.
    fn finish(&mut self, l: &mut Ledger, end: Res<End>) -> Res<()> {
        let again = wait::bg_form(names::LAND_CMD);
        // the draft has the Ran: lines under its history
        let mut out = match &end {
            Ok(End::Draft(_)) => Vec::new(),
            _ => self.ran.clone(),
        };
        // the next step in place of next's (Some(None): next's own)
        let mut next: Option<Option<String>> = None;
        let sending = matches!(end, Ok(End::Sending));
        let res = match end {
            Ok(End::Draft(lines)) => {
                out.extend(lines);
                Ok(())
            }
            Ok(End::Merged) => {
                next = Some(None);
                Ok(())
            }
            Ok(End::NotYet(what)) => {
                let fix = format!("{again} (it picks up where this one is)");
                if self.keep {
                    out.extend(wait::cache_return(names::LAND_CMD, &what));
                } else {
                    out.push(format!("{NOT_YET_MARK}{what}"));
                    out.push(format!("{NEXT_MARK}{fix}"));
                }
                Err(Fail::new(
                    Code::Later,
                    format!("land did not end: {what}"),
                    fix,
                ))
            }
            Ok(End::Sending) => {
                out.push(format!("{NOT_YET_MARK}{SENDING_NOW}"));
                out.push(format!(
                    "{NEXT_MARK}read them with {BIN} inbox, then {again}"
                ));
                Err(Fail::new(
                    Code::Later,
                    "a delivery was handling messages when the land began",
                    format!("{BIN} inbox"),
                ))
            }
            Ok(End::Stop(s)) => {
                out.push(format!("{STOPPED_MARK}{}", s.why));
                out.push(s.msg.clone());
                out.extend(s.lines);
                out.push("Options:".into());
                match s.then {
                    Then::Again => out.push(format!("1) the Next below, then {again}")),
                    Then::Next => out.push("1) the Next below".into()),
                    Then::Hold => {
                        out.push(format!("1) the Next below (hand the wait over to {BIN})"));
                    }
                }
                out.push(format!(
                    "2) ask the banto with cat question.md | {}",
                    message::ask_banto()
                ));
                next = Some(s.next);
                Err(Fail::new(
                    Code::Stopped,
                    format!("land stopped ({}): {}", s.why, s.msg),
                    "follow the options and the next step in the output",
                ))
            }
            Err(f) => Err(f),
        };
        let lead = Role::Lead.addr();
        let job = self.job.clone();
        for x in &out {
            self.log_line(x);
        }
        // a delivery was handling the messages (Sending): land does not return them too (they stay for the push or inbox)
        if !sending && wait::take_unread(l, &lead, Some(&job), &[])?.is_some() {
            emit_lead_messages(l, &self.ctx, &mut out)?;
        }
        if let Some(over) = next {
            let cfg = Config::load(self.env);
            let mut n = guide::lead_next_of(l, self.env, &self.ctx, &cfg, false, Reports::Count)?;
            if let Some(x) = over {
                n.next = x;
            }
            out.push("(do not run next or inbox again)".into());
            out.push(
                guide::render(&n, &self.ctx, &cfg, self.env, false)
                    .trim_end()
                    .to_string(),
            );
        }
        if !out.is_empty() {
            emit_reason(&out)?;
        }
        res
    }
}

/// The stop of a merge step that a reader of the JSON version holds ([`Reason::Readers`]); any other failure stays one.
fn held_by_readers(f: Fail) -> Res<End> {
    if f.reason != Some(Reason::Readers) {
        return Err(f);
    }
    let mut lines = f.msg.lines().map(str::to_string);
    let mut s = Stop::new(land_why::READERS, lines.next().unwrap_or_default());
    s.lines = lines.collect();
    s.next = Some(format!(
        "ask the banto with cat question.md | {} to have each reader above updated by a job in its repository. After the answer, {} (the merge approval stays valid)",
        message::ask_banto(),
        wait::bg_form(names::LAND_CMD)
    ));
    s.then = Then::Next;
    Ok(End::Stop(s))
}

/// The stop before the PR when no `--title` and `--file` were given: the title and body follow the target repository's
/// rules, which only the lead reads (bnt does not make them up from the theme). `run` is how land runs again with them
/// ([`guide::land_run`]; it is reached after the integration verify passed, so it returns at once).
fn pr_text(run: guide::LandRun) -> Stop {
    let mut s = Stop::new(
        land_why::PR_TEXT,
        "the PR needs a title and body written by you (no --title and --file)",
    );
    s.lines = vec![format!(
        "- read the rules of the target repository for PRs first (its {}); write the title and body in its language and form",
        names::REPO_RULE_FILES.join(", ")
    )];
    s.next = Some(format!(
        "write the body to a file, then run {}",
        run.form(&format!(
            "{} --title '<title>' --file <body.md>",
            names::LAND_CMD
        ))
    ));
    s.then = Then::Next;
    s
}

/// The PR wait returned with nothing: with auto-merge on, hand the wait over to `bnt finish hold` (bnt watches the PR
/// while held); on the serial path the limit ran out (`Not yet: `).
fn pr_quiet(watch: &flow::Watch) -> End {
    match watch {
        flow::Watch::Auto => {
            let mut s = Stop::new(
                land_why::HOLD,
                "auto-merge is on and GitHub has not merged the PR yet",
            );
            s.lines = vec![format!(
                "While held, {BIN} watches the PR: on the merge it reopens the job; when the PR needs a step, it wakes the banto"
            )];
            s.next = Some(format!(
                "cat notice.md | {BIN} finish hold --result success (first line of the body: waiting for auto-merge; this closes your terminal)"
            ));
            s.then = Then::Hold;
            End::Stop(s)
        }
        flow::Watch::Serial | flow::Watch::Off => {
            End::NotYet("the PR is not merged yet; nothing changed".into())
        }
    }
}

/// The short words of a sync result.
fn sync_line(o: &sync::SyncOut) -> String {
    if o.up_to_date {
        return format!("up to date with {}", o.upstream);
    }
    let mut v = Vec::new();
    match &o.merged {
        Some(h) => v.push(format!("merged {} in at {}", o.upstream, flow::short(h))),
        None => v.push(format!("has {}", o.upstream)),
    }
    if let Some(x) = &o.verify {
        v.push(x.clone());
    }
    if o.pushed.is_some() {
        v.push(format!("pushed {}", flow::short(&o.head)));
    }
    match &o.automerge {
        Some(sync::AutoSync::Reenabled { pr, method, lines }) => {
            v.push(format!("auto-merge on again: PR {pr}, {method}"));
            v.extend(lines.iter().cloned());
        }
        Some(sync::AutoSync::Refused { why }) => {
            v.push(format!(
                "the approval does not carry over, auto-merge stays off: {why}"
            ));
        }
        None => {}
    }
    v.join("; ")
}

/// The item of the final draft's checks section for the last VERIFY of a task or the integration
/// (`- <task>: <command> — passed|failed`, or `not run`); None when it never ran.
fn check_item(conn: &rusqlite::Connection, job: &str, task: &str) -> Res<Option<String>> {
    use rusqlite::OptionalExtension;
    let Some(last) = verify::last_run(conn, job, task)? else {
        return Ok(None);
    };
    let cmd: Option<String> = conn
        .query_row(
            "SELECT json_extract(data, '$.cmd') FROM events WHERE seq=?1",
            rusqlite::params![last.run],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let result = match &last.done {
        Some(d) if d.dirty || d.busy => "not run",
        Some(d) if d.rc == Some(0) && !d.timed_out => "passed",
        Some(_) => "failed",
        None => "not finished",
    };
    let who = if task == INTEGRATION {
        "integration"
    } else {
        task
    };
    Ok(Some(format!(
        "- {who}: {} \u{2014} {result}",
        cmd.unwrap_or_default()
    )))
}

/// The ID of the last answer of the banto to a question or final of this job (the first history item of the final
/// draft says what changed after it).
fn last_answer_to_lead(conn: &rusqlite::Connection, job: &str) -> Res<Option<i64>> {
    Ok(conn.query_row(
        "SELECT max(a.id) FROM messages a JOIN messages q ON a.ref=q.id
         WHERE a.job=?1 AND a.kind='answer' AND q.kind IN ('question','final') AND q.sender=?2",
        rusqlite::params![job, Role::Lead.addr()],
        |r| r.get(0),
    )?)
}
