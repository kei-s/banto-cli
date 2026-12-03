//! VERIFY slots: how many heavy checks run at once on the whole machine.
//!
//! - A slot is the flock of `locks/verify-slot-<n>` under the state root (n in 1..=verify_slots; `[limits] verify_slots`,
//!   `BANTO_VERIFY_SLOTS`). The OS frees it when the holder and the commands it started have ended. The holder writes
//!   one line about itself in it (`<job>/<task> (verify)` and so on)
//! - `bnt verify`, `verify --integration` and `sync` run in a child (`__verify-run`) that takes one slot first (jobs of
//!   kind scratch take none). Without a free slot nothing runs and the exit is 16 ([`crate::verify`]). The order comes
//!   from the queue and its reservations ([`crate::slotq`])
//! - `bnt slot -- <command…>` waits in the queue; at its turn it takes a slot, runs the command and returns its exit
//!   code. The wait has a limit (`BANTO_SLOT_WAIT_MS`, 100 seconds by default); past it the exit is 16 and the seat is
//!   kept
//! - 0 slots (the default) means no limit ([`unlimited`]): verify, sync, `bnt slot` and wait run or return at once,
//!   without slots, queue or reservations
//! - A worker's `bnt slot` (in the context of its own task) passes the command the base to compare with and the phase
//!   ([`verify::verify_env`], the same values as the lead's `bnt verify <task>`). When the command is the brief's VERIFY
//!   itself, run from the top of the worktree at a clean HEAD, it is written in the ledger as one run, the same as
//!   `bnt verify` ([`verify::run_in`]; the output goes to `reports/<task>.verify.log` and is then copied to stdout). The
//!   lead's `bnt verify <task>` does not run a pass of the same HEAD again
//! - A peek ([`busy`], `verify::is_running`) takes the lock for a moment and lets it go. The taker ([`try_take`]) retries
//!   for a short time, so that it does not mistake a peek for a busy slot
//! - The commands the holder starts inherit the slot's fd ([`sys::pass_to_children`]). They run in their own session, so
//!   when the holder is killed they run on; the slot stays taken until they end too

use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::context::Role;
use crate::ctx::{Args, no_args, open_ctx};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::ledger::Ledger;
use crate::names::{self, BIN};
use crate::records;
use crate::sys;
use crate::verify;
use crate::workers;

/// The default limit of how long `bnt slot` waits for a free slot (inside the 2-minute limit of the Bash tool;
/// `BANTO_SLOT_WAIT_MS`).
pub const SLOT_WAIT_MS: u64 = 100_000;
/// How many times and how often to retry. A peek holds the lock only for a moment; this is long enough even when load
/// stops a peek halfway.
const RETRY: u32 = 10;
const RETRY_GAP: Duration = Duration::from_millis(20);
/// How often `bnt slot` looks at its place in the queue.
const QUEUE_POLL: Duration = Duration::from_millis(100);

pub fn slot_path(root: &Path, n: u32) -> PathBuf {
    root.join(names::LOCKS_DIR)
        .join(format!("{}{n}", names::VERIFY_SLOT_PREFIX))
}

/// A held slot (freed when dropped).
#[derive(Debug)]
pub struct Held {
    _f: File,
}

/// Takes one slot without waiting; None when none is free.
pub fn try_take(root: &Path, slots: u32, holder: &str) -> Res<Option<Held>> {
    for i in 0..RETRY {
        for n in 1..=slots.max(1) {
            let mut f = sys::open_lock(&slot_path(root, n))?;
            if sys::try_lock(&f)? {
                // the holder's line (status shows it; the slot is held even when it cannot be written)
                let _ = f.set_len(0);
                let _ = f.write_all(format!("{holder}\n").as_bytes());
                return Ok(Some(Held {
                    _f: sys::pass_to_children(&f)?,
                }));
            }
        }
        if i + 1 < RETRY {
            std::thread::sleep(RETRY_GAP);
        }
    }
    Ok(None)
}

/// The slots in use (number and holder line).
pub fn busy(root: &Path, slots: u32) -> Res<Vec<(u32, String)>> {
    let mut v = Vec::new();
    for n in 1..=slots.max(1) {
        let p = slot_path(root, n);
        let Ok(f) = File::options().write(true).read(true).open(&p) else {
            continue;
        };
        match f.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => {
                let who = fs::read_to_string(&p).unwrap_or_default();
                v.push((n, who.trim().to_string()));
            }
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    Ok(v)
}

/// Whether the slot count means no limit (0): then no slots, queue or reservations are used.
pub fn unlimited(slots: u32) -> bool {
    slots == 0
}

/// The slot usage line (`VERIFY slots 1/1 in use (<job>/<task> (verify))`, or `VERIFY slots unlimited`).
pub fn usage_line(root: &Path, slots: u32) -> Res<String> {
    if unlimited(slots) {
        return Ok("VERIFY slots: unlimited".to_string());
    }
    let b = busy(root, slots)?;
    let who: Vec<&str> = b
        .iter()
        .map(|(_, w)| w.as_str())
        .filter(|w| !w.is_empty())
        .collect();
    let tail = if who.is_empty() {
        String::new()
    } else {
        format!(" ({})", who.join(", "))
    };
    Ok(format!(
        "VERIFY slots: {}/{} in use{tail}{}",
        b.len(),
        slots.max(1),
        crate::slotq::summary(root)?
    ))
}

/// The slot count of the whole machine (config).
pub fn slots_of(env: &Env) -> u32 {
    Config::load(env).verify_slots(env)
}

/// The command that runs VERIFY under a slot (`bnt slot -- <VERIFY>`). A VERIFY with shell symbols (`&&`, `;`, `|`, …)
/// is put in single quotes; without them the part after the symbol would run outside the slot.
pub fn slot_cmd(verify: &str) -> String {
    format!("{BIN} slot -- {}", slot_arg(verify))
}

/// The VERIFY that goes after `bnt slot --` (in single quotes when it has shell symbols; shared by [`slot_cmd`] and the
/// report step).
pub fn slot_arg(verify: &str) -> String {
    let plain = !verify.is_empty()
        && verify
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " -_./=:+,@%".contains(c));
    if plain {
        verify.to_string()
    } else {
        format!("'{}'", verify.replace('\'', r"'\''"))
    }
}

// ---------------------------------------------------------------- bnt slot

static GOT_SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_signal(sig: libc::c_int) {
    GOT_SIGNAL.store(sig, Ordering::SeqCst);
}

/// On TERM, INT or HUP only set a mark, so that the child's group is stopped before the end.
pub(crate) fn catch_signals() {
    for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: the handler only sets a mark, which is async-signal-safe
        unsafe {
            libc::signal(s, on_signal as *const () as libc::sighandler_t);
        }
    }
}

pub(crate) fn got_signal() -> Option<i32> {
    match GOT_SIGNAL.load(Ordering::SeqCst) {
        0 => None,
        s => Some(s),
    }
}

fn signal_fail(sig: i32, ran: bool) -> Fail {
    Fail::new(
        Code::from_status(128 + sig),
        format!(
            "got signal {sig} ({})",
            if ran {
                "stopped the command's group"
            } else {
                "the command was not run"
            }
        ),
        format!("to run it again, the same {BIN} slot -- … again"),
    )
}

/// The holder line (the job and task of the context, when there are).
fn holder_of(env: &Env, cmd: &str) -> String {
    let short: String = cmd.chars().take(40).collect();
    match (env.banto("JOB"), env.banto("TASK")) {
        (Some(r), Some(t)) => format!("{r}/{t} (slot)"),
        (Some(r), None) => format!("{r} (slot)"),
        _ => format!("{BIN} slot: {short}"),
    }
}

/// The line `bnt slot` writes on stderr when the command ends (exit code and command; a signal is 128+number, a timeout
/// [`verify::RC_TIMEOUT`]). `bnt report --verify-log` reads it with [`parse_exit_line`].
pub fn exit_line(code: i32, cmd: &str) -> String {
    format!("{BIN} slot: exit {code} ({cmd})")
}

/// (exit code, command) when the line is an [`exit_line`].
pub fn parse_exit_line(line: &str) -> Option<(i32, String)> {
    let rest = line.trim().strip_prefix(&format!("{BIN} slot: exit "))?;
    // also reads the old form with full-width parentheses
    let (num, cmd) = match rest.split_once(" (") {
        Some((n, c)) => (n, c.strip_suffix(')').unwrap_or(c)),
        None => match rest.split_once('（') {
            Some((n, c)) => (n, c.strip_suffix('）').unwrap_or(c)),
            None => (rest, ""),
        },
    };
    Some((num.trim().parse().ok()?, cmd.to_string()))
}

pub fn cmd_slot(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!("{BIN} slot [--timeout <seconds>] -- <command…>");
    let Some(sep) = rest.iter().position(|a| a == "--") else {
        return Err(Fail::usage("put -- before the command", usage));
    };
    let a = Args::parse(&rest[..sep], &["timeout"], &[], &usage)?;
    no_args(&a.pos, &usage)?;
    let cmd = rest[sep + 1..].join(" ");
    if cmd.trim().is_empty() {
        return Err(Fail::usage("no command after --", usage));
    }
    let timeout = Duration::from_secs(match a.val("timeout") {
        Some(t) => t
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| Fail::usage("--timeout takes seconds, 1 or more", usage.clone()))?,
        None => verify::TIMEOUT_S,
    });
    let root = env.state_root()?;
    let slots = slots_of(env);
    let wait_max = Duration::from_millis(
        env.banto("SLOT_WAIT_MS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(SLOT_WAIT_MS),
    );
    catch_signals();
    let holder = holder_of(env, &cmd);
    // the worker's context (its own task). When it cannot be read, run without context (like a `bnt slot` of anyone else)
    let mut worker = worker_of(env);
    // no limit (0 slots): run at once, without queue or reservation
    let _held = if unlimited(slots) {
        None
    } else {
        Some(wait_turn(&root, slots, env, &holder, wait_max)?)
    };
    if let Some(d) = &mut worker
        && let Some(plan) = d.plan(&cmd, timeout.as_secs())?
        && let Some(r) = run_recorded(env, d, &plan, &cmd)?
    {
        return r;
    }
    let vars = worker.map(|d| d.vars).unwrap_or_default();
    run_cmd(env, &cmd, timeout, &vars)
}

/// The context of a worker's `bnt slot` (its own task).
struct WorkerCtx {
    l: Ledger,
    actor: String,
    job: String,
    task: String,
    /// the brief's VERIFY
    verify: String,
    /// the task's worktree (None when there is none)
    wt: Option<PathBuf>,
    /// the base to compare with and the phase, added to the command (the same values as the lead's `bnt verify <task>`)
    vars: Vec<(String, String)>,
}

/// The task context when bound in the worker role (None for another role or when it cannot be read).
fn worker_of(env: &Env) -> Option<WorkerCtx> {
    if env.banto("ROLE") != Some("worker") {
        return None;
    }
    let (mut l, ctx) = open_ctx(env).ok()?;
    let Ok(Role::Worker(task)) =
        ctx.require_role(&[crate::context::RoleKind::Worker], &format!("{BIN} slot"))
    else {
        return None;
    };
    let task = task.clone();
    let job = ctx.job_name().ok()?.to_string();
    let rq = l.read(|tx| records::get_job_full(tx, &job)).ok()?;
    let t = l.read(|tx| records::get_task(tx, &job, &task)).ok()??;
    Some(WorkerCtx {
        actor: Role::Worker(task.clone()).addr(),
        vars: verify::verify_env(rq.as_ref(), &task),
        verify: t.verify,
        wt: t.wt.map(PathBuf::from).filter(|p| p.is_dir()),
        l,
        job,
        task,
    })
}

impl WorkerCtx {
    /// The form of one run for the ledger. Only when the command is the brief's VERIFY itself, the folder is the top of the
    /// worktree, the work tree is clean and no verify of the same task is running (otherwise None: it runs without writing).
    fn plan(&self, cmd: &str, timeout_s: u64) -> Res<Option<verify::Plan>> {
        let Some(wt) = &self.wt else {
            return Ok(None);
        };
        let here = std::env::current_dir()
            .ok()
            .and_then(|d| d.canonicalize().ok());
        if cmd != self.verify || here.is_none() || here != wt.canonicalize().ok() {
            return Ok(None);
        }
        let Some((head, true)) = workers::tree_state(wt) else {
            return Ok(None);
        };
        if verify::is_running(&self.l.root, &self.job, &self.task)? {
            return Ok(None);
        }
        Ok(Some(verify::Plan {
            job: self.job.clone(),
            task: self.task.clone(),
            cmd: cmd.to_string(),
            cwd: wt.clone(),
            head: Some(head),
            timeout_s,
            step: None,
        }))
    }
}

/// Runs it as one run of `bnt verify` and writes it in the ledger (bnt reads HEAD, cleanliness and the exit code). It
/// copies the output (the verify log) to stdout, writes the end line and returns the result. None when it could not run
/// it (the tree got dirty while it ran, or it met a verify of the same task); the caller then runs it without writing.
fn run_recorded(
    env: &Env,
    d: &mut WorkerCtx,
    plan: &verify::Plan,
    cmd: &str,
) -> Res<Option<Res<()>>> {
    let run = d.l.write(|tx| verify::start_tx(tx, &d.actor, plan))?;
    verify::run_in(env, run, false, &got_signal)?;
    let Some(done) = d.l.read(|tx| verify::done_of(tx, &plan.job, run))? else {
        return Ok(None);
    };
    if done.busy || done.dirty {
        return Ok(None);
    }
    let log = verify::log_path(&d.l.root, &plan.job, &plan.task);
    if let Ok(b) = fs::read(&log) {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(&b);
        let _ = out.flush();
    }
    if let Some(sig) = got_signal() {
        return Ok(Some(Err(signal_fail(sig, true))));
    }
    let Some(rc) = done.rc else {
        return Ok(Some(Err(Fail::new(
            Code::External,
            format!("cannot start the command (log {})", log.display()),
            format!("check {}", names::env_var("SHELL")),
        ))));
    };
    let rc = i32::try_from(rc).unwrap_or(1);
    eprintln!("{}", exit_line(rc, cmd));
    if done.timed_out {
        return Ok(Some(Err(timeout_fail(plan.timeout_s))));
    }
    Ok(Some(rc_result(rc)))
}

fn timeout_fail(secs: u64) -> Fail {
    Fail::new(
        Code::from_exit(verify::RC_TIMEOUT),
        format!("timed out ({secs} seconds): stopped the command's group"),
        format!("to raise the limit, {BIN} slot --timeout <seconds> -- …"),
    )
}

fn rc_result(n: i32) -> Res<()> {
    match n {
        0 => Ok(()),
        n => Err(Fail::new(
            Code::from_status(n),
            format!("the command ended with exit {n} ({BIN} slot)"),
            "read the output and fix it",
        )),
    }
}

/// Waits in the queue and takes a slot at its turn (limit `wait_max`; past it exit 16, on a signal 128+number).
fn wait_turn(root: &Path, slots: u32, env: &Env, holder: &str, wait_max: Duration) -> Res<Held> {
    let start = Instant::now();
    let mut said = false;
    // wait in the queue and take a slot at the turn. On return the seat is kept (dropping it keeps it)
    let mut seat = crate::slotq::Seat::join(
        root,
        slots,
        crate::slotq::Times::of(env),
        holder,
        crate::slotq::Kind::Slot,
    )?;
    loop {
        if let Some(sig) = got_signal() {
            // a waiter stopped by a signal does not run again, so it leaves the queue without keeping the seat
            seat.leave();
            return Err(signal_fail(sig, false));
        }
        if let Some(h) = seat.take()? {
            return Ok(h);
        }
        let line = usage_line(root, slots)?;
        if start.elapsed() >= wait_max {
            return Err(Fail::new(
                Code::Later,
                format!(
                    "no VERIFY slot came in {} seconds ({line}). The command was not run",
                    wait_max.as_secs()
                ),
                format!(
                    "the same {BIN} slot -- … again (the queue seat is kept for {} seconds; run again to wait from the same place. Queue: {BIN} status)",
                    seat.keep_secs()
                ),
            ));
        }
        if !said {
            said = true;
            eprintln!(
                "{BIN}: {line}. Waiting in the slot queue (limit {} seconds)",
                wait_max.as_secs()
            );
            // for tests: a mark that it began to wait (only with `BANTO_DEV=1`; a write failure is ignored)
            if env.dev_enabled()
                && let Some(p) = env.banto("DEV_SLOT_READY")
            {
                let _ = fs::write(p, std::process::id().to_string());
            }
        }
        std::thread::sleep(QUEUE_POLL);
    }
}

/// Runs the command and returns its exit code (on a timeout or a signal the whole group is stopped).
fn run_cmd(env: &Env, cmd: &str, timeout: Duration, vars: &[(String, String)]) -> Res<()> {
    let sh = crate::shell::of(env);
    let mut c = Command::new(&sh);
    // as for VERIFY: no role, binding or terminal, so that a bnt inside the command does not write in the ledger as the
    // worker
    for (k, _) in env.iter() {
        if workers::is_context_var(k) {
            c.env_remove(k);
        }
    }
    // in a worker's context: the base to compare with and the phase (the same values as the lead's verify)
    for (k, v) in vars {
        c.env(k, v);
    }
    // as for VERIFY: turn off cargo's incremental builds, only when the caller's folder has a Cargo.toml (unless the config
    // says otherwise)
    let inc = match std::env::current_dir() {
        Ok(d) => crate::config::cargo_incremental_for_child_in(env, &d),
        Err(_) => crate::config::cargo_incremental_for_child(env),
    };
    if let Some(v) = inc {
        c.env(names::CARGO_INCREMENTAL_VAR, v);
    }
    // as for VERIFY: with `set +m` and a new session, grandchildren stay in the shell's group (a timeout or a signal stops
    // the whole group)
    crate::sys::new_session(&mut c);
    let mut child = c
        .args(["-lic", &format!("set +m\n{cmd}")])
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| {
            Fail::new(
                Code::External,
                format!("cannot start {sh}: {e}"),
                format!("check {}", names::env_var("SHELL")),
            )
        })?;
    let started = Instant::now();
    let st = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if let Some(sig) = got_signal() {
            crate::sys::stop_tree(&mut child);
            return Err(signal_fail(sig, true));
        }
        if started.elapsed() > timeout {
            crate::sys::stop_tree(&mut child);
            eprintln!("{}", exit_line(i32::from(verify::RC_TIMEOUT), cmd));
            return Err(timeout_fail(timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    use std::os::unix::process::ExitStatusExt as _;
    // the end line (`bnt report --verify-log` reads the exit code and the command from the log)
    if let Some(n) = st.code().or_else(|| st.signal().map(|s| 128 + s)) {
        eprintln!("{}", exit_line(n, cmd));
    }
    match (st.code(), st.signal()) {
        (Some(n), _) => rc_result(n),
        (None, Some(s)) => Err(Fail::new(
            Code::from_status(128 + s),
            format!("the command ended with signal {s} ({BIN} slot)"),
            "read the output and fix it",
        )),
        (None, None) => Err(Fail::internal("cannot tell how the command ended")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_cmd_quotes_only_shell_syntax() {
        assert_eq!(slot_cmd("mise run ci"), "bnt slot -- mise run ci");
        assert_eq!(
            slot_cmd("cargo test && cargo clippy"),
            "bnt slot -- 'cargo test && cargo clippy'"
        );
        assert_eq!(slot_cmd("echo 'a'"), r"bnt slot -- 'echo '\''a'\'''");
    }
}
