//! `bnt verify`: runs tasks.verify in the worktree, keeps the log in `reports/<task>.verify.log`, and writes the result
//! in verify_rc and verify_head of tasks and in events.
//!
//! - It runs in a child process `bnt __verify-run <run>` (its own process group, stdin and stdout closed), so it does
//!   not stop when the Bash tool's limit (2 minutes) kills the caller. The caller waits up to 100 seconds; when it has not
//!   ended, exit 16 (`bnt wait --verify`)
//! - One run is the seq of the events `verify-start`; when it ends, the `verify-done` of the same run is written
//! - The running mark is the lock `locks/verify-<job>--<task>` (the child holds it). Heavy checks run only after the child
//!   takes one VERIFY slot ([`crate::slot`], `locks/verify-slot-<n>`) in queue order ([`crate::slotq`]: reserved names,
//!   then the slots left after everyone in the queue got one). Without a slot nothing runs; the child writes a `busy`
//!   verify-done and the caller exits 16 (`bnt wait --verify` queues it and runs it again once it has a reservation).
//!   Jobs of kind scratch take no slot (they run no heavy checks, so they do not queue behind other jobs' CI)
//! - The child holds the time limit (1200 seconds by default, `--timeout`). Past it, the process group gets SIGTERM, then
//!   SIGKILL

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::ledger::Ledger;
use crate::message;
use crate::names::{self, BIN};
use crate::records;
use crate::sys;
use crate::timefmt;
use crate::workers::{self, INTEGRATION};

pub const TIMEOUT_S: u64 = 1200;
/// The default of how long the caller waits (inside the 2-minute limit of the Bash tool; `BANTO_VERIFY_RETURN_MS`).
pub const RETURN_MS: u64 = 100_000;
/// The exit code written on a timeout (the same as GNU timeout).
pub const RC_TIMEOUT: u8 = 124;
/// The exit code written when the command passed but the diff touches a FORBIDDEN path (the same as a failed guard; the
/// command's own exit code stays in the summary and the log).
pub const RC_FORBIDDEN: u8 = Code::Guard.exit();

pub fn log_path(root: &Path, job: &str, task: &str) -> PathBuf {
    workers::reports_dir(root, job).join(format!("{task}.verify.log"))
}

pub fn lock_path(root: &Path, job: &str, task: &str) -> PathBuf {
    root.join(names::LOCKS_DIR)
        .join(format!("verify-{job}--{task}"))
}

/// Whether it is running (the lock is held).
pub fn is_running(root: &Path, job: &str, task: &str) -> Res<bool> {
    let f = sys::open_lock(&lock_path(root, job, task))?;
    Ok(!sys::try_lock(&f)?)
}

/// The result of one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    pub rc: Option<i64>,
    pub head: Option<String>,
    pub timed_out: bool,
    pub ms: i64,
    /// it did not run because of uncommitted changes
    pub dirty: bool,
    /// it did not run for lack of a VERIFY slot
    pub busy: bool,
}

impl Done {
    /// An end without a record (the child died).
    pub fn lost() -> Done {
        Done {
            rc: None,
            head: None,
            timed_out: false,
            ms: 0,
            dirty: false,
            busy: false,
        }
    }

    /// A pass: exit 0 at a clean HEAD (a timeout, uncommitted changes or no slot is not a pass).
    pub fn passed(&self) -> bool {
        self.rc == Some(0) && !self.timed_out && !self.dirty && !self.busy
    }
}

/// The last run (the run's seq, the HEAD at start, and the result once it ended).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Last {
    pub run: i64,
    pub head: Option<String>,
    pub done: Option<Done>,
}

pub fn last_run(conn: &Connection, job: &str, task: &str) -> Res<Option<Last>> {
    let start: Option<(i64, Option<String>)> = conn
        .query_row(
            "SELECT seq, json_extract(data, '$.head') FROM events WHERE job=?1 AND ev='note'
               AND json_extract(data, '$.op')='verify-start' AND json_extract(data, '$.task')=?2
             ORDER BY seq DESC LIMIT 1",
            params![job, task],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((run, head)) = start else {
        return Ok(None);
    };
    Ok(Some(Last {
        run,
        head,
        done: done_of(conn, job, run)?,
    }))
}

/// Who started the run (the seq of verify-start): the events actor (`lead`, `worker:<task>` and so on). None without the
/// row.
pub fn run_actor(conn: &Connection, run: i64) -> Res<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT actor FROM events WHERE seq=?1 AND json_extract(data, '$.op')='verify-start'",
            params![run],
            |r| r.get(0),
        )
        .optional()?)
}

/// Some(the time limit in seconds) when the run was started by a bnt verify step (it has a steps key: a lead's
/// `bnt verify <task>` or `--integration`). None for sync, a worker's verify and old rows from before the key was written.
pub fn by_verify_step(conn: &Connection, job: &str, run: i64) -> Res<Option<u64>> {
    let row: Option<(Option<String>, Option<i64>)> = conn
        .query_row(
            "SELECT json_extract(data, '$.step'), json_extract(data, '$.timeout_s') FROM events
             WHERE seq=?1 AND job=?2 AND json_extract(data, '$.op')='verify-start'",
            params![run, job],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        Some((Some(_), t)) => Some(t.and_then(|t| u64::try_from(t).ok()).unwrap_or(TIMEOUT_S)),
        _ => None,
    })
}

pub fn done_of(conn: &Connection, job: &str, run: i64) -> Res<Option<Done>> {
    Ok(conn
        .query_row(
            "SELECT json_extract(data, '$.rc'), json_extract(data, '$.head'),
                    coalesce(json_extract(data, '$.timed_out'), 0), coalesce(json_extract(data, '$.ms'), 0),
                    coalesce(json_extract(data, '$.dirty'), 0), coalesce(json_extract(data, '$.busy'), 0)
             FROM events WHERE job=?1 AND ev='note' AND json_extract(data, '$.op')='verify-done'
               AND json_extract(data, '$.run')=?2 ORDER BY seq DESC LIMIT 1",
            params![job, run],
            |r| {
                Ok(Done {
                    rc: r.get(0)?,
                    head: r.get(1)?,
                    timed_out: r.get::<_, i64>(2)? != 0,
                    ms: r.get(3)?,
                    dirty: r.get::<_, i64>(4)? != 0,
                    busy: r.get::<_, i64>(5)? != 0,
                })
            },
        )
        .optional()?)
}

/// What to run (the caller decides).
#[derive(Debug, Clone)]
pub struct Plan {
    pub job: String,
    /// the task name or [`INTEGRATION`]
    pub task: String,
    pub cmd: String,
    pub cwd: PathBuf,
    pub head: Option<String>,
    pub timeout_s: u64,
    /// the step key (steps; a lead's verify; the child writes its end)
    pub step: Option<String>,
}

/// The phase of one run (`scope`, `base`, `full` of the verify-start note; the child reads them into the command's
/// environment variables).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phase {
    pub scope: &'static str,
    /// an override of the base to compare with (the integration head before sync's take-in); None uses the base of
    /// [`verify_env`]
    pub base: Option<String>,
    /// whether to run the command for all tests ([`crate::repofile::integration_run`])
    pub full: bool,
}

impl Phase {
    /// The phase given by the task name (task or integration; verify_full does not run).
    pub fn of(task: &str) -> Phase {
        Phase {
            scope: if task == INTEGRATION {
                names::VERIFY_SCOPE_INTEGRATION
            } else {
                names::VERIFY_SCOPE_TASK
            },
            base: None,
            full: false,
        }
    }
}

/// The content of the verify-start note (scope always, full only when it runs, base only for an override).
fn start_note(p: &Plan, ph: &Phase, step: bool) -> serde_json::Value {
    let mut v = json!({"op": "verify-start", "task": p.task, "cmd": p.cmd, "cwd": p.cwd.display().to_string(),
                       "head": p.head, "timeout_s": p.timeout_s, "scope": ph.scope});
    if step {
        v["step"] = json!(p.step);
    }
    if ph.full {
        v["full"] = json!(true);
    }
    if let Some(b) = &ph.base {
        v["base"] = json!(b);
    }
    v
}

/// The integration verify command (`bnt verify --integration` and sync build the same one). The task VERIFYs, without
/// duplicates, are joined with &&. With `full` ([`crate::repofile::integration_run`]) that runs once first, and
/// the task VERIFYs after it get `BANTO_VERIFY_FULL_DONE=1`. None without tasks.
pub fn integration_cmd(full: Option<&str>, tasks: &[records::TaskRow]) -> Option<String> {
    let mut cmds: Vec<&str> = Vec::new();
    for t in tasks {
        if !cmds.contains(&t.verify.as_str()) {
            cmds.push(&t.verify);
        }
    }
    if cmds.is_empty() {
        return None;
    }
    let joined = and_chain(&cmds);
    Some(match full {
        Some(f) => format!(
            "( {f}\n) && export {}=1 && {joined}",
            names::env_var(names::VERIFY_FULL_DONE)
        ),
        None => joined,
    })
}

/// Wraps each command in ( ) and joins them with &&: an earlier failure is not dropped by a ;, || or set -o inside, and
/// set -o, cd and exit do not leak into the next one. The closing parenthesis goes after a newline, so a trailing `#`
/// comment does not swallow it.
pub fn and_chain<S: AsRef<str>>(cmds: &[S]) -> String {
    cmds.iter()
        .map(|c| format!("( {}\n)", c.as_ref()))
        .collect::<Vec<_>>()
        .join(" && ")
}

/// Starts it (clears the result in tasks, writes verify-start in events) and returns the run.
pub fn start_tx(conn: &Connection, actor: &str, p: &Plan) -> Res<i64> {
    start_tx_in(conn, actor, p, &Phase::of(&p.task))
}

/// [`start_tx`] with a phase (sync, the integration with verify_full).
pub fn start_tx_in(conn: &Connection, actor: &str, p: &Plan, ph: &Phase) -> Res<i64> {
    if p.task != INTEGRATION {
        conn.execute(
            "UPDATE tasks SET verify_rc=NULL, verify_head=NULL WHERE job=?1 AND task=?2",
            params![p.job, p.task],
        )?;
    }
    message::event(conn, Some(&p.job), actor, "note", &start_note(p, ph, true))
}

/// Records a run that carries over a pass at the same HEAD without running (verify-start, a verify-done copied from the
/// earlier pass, the result in tasks), so that next and merge can count the pass a worker ran before its report as the
/// check after the report.
pub fn reuse_tx(conn: &Connection, actor: &str, p: &Plan, ph: &Phase, prev: &Done) -> Res<i64> {
    let marks = last_marks(conn, &p.job, &p.task)?;
    let run = start_tx_in(conn, actor, p, ph)?;
    if p.task != INTEGRATION {
        conn.execute(
            "UPDATE tasks SET verify_rc=?3, verify_head=?4 WHERE job=?1 AND task=?2",
            params![p.job, p.task, prev.rc, prev.head],
        )?;
    }
    message::event(
        conn,
        Some(&p.job),
        actor,
        "note",
        &json!({"op": "verify-done", "task": p.task, "run": run, "rc": prev.rc, "head": prev.head,
               "timed_out": false, "ms": 0, "marks": marks}),
    )?;
    Ok(run)
}

/// The child writes the end of the step (steps): one it could not run (waiting for a slot, lost a race) goes back to todo;
/// the rest ends with its exit (-1 without an rc, or when it did not run because of uncommitted changes).
fn step_done(conn: &Connection, step: Option<&str>, rc: Option<i64>, later: bool) -> Res<()> {
    let Some(k) = step else {
        return Ok(());
    };
    let Some(row) = crate::steps::get(conn, k)? else {
        return Ok(());
    };
    let spec = crate::steps::Spec::new(&row.job, &row.task, kind_of(&row.task), row.attempt, None);
    let ev = |op: &str, exit: Option<i64>| {
        message::event(
            conn,
            Some(&row.job),
            BIN,
            names::STEP_EVENT,
            &json!({"op": op, "key": k, "kind": spec.kind, "task": row.task, "exit": exit}),
        )
        .map(|_| ())
    };
    if later {
        if crate::steps::apply(conn, k, crate::steps::Move::Release)? {
            ev("release", None)?;
        }
    } else if crate::steps::apply(
        conn,
        k,
        crate::steps::Move::End {
            exit: rc.unwrap_or(-1),
            out: None,
        },
    )? {
        ev("end", Some(rc.unwrap_or(-1)))?;
    }
    Ok(())
}

fn kind_of(task: &str) -> crate::steps::StepKind {
    if task == INTEGRATION {
        crate::steps::StepKind::Integration
    } else {
        crate::steps::StepKind::Verify
    }
}

/// Records a run that did not happen for lack of a slot (the result in tasks stays) and returns the run. The step key is
/// written too, so that a lead's bnt wait can tell the refusals of a bnt verify step (not the rest of a sync) and run
/// them again ([`by_verify_step`]).
pub fn refuse_busy_tx(conn: &Connection, actor: &str, p: &Plan, ph: &Phase) -> Res<i64> {
    let run = message::event(conn, Some(&p.job), actor, "note", &start_note(p, ph, true))?;
    message::event(
        conn,
        Some(&p.job),
        actor,
        "note",
        &json!({"op": "verify-done", "task": p.task, "run": run, "rc": null, "head": null,
               "busy": true, "ms": 0}),
    )?;
    Ok(run)
}

/// Looks at the slots (not for jobs of kind scratch). Without a free one, records the run that did not happen and returns
/// Some(the usage line).
pub fn refuse_if_busy(
    l: &mut Ledger,
    env: &Env,
    kind: crate::records::JobKind,
    actor: &str,
    p: &Plan,
    ph: &Phase,
) -> Res<Option<String>> {
    if kind == crate::records::JobKind::Scratch {
        return Ok(None);
    }
    let slots = crate::slot::slots_of(env);
    // no limit (0 slots): do not look
    if crate::slot::unlimited(slots) {
        return Ok(None);
    }
    // keep the queue order: run when there is a reserved name or a slot left after everyone in the queue got one
    let key = crate::slotq::verify_key(&p.job, &p.task);
    if crate::slotq::may_take(&l.root, slots, &crate::slotq::Times::of(env), &key)? {
        return Ok(None);
    }
    let line = crate::slot::usage_line(&l.root, slots)?;
    l.write(|tx| refuse_busy_tx(tx, actor, p, ph))?;
    Ok(Some(line))
}

/// Hands it to a child process (no wait) and returns the child's handle, so that [`wait_spawned`] can see whether it
/// started.
pub fn spawn(env: &Env, run: i64) -> Res<std::process::Child> {
    let mut c = sys::bnt_cmd(env)?;
    c.args(["__verify-run", &run.to_string()]);
    Ok(sys::spawn_detached(env, &mut c, sys::Detach::Group)?)
}

/// How long to wait for the child to start (against a child that lives but never takes the lock; normally the child's
/// life or death decides).
pub const SPAWN_MAX: Duration = Duration::from_secs(60);

/// The first line of the child's log (written after the child took the lock; different per run).
fn log_header(task: &str, run: i64) -> String {
    format!("# {BIN} verify {task} (run {run})")
}

/// Whether the child took the lock and started (the first line of the log is of this run). It does not peek at the lock:
/// it would mistake the lock that another peek holds for a moment for the child's, and read "free = ended" before the
/// child takes it.
fn child_started(root: &Path, job: &str, task: &str, run: i64) -> bool {
    use std::io::BufRead as _;
    let Ok(f) = File::open(log_path(root, job, task)) else {
        return false;
    };
    let mut first = String::new();
    let _ = std::io::BufReader::new(f).read_line(&mut first);
    first.starts_with(&format!("{}: ", log_header(task, run)))
}

/// Waits until the child starts (takes the lock and begins the log) or already ended. A child that ends before it starts
/// is exit 1. It waits while the child lives (a slow exec or ledger open under load is not refused; a fixed 5 seconds
/// ran out under CI load). When it has not started past [`SPAWN_MAX`], the child's group is stopped and the exit is 1.
/// A started child holds the lock until it writes verify-done, so the later [`wait_done`] can read a free lock as the end.
pub fn wait_spawned(
    l: &mut Ledger,
    child: &mut std::process::Child,
    job: &str,
    task: &str,
    run: i64,
) -> Res<()> {
    let start = Instant::now();
    loop {
        if child_started(&l.root, job, task, run) || l.read(|tx| done_of(tx, job, run))?.is_some() {
            return Ok(());
        }
        if let Some(st) = child.try_wait()? {
            // even when the lock is free right after it ended, the record was written before the end; read once more
            if l.read(|tx| done_of(tx, job, run))?.is_some() {
                return Ok(());
            }
            return Err(Fail::internal(format!(
                "the verify child process ended before it started running (run {run}, {st})"
            )));
        }
        if start.elapsed() >= SPAWN_MAX {
            sys::stop_tree(child);
            return Err(Fail::internal(format!(
                "the verify child process did not start running in {} seconds (run {run}; stopped)",
                SPAWN_MAX.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits until it ends (up to max; each read closes its transaction).
pub fn wait_done(
    l: &mut Ledger,
    job: &str,
    task: &str,
    run: i64,
    max: Duration,
) -> Res<Option<Done>> {
    let start = Instant::now();
    loop {
        if let Some(d) = l.read(|tx| done_of(tx, job, run))? {
            // the child writes verify-done, then lets the lock go. Wait for that before returning (so that a sync or verify right
            // after does not read "running" and exit 16). It waits only for what is left of max
            while is_running(&l.root, job, task)? && start.elapsed() < max {
                std::thread::sleep(Duration::from_millis(20));
            }
            return Ok(Some(d));
        }
        if !is_running(&l.root, job, task)? {
            // it ended without a record (the child died); read once more
            return Ok(l.read(|tx| done_of(tx, job, run))?.or(Some(Done::lost())));
        }
        if start.elapsed() >= max {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// How often the child retries taking the task lock.
const LOCK_GAP: Duration = Duration::from_millis(20);

/// The child takes the task lock. Under load it can race again and again with the lock that a peek ([`is_running`])
/// holds for a moment, so it retries until [`SPAWN_MAX`] instead of giving up after a few tries (giving up after 10 made it
/// end without a record, and the caller failed with "ended before it started"). True when taken.
fn take_lock(env: &Env, lock: &File) -> Res<bool> {
    sys::try_lock_until(lock, SPAWN_MAX, LOCK_GAP, || trace_lock_wait(env))
}

/// The test mark: one line each time the child fails to take the task lock and retries (`BANTO_DEV_VERIFY_LOCK_LOG`, only
/// with `BANTO_DEV=1`; write failures are dropped). One line per write.
fn trace_lock_wait(env: &Env) {
    use std::io::Write as _;
    if !env.dev_enabled() {
        return;
    }
    let Some(path) = env.banto(names::DEV_VERIFY_LOCK_LOG) else {
        return;
    };
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(format!("{}\n", std::process::id()).as_bytes());
    }
}

/// The body of `bnt __verify-run <run>` (the child process).
pub fn run_child(env: &Env, run: i64) -> Res<()> {
    run_in(env, run, true, &|| None)
}

/// Runs one run and writes the result. With `take_slot` false no VERIFY slot is taken (the caller's `bnt slot` queued and
/// holds it). When `stop` returns Some(signal), the whole group is stopped and 128+number is written.
pub fn run_in(env: &Env, run: i64, take_slot: bool, stop: &dyn Fn() -> Option<i32>) -> Res<()> {
    // for tests: delay the start (opening the ledger and taking the lock) to reproduce a child whose exec is slow under load
    // (only with `BANTO_DEV=1`)
    if env.dev_enabled()
        && let Some(ms) = env
            .banto("DEV_VERIFY_START_MS")
            .and_then(|v| v.parse::<u64>().ok())
    {
        std::thread::sleep(Duration::from_millis(ms));
    }
    let root = env.state_root()?;
    let Some(mut l) = Ledger::open_existing(&root)? else {
        return Ok(());
    };
    let row: Option<(String, String)> = l.read(|tx| {
        Ok(tx
            .query_row(
                "SELECT job, data FROM events WHERE seq=?1 AND json_extract(data, '$.op')='verify-start'",
                params![run],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    })?;
    let Some((job, data)) = row else {
        return Ok(());
    };
    let d: serde_json::Value = serde_json::from_str(&data)?;
    let s = |k: &str| d.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let (task, cmd, cwd) = (s("task"), s("cmd"), PathBuf::from(s("cwd")));
    // the phase and the override of the base (sync; old rows without them, task and integration take the values of
    // verify_env)
    let sync_base = (s("scope") == names::VERIFY_SCOPE_SYNC)
        .then(|| d.get("base").and_then(|v| v.as_str()).map(str::to_string))
        .flatten();
    let step = d.get("step").and_then(|v| v.as_str()).map(str::to_string);
    let step = step.as_deref();
    let timeout = Duration::from_secs(
        d.get("timeout_s")
            .and_then(|v| v.as_u64())
            .unwrap_or(TIMEOUT_S),
    );
    let lock = sys::open_lock(&lock_path(&root, &job, &task))?;
    // retry when it races with the lock that the caller's peek (is_running) holds for a moment (without the retry it would
    // end without a record, and the caller would fail with "ended before it started")
    if !take_lock(env, &lock)? {
        // the same task keeps running elsewhere (the caller looked first, so this happens only after losing a race). Record the
        // run that did not happen and end (ending without a record would make the caller fail with "ended before it started")
        l.write(|tx| {
            message::event(
                tx,
                Some(&job),
                BIN,
                "note",
                &json!({"op": "verify-done", "task": task, "run": run, "rc": null, "head": null,
                       "busy": true, "ms": 0}),
            )?;
            step_done(tx, step, None, true)
        })?;
        return Ok(());
    }
    let log_p = log_path(&root, &job, &task);
    if let Some(p) = log_p.parent() {
        fs::create_dir_all(p)?;
    }
    let mut log = File::create(&log_p)?;
    use std::io::Write as _;
    let _ = log.write_all(format!("{}: {cmd}\n", log_header(&task, run)).as_bytes());
    // jobs of kind scratch run no heavy checks (grep and the like end in seconds), so they take no slot. When it cannot be
    // read (the job is gone), take one
    let rq = l.read(|tx| records::get_job_full(tx, &job))?;
    // no limit (0 slots): take none
    let slots = crate::slot::slots_of(env);
    let heavy = if !take_slot
        || rq.as_ref().map(|r| r.kind) == Some(crate::records::JobKind::Scratch)
        || crate::slot::unlimited(slots)
    {
        None
    } else {
        let key = crate::slotq::verify_key(&job, &task);
        match crate::slotq::take(&root, slots, &crate::slotq::Times::of(env), &key)? {
            Some(h) => Some(h),
            None => {
                let line = crate::slot::usage_line(&root, slots)?;
                let _ = writeln!(
                    log,
                    "# {line}. Not run: join the slot queue with wait, and run again once the reservation is taken"
                );
                l.write(|tx| {
                    message::event(
                        tx,
                        Some(&job),
                        BIN,
                        "note",
                        &json!({"op": "verify-done", "task": task, "run": run, "rc": null, "head": null,
                               "busy": true, "ms": 0}),
                    )?;
                    step_done(tx, step, None, true)
                })?;
                drop(lock);
                return Ok(());
            }
        }
    };
    // take HEAD and the work tree after the wait in line (right before the run). With uncommitted changes, do not run (a
    // pass in the work tree is not in the verify_head commit and would wrongly let the merge guard pass)
    let before = workers::tree_state(&cwd);
    if let Some((_, false)) = &before {
        let _ = writeln!(
            log,
            "# there are uncommitted changes (git status --porcelain). Not run: commit, then run again"
        );
        if let Some(d) = dirty_line(&cwd) {
            let _ = writeln!(log, "# {d}");
        }
        drop(heavy);
        l.write(|tx| {
            message::event(
                tx,
                Some(&job),
                BIN,
                "note",
                &json!({"op": "verify-done", "task": task, "run": run, "rc": null, "head": null,
                       "dirty": true, "ms": 0}),
            )?;
            step_done(tx, step, None, false)
        })?;
        drop(lock);
        return Ok(());
    }
    let head = before.as_ref().map(|(h, _)| h.clone());
    let _ = writeln!(log, "# Start {}", timefmt::local_full(timefmt::now_ms()));
    let started = Instant::now();
    let sh = crate::shell::of(env);
    // the VERIFY command gets no role, binding or terminal (so that a bnt inside the tests does not write in the ledger as
    // the worker)
    let mut vc = Command::new(&sh);
    for (k, _) in env.iter() {
        if workers::is_context_var(k) {
            vc.env_remove(k);
        }
    }
    // the base to compare with and the phase (read by the project's "tests for the change" entry point). origin/<base> for
    // the integration, the integration branch for a task
    let vars = match &sync_base {
        Some(b) => vec![
            (
                names::env_var(names::VERIFY_SCOPE),
                names::VERIFY_SCOPE_SYNC.to_string(),
            ),
            (names::env_var(names::VERIFY_BASE), b.clone()),
        ],
        None => verify_env(rq.as_ref(), &task),
    };
    for (k, v) in vars {
        vc.env(k, v);
    }
    // turn off cargo's incremental builds (nothing piles up in the worktree's target)
    if let Some(v) = crate::config::cargo_incremental_for_child_in(env, &cwd) {
        vc.env(names::CARGO_INCREMENTAL_VAR, v);
    }
    // an interactive shell may put children in another group by job control (bash 3.2 of macOS). `set +m` turns it off and
    // setsid leaves the controlling terminal (the terminal is not taken, and children always join the shell's group)
    let script = format!("set +m\n{cmd}");
    sys::new_session(&mut vc);
    let spawned = vc
        .args(["-lic", &script])
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log.try_clone()?)
        .spawn();
    let (rc, timed_out) = match spawned {
        Err(e) => {
            let _ = writeln!(log, "# cannot start {sh}: {e}");
            (None, false)
        }
        Ok(mut child) => loop {
            if let Some(st) = child.try_wait()? {
                break (st.code().map(i64::from), false);
            }
            if let Some(sig) = stop() {
                sys::stop_tree(&mut child);
                let _ = writeln!(log, "\n# got signal {sig}: stopped");
                break (Some(128 + i64::from(sig)), false);
            }
            if started.elapsed() > timeout {
                sys::stop_tree(&mut child);
                let _ = writeln!(
                    log,
                    "\n# timed out ({} seconds): stopped",
                    timeout.as_secs()
                );
                break (Some(i64::from(RC_TIMEOUT)), true);
            }
            std::thread::sleep(Duration::from_millis(50));
        },
    };
    let ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
    // when HEAD moved or the work tree got dirty while it ran, the tree that was tested is not HEAD, so verify_head is not
    // written
    let head = match (&head, workers::tree_state(&cwd)) {
        (Some(h), Some((h2, true))) if *h == h2 => head.clone(),
        (Some(_), _) => {
            let _ = writeln!(
                log,
                "\n# HEAD or the working tree changed while running: verify_head not written (verify again)"
            );
            if let Some(d) = dirty_line(&cwd) {
                let _ = writeln!(log, "# {d}");
            }
            None
        }
        (None, _) => None,
    };
    let _ = writeln!(log, "\n# End exit {rc:?} ({} seconds)", ms / 1000);
    // the summary at the end (exit code, diff stat, out of scope); it compares with the HEAD that ran (taken before the run)
    let Ended {
        summary: sum,
        marks,
        rc,
    } = summary_marks(&Summary {
        root: &root,
        job: rq.as_ref(),
        job_name: &job,
        task: &task,
        cwd: &cwd,
        head: before.as_ref().map(|(h, _)| h.as_str()),
        rc,
        timed_out,
        run,
        readers: if task == INTEGRATION {
            readers_of(
                env,
                rq.as_ref(),
                &cwd,
                before.as_ref().map(|(h, _)| h.as_str()),
            )
        } else {
            Vec::new()
        },
    });
    let _ = log.write_all(format!("\n{sum}").as_bytes());
    drop(heavy);
    l.write(|tx| {
        if task != INTEGRATION {
            tx.execute(
                "UPDATE tasks SET verify_rc=?3, verify_head=?4 WHERE job=?1 AND task=?2",
                params![job, task, rc, head],
            )?;
        }
        message::event(
            tx,
            Some(&job),
            BIN,
            "note",
            &json!({"op": "verify-done", "task": task, "run": run, "rc": rc, "head": head,
                   "timed_out": timed_out, "ms": ms, "marks": marks}),
        )?;
        step_done(tx, step, rc, false)
    })?;
    // for tests: widen the gap between writing verify-done and letting the lock go (to reproduce a child slowed by load;
    // only with `BANTO_DEV=1`)
    if env.dev_enabled()
        && let Some(ms) = env
            .banto("DEV_VERIFY_HOLD_MS")
            .and_then(|v| v.parse::<u64>().ok())
    {
        std::thread::sleep(Duration::from_millis(ms));
    }
    drop(lock);
    Ok(())
}

/// The environment variables added to the VERIFY command (the base to compare with, `BANTO_VERIFY_BASE`, and the phase,
/// `BANTO_VERIFY_SCOPE`). A job without an integration branch gets no base. The verify of leads and workers and a
/// worker's `bnt slot` ([`crate::slot`]) pass the same values.
pub fn verify_env(rq: Option<&records::JobFull>, task: &str) -> Vec<(String, String)> {
    let integration = task == INTEGRATION;
    let scope = if integration {
        names::VERIFY_SCOPE_INTEGRATION
    } else {
        names::VERIFY_SCOPE_TASK
    };
    let mut v = vec![(names::env_var(names::VERIFY_SCOPE), scope.to_string())];
    let base = rq.and_then(|r| {
        let branch = r.branch.as_deref()?;
        Some(if integration {
            let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
            format!("{}/{base}", crate::sync::REMOTE)
        } else {
            branch.to_string()
        })
    });
    if let Some(b) = base {
        v.push((names::env_var(names::VERIFY_BASE), b));
    }
    v
}

/// One line of the dirty paths of the work tree (`git status --porcelain`; the first [`briefcheck::LIST_MAX`] and how many
/// more). None when clean, not git, or unreadable.
pub fn dirty_line(dir: &Path) -> Option<String> {
    let r = crate::ext::git::git(dir, &["status", "--porcelain"]).ok()?;
    if !r.ok() {
        return None;
    }
    let paths: Vec<String> = r
        .stdout
        .lines()
        .filter_map(|l| l.get(3..))
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if paths.is_empty() {
        return None;
    }
    Some(format!(
        "dirty paths (git status --porcelain, {}): {}",
        paths.len(),
        crate::briefcheck::few(&paths, crate::briefcheck::LIST_MAX)
    ))
}

/// The result line.
pub fn result_line(task: &str, d: &Done) -> String {
    let who = if task == INTEGRATION {
        "integration".to_string()
    } else {
        task.to_string()
    };
    if d.dirty {
        return format!("VERIFY not run ({who}: uncommitted changes)");
    }
    if d.busy {
        return format!("VERIFY not run ({who}: no free VERIFY slot)");
    }
    match (d.rc, d.timed_out) {
        (_, true) => format!("VERIFY timed out ({who}: stopped)"),
        (Some(0), _) => format!("VERIFY passed ({who})"),
        (Some(n), _) => format!("VERIFY failed ({who}: exit {n})"),
        (None, _) => {
            format!(
                "VERIFY aborted ({who}: no exit code; the child process crashed or was stopped)"
            )
        }
    }
}

/// The result as an exit code (pass 0, failure 5, timeout 13, interrupted 13).
pub fn result_fail(task: &str, d: &Done, log: &Path) -> Option<Fail> {
    let line = result_line(task, d);
    let arg = if task == INTEGRATION {
        "--integration".to_string()
    } else {
        task.to_string()
    };
    if d.busy {
        let wait = if task == INTEGRATION {
            "--integration".to_string()
        } else {
            format!("--verify {task}")
        };
        return Some(Fail::new(
            Code::Later,
            line,
            format!(
                "join the VERIFY slot queue ({}), then {BIN} verify {arg} again once the reservation is taken (usage: {BIN} status)",
                crate::wait::bg_step(&wait)
            ),
        ));
    }
    if d.dirty {
        return Some(Fail::new(
            Code::Guard,
            line,
            format!(
                "commit the changes in the worktree, then {BIN} verify {arg} again (uncommitted changes cannot pass the merge guard)"
            ),
        ));
    }
    match (d.rc, d.timed_out) {
        (Some(0), false) => None,
        (Some(_), false) => Some(Fail::new(
            Code::Guard,
            line,
            format!(
                "read the log {}, fix it, then {BIN} verify {arg} again",
                log.display()
            ),
        )),
        _ => Some(Fail::new(
            Code::External,
            line,
            format!(
                "read the log {}. To raise the limit, {BIN} verify {arg} --timeout <seconds>",
                log.display()
            ),
        )),
    }
}

/// The mark where the summary section starts (the summary is everything after the last such mark in the log).
pub const SUMMARY_MARK: &str = "# Summary";

/// What the summary is made from.
pub struct Summary<'a> {
    pub root: &'a Path,
    pub job: Option<&'a records::JobFull>,
    pub job_name: &'a str,
    pub task: &'a str,
    pub cwd: &'a Path,
    /// the HEAD that ran (None when not a git worktree)
    pub head: Option<&'a str>,
    pub rc: Option<i64>,
    pub timed_out: bool,
    pub run: i64,
    /// the reader lines of the JSON version (integration only; empty when not compared; [`crate::readers::summary_lines`])
    pub readers: Vec<String>,
}

/// The reader lines of an integration verify that compared the HEAD that ran with the base.
fn readers_of(
    env: &Env,
    r: Option<&records::JobFull>,
    cwd: &Path,
    head: Option<&str>,
) -> Vec<String> {
    let (Some(r), Some(head)) = (r, head) else {
        return Vec::new();
    };
    let cfg = crate::config::Config::load(env);
    let readers = cfg.contract_readers(&r.project);
    let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
    crate::readers::summary_lines(&crate::readers::check(env, readers, cwd, base, head))
}

/// What the end of a run records: the summary, its marks and the exit code.
pub struct Ended {
    pub summary: String,
    pub marks: Vec<&'static str>,
    /// the exit code to record (verify_rc and verify-done): the command's, or [`RC_FORBIDDEN`]
    pub rc: Option<i64>,
}

/// What the FORBIDDEN check of a task found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForbiddenCheck {
    /// the diff touches a path that matches the Paths: of FORBIDDEN
    Hit,
    /// no path matches (or FORBIDDEN is empty)
    Clear,
    /// no diff, the brief cannot be read, or no Paths: on the first FORBIDDEN line
    CannotCheck,
}

/// The exit code to record: a command that passed fails when the diff touches a FORBIDDEN path. A failure, a timeout
/// or no exit code stays as it is.
fn recorded_rc(rc: Option<i64>, fb: ForbiddenCheck) -> Option<i64> {
    match (rc, fb) {
        (Some(0), ForbiddenCheck::Hit) => Some(i64::from(RC_FORBIDDEN)),
        (_, ForbiddenCheck::Hit | ForbiddenCheck::Clear | ForbiddenCheck::CannotCheck) => rc,
    }
}

/// The summary at the end of a verify result (written in the log; `bnt verify` and `bnt wait --verify` print it): the
/// exit code, the diff stat (against the integration branch for a task, the base for the integration), out of scope
/// (paths that match none of the Paths: of SCOPE), forbidden (paths that match the Paths: of FORBIDDEN), and the words it
/// could not check. A forbidden path fails a task's verify (the recorded exit code becomes [`RC_FORBIDDEN`] when the
/// command passed); out of scope, "cannot check" and the unchecked words do not change the exit code, and the
/// integration is not checked. With the summary come its marks (those of [`MARK_OUT_OF_SCOPE`], [`MARK_FORBIDDEN`] and
/// [`MARK_UNMATCHED`] that are not "none"). The marks go into `marks` of the verify-done events.
pub fn summary_marks(x: &Summary) -> Ended {
    let mut marks: Vec<&'static str> = Vec::new();
    let mut out: Vec<String> = vec![format!("{SUMMARY_MARK} ({BIN} verify, run {})", x.run)];
    out.push(match (x.rc, x.timed_out) {
        (Some(n), true) => format!("{MARK_EXIT_CODE}: {n} (timed out)"),
        (Some(n), false) => format!("{MARK_EXIT_CODE}: {n}"),
        (None, _) => format!("{MARK_EXIT_CODE}: none (aborted)"),
    });
    let base = x.job.and_then(|r| {
        if x.task == INTEGRATION {
            r.base.clone()
        } else {
            r.branch.clone()
        }
    });
    let diff: Result<(String, Vec<String>, String), String> = match (x.head, &base) {
        (None, _) => Err("none (not a git worktree)".into()),
        (Some(_), None) => Err("none (no branch to compare with)".into()),
        (Some(h), Some(b)) => diff_of(x.cwd, b, h),
    };
    let names = match &diff {
        Ok((range, names, stat)) => {
            out.push(format!(
                "{MARK_DIFF} (git diff --stat {range}): {}",
                names.len()
            ));
            out.extend(stat.lines().map(|l| l.trim_end().to_string()));
            Some(names.clone())
        }
        Err(why) => {
            out.push(format!("{MARK_DIFF}: {why}"));
            None
        }
    };
    if x.task == INTEGRATION {
        out.push(format!("{MARK_OUT_OF_SCOPE}: not checked (integration)"));
        out.extend(x.readers.iter().cloned());
        return Ended {
            summary: finish(&out),
            marks,
            rc: x.rc,
        };
    }
    let brief = crate::workers::load_brief(x.root, x.job_name, x.task);
    // with NONZERO: artifact in the brief, it shows in the line after the exit code (the exit code and the verdict do not
    // change)
    if let Ok((b, _)) = &brief
        && b.nonzero == crate::brief::NonZero::Artifact
    {
        out.insert(2, "Nonzero is an artifact (brief NONZERO)".into());
    }
    let (scope, forbidden, mut unmatched) = match brief {
        Ok((b, _)) => {
            let (sc, fb) = (b.scope_paths(), b.forbidden_paths());
            let mut u: Vec<String> = Vec::new();
            u.extend(sc.unmatched.iter().map(|w| format!("SCOPE: {w}")));
            u.extend(fb.unmatched.iter().map(|w| format!("FORBIDDEN: {w}")));
            (Some(sc), Some(fb), u)
        }
        Err(f) => (
            None,
            None,
            vec![format!("cannot read the brief: {}", f.msg)],
        ),
    };
    let list = |out: &mut Vec<String>, marks: &mut Vec<&'static str>, mark, hits: Vec<&String>| {
        if hits.is_empty() {
            out.push(format!("{mark}: none"));
        } else {
            marks.push(mark);
            out.push(format!("{mark}: {}", hits.len()));
            out.extend(hits.into_iter().map(|p| format!("- {p}")));
        }
    };
    let sc_none = |why: &str| format!("{MARK_OUT_OF_SCOPE}: cannot check ({why})");
    match (&names, &scope) {
        (None, _) => out.push(sc_none("no diff")),
        (_, None) => out.push(sc_none("cannot read the brief")),
        (Some(_), Some(sc)) if sc.globs.is_empty() => {
            out.push(sc_none("no paths: on the first SCOPE line"))
        }
        (Some(ns), Some(sc)) => list(
            &mut out,
            &mut marks,
            MARK_OUT_OF_SCOPE,
            ns.iter().filter(|p| !sc.matches(p)).collect(),
        ),
    }
    if !matches!((&names, &scope), (Some(_), Some(sc)) if !sc.globs.is_empty()) {
        marks.push(MARK_OUT_OF_SCOPE);
    }
    let fb_none = |why: &str| format!("{MARK_FORBIDDEN}: cannot check ({why})");
    let fb_check = match (&names, &forbidden) {
        (None, _) => {
            marks.push(MARK_FORBIDDEN);
            out.push(fb_none("no diff"));
            ForbiddenCheck::CannotCheck
        }
        (_, None) => {
            marks.push(MARK_FORBIDDEN);
            out.push(fb_none("cannot read the brief"));
            ForbiddenCheck::CannotCheck
        }
        (Some(_), Some(fb)) if fb.globs.is_empty() && fb.unmatched.is_empty() => {
            out.push(format!("{MARK_FORBIDDEN}: none (FORBIDDEN is empty)"));
            ForbiddenCheck::Clear
        }
        (Some(_), Some(fb)) if fb.globs.is_empty() => {
            marks.push(MARK_FORBIDDEN);
            out.push(fb_none("no paths: on the first FORBIDDEN line"));
            ForbiddenCheck::CannotCheck
        }
        (Some(ns), Some(fb)) => {
            let hits: Vec<&String> = ns.iter().filter(|p| fb.matches(p)).collect();
            let check = if hits.is_empty() {
                ForbiddenCheck::Clear
            } else {
                ForbiddenCheck::Hit
            };
            list(&mut out, &mut marks, MARK_FORBIDDEN, hits);
            check
        }
    };
    let rc = recorded_rc(x.rc, fb_check);
    if rc != x.rc {
        out.push(format!(
            "Verify failed: the diff touches {MARK_FORBIDDEN} paths (the command exited 0; recorded as exit {RC_FORBIDDEN})"
        ));
    }
    if unmatched.is_empty() {
        out.push(format!("{MARK_UNMATCHED}: none"));
    } else {
        marks.push(MARK_UNMATCHED);
        out.push(format!(
            "{MARK_UNMATCHED}: {} ({BIN} did not check them; check by eye)",
            unmatched.len()
        ));
        out.extend(unmatched.drain(..).map(|w| format!("- {w}")));
    }
    Ended {
        summary: finish(&out),
        marks,
        rc,
    }
}

pub const MARK_EXIT_CODE: &str = "Exit code";
pub const MARK_DIFF: &str = "Diff";
/// The summary mark: paths out of SCOPE (also the ones it could not check).
pub const MARK_OUT_OF_SCOPE: &str = "Out of scope";
/// The summary mark: paths that match FORBIDDEN (also the ones it could not check).
pub const MARK_FORBIDDEN: &str = "Forbidden";
/// The summary mark: words it could not check.
pub const MARK_UNMATCHED: &str = "Unchecked words";

/// The marks of the task's last verify (`marks` of verify-done; None for a verify from before marks were written, or one
/// whose child died).
pub fn last_marks(conn: &Connection, job: &str, task: &str) -> Res<Option<Vec<String>>> {
    let Some(last) = last_run(conn, job, task)? else {
        return Ok(None);
    };
    let m: Option<String> = conn
        .query_row(
            "SELECT json_extract(data, '$.marks') FROM events WHERE job=?1 AND ev='note'
               AND json_extract(data, '$.op')='verify-done' AND json_extract(data, '$.run')=?2
             ORDER BY seq DESC LIMIT 1",
            params![job, last.run],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(m.and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok()))
}

fn finish(out: &[String]) -> String {
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// The range of `git diff <base>...<head>`, the list of paths (a rename splits into a removal and an addition) and the
/// stat.
fn diff_of(cwd: &Path, base: &str, head: &str) -> Result<(String, Vec<String>, String), String> {
    let range = format!("{base}...{head}");
    let git = |args: &[&str]| -> Result<String, String> {
        let mut a = vec!["-c", "core.quotePath=false", "diff", "--no-renames"];
        a.extend_from_slice(args);
        a.push(&range);
        match crate::ext::git::git(cwd, &a) {
            Ok(r) if r.ok() => Ok(r.stdout),
            Ok(r) => Err(format!("cannot get it (git diff failed: {})", r.why())),
            Err(f) => Err(format!("cannot get it ({})", f.msg)),
        }
    };
    let names: Vec<String> = git(&["--name-only", "-z"])?
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    let stat = git(&["--stat"])?;
    let short = |h: &str| h[..h.len().min(12)].to_string();
    Ok((format!("{base}...{}", short(head)), names, stat))
}

/// The last n lines of the log body (before the summary), and the summary (for display). Without a summary, only the last
/// n lines.
pub fn log_report(log: &Path, n: usize) -> String {
    let Ok(text) = fs::read_to_string(log) else {
        return String::new();
    };
    match text.rfind(&format!("\n{SUMMARY_MARK}")) {
        Some(i) => format!(
            "{}\n\n{}",
            workers::tail(&text[..i], n),
            text[i + 1..].trim_end()
        ),
        None => workers::tail(&text, n),
    }
}

/// Only the summary of the log (None without one).
pub fn log_summary(log: &Path) -> Option<String> {
    let text = fs::read_to_string(log).ok()?;
    let i = text.rfind(&format!("\n{SUMMARY_MARK}"))?;
    Some(text[i + 1..].trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(verify: &str) -> records::TaskRow {
        records::TaskRow {
            job: "r".into(),
            task: verify.into(),
            wave: None,
            verify: verify.into(),
            setup: None,
            review: false,
            allow: None,
            worker: None,
            wt: None,
            branch: None,
            verify_rc: None,
            rework: 0,
            merged_at: None,
            removed_at: None,
        }
    }

    fn rc(cmd: &str) -> i32 {
        std::process::Command::new("/bin/sh")
            .env_clear()
            .arg("-c")
            .arg(cmd)
            .status()
            .unwrap()
            .code()
            .unwrap()
    }

    /// A failure of an earlier task (or verify_full) is not dropped by a ; or || in a later task's VERIFY, nor when a VERIFY
    /// with set -o fails.
    #[test]
    fn earlier_failure_is_not_swallowed() {
        for (first, second) in [
            ("false", "true; true"),
            ("false", "false || true"),
            ("false", "false || false; true"),
            ("set -o pipefail; false | true", "true; true"),
        ] {
            let tasks = [task(first), task(second)];
            for full in [None, Some("true")] {
                let cmd = integration_cmd(full, &tasks).unwrap();
                assert_ne!(rc(&cmd), 0, "{cmd}");
            }
        }
        let cmd = integration_cmd(Some("false"), &[task("true; true")]).unwrap();
        assert_ne!(rc(&cmd), 0, "{cmd}");
        let ok = integration_cmd(Some("true"), &[task("true"), task("true; true")]).unwrap();
        assert_eq!(rc(&ok), 0, "{ok}");
    }

    /// A VERIFY that ends with a `#` comment keeps its closing parenthesis and runs with its meaning.
    #[test]
    fn trailing_comment_keeps_meaning() {
        let tasks = [task("true # x"), task("true")];
        for full in [None, Some("true # y")] {
            let cmd = integration_cmd(full, &tasks).unwrap();
            assert_eq!(rc(&cmd), 0, "{cmd}");
        }
    }
}
