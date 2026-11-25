//! The setup every subcommand shares: open the ledger, decide the context and the role, parse the arguments, read the
//! body from stdin. Used by cli and by the subcommands below it (ask, queue, worker, …).

use std::collections::HashMap;
use std::io::Read;

use crate::context::{self, Binding, Ctx, Role};
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::ledger::Ledger;
use crate::lifecycle;
use crate::message::{self, BODY_MAX};
use crate::names::BIN;

pub(crate) fn open(env: &Env) -> Res<Ledger> {
    Ledger::open(&env.state_root()?)
}

pub(crate) fn open_ctx(env: &Env) -> Res<(Ledger, Ctx)> {
    let mut l = open(env)?;
    let ctx = l.read(|tx| context::resolve(tx, env))?;
    // on any call of a lead with a bound session, and only while starting. A full disk does not stop the reading
    // commands; the next call writes it again
    if ctx.role == Some(Role::Lead)
        && ctx.binding == Binding::Bound
        && let Some(job) = ctx.job.as_deref()
        && l.read(|tx| message::get_job(tx, job))?
            .is_some_and(|r| r.state == crate::records::JobState::Starting)
    {
        match l.write(|tx| lifecycle::touch_t2(tx, &ctx)) {
            Ok(true) => eprintln!("{BIN}: first call: starting → active"),
            Ok(false) => {}
            Err(f) if f.code == Code::Full => {}
            Err(f) => return Err(f),
        }
    }
    Ok((l, ctx))
}

pub(crate) struct Args {
    pub(crate) pos: Vec<String>,
    pub(crate) flags: HashMap<String, Option<String>>,
    /// Every value of an option that takes values, repeats included, in order. `flags` keeps only the last one.
    pub(crate) multi: HashMap<String, Vec<String>>,
}

impl Args {
    pub(crate) fn parse(
        args: &[String],
        with_value: &[&str],
        boolean: &[&str],
        usage: &str,
    ) -> Res<Args> {
        let mut pos = Vec::new();
        let mut flags = HashMap::new();
        let mut multi: HashMap<String, Vec<String>> = HashMap::new();
        // a command that takes `--json` prints the failure JSON, also for a parse failure (the exit calls
        // [`crate::jsonout::print_fail`])
        if boolean.contains(&"json") && args.iter().any(|a| a == "--json") {
            crate::jsonout::mark_asked();
        }
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if let Some(name) = a.strip_prefix("--") {
                let (name, inline) = match name.split_once('=') {
                    Some((n, v)) => (n, Some(v.to_string())),
                    None => (name, None),
                };
                if with_value.contains(&name) {
                    let v = match inline {
                        Some(v) => v,
                        None => it.next().cloned().ok_or_else(|| {
                            Fail::usage(format!("--{name} has no value"), usage.to_string())
                        })?,
                    };
                    multi.entry(name.to_string()).or_default().push(v.clone());
                    flags.insert(name.to_string(), Some(v));
                } else if boolean.contains(&name) && inline.is_none() {
                    flags.insert(name.to_string(), None);
                } else {
                    return Err(Fail::usage(
                        format!("unknown option: {a}"),
                        usage.to_string(),
                    ));
                }
            } else {
                pos.push(a.clone());
            }
        }
        Ok(Args { pos, flags, multi })
    }

    pub(crate) fn has(&self, k: &str) -> bool {
        self.flags.contains_key(k)
    }

    pub(crate) fn val(&self, k: &str) -> Option<&str> {
        self.flags.get(k).and_then(|v| v.as_deref())
    }

    pub(crate) fn vals(&self, k: &str) -> &[String] {
        self.multi.get(k).map(Vec::as_slice).unwrap_or_default()
    }
}

pub(crate) fn no_args(rest: &[String], usage: &str) -> Res<()> {
    if let Some(a) = rest.first() {
        return Err(Fail::usage(
            format!("extra argument: {a}"),
            usage.to_string(),
        ));
    }
    Ok(())
}

/// Whether stdin can give a body: a pipe (FIFO), a regular file or /dev/null (they reach EOF; /dev/null is empty,
/// so no body). A terminal, a socket or another device may never reach EOF: Claude Code's Bash passes a socket
/// that it never closes, so reading it would wait forever.
fn stdin_readable() -> bool {
    use std::os::fd::AsFd as _;
    use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
    let Ok(meta) = std::io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map(std::fs::File::from)
        .and_then(|f| f.metadata())
    else {
        return false;
    };
    let t = meta.file_type();
    t.is_fifo()
        || t.is_file()
        || (t.is_char_device()
            && std::fs::metadata("/dev/null").is_ok_and(|n| n.rdev() == meta.rdev()))
}

/// Reads the body from stdin (only from a pipe or a file; else usage without reading).
pub(crate) fn read_body() -> Res<String> {
    if !stdin_readable() {
        return Err(Fail::usage(
            "no body (stdin is not a pipe or a file)",
            "pipe the body in or redirect a file (e.g. cat body.md | ... or ... < body.md)",
        ));
    }
    let mut buf = Vec::new();
    std::io::stdin()
        .lock()
        .take(BODY_MAX as u64 + 1)
        .read_to_end(&mut buf)?;
    if buf.len() > BODY_MAX {
        return Err(Fail::new(
            Code::TooLarge,
            format!("the body is over the limit of {BODY_MAX} bytes"),
            "put long content in a file and write its path in the body",
        ));
    }
    String::from_utf8(buf).map_err(|_| Fail::usage("the body is not UTF-8", "pass a UTF-8 body"))
}

/// Reads the body from stdin (None when stdin is not a pipe or a file, or the body is empty).
pub(crate) fn read_body_opt() -> Res<Option<String>> {
    if !stdin_readable() {
        return Ok(None);
    }
    let b = read_body()?;
    Ok(if b.trim().is_empty() { None } else { Some(b) })
}

/// The arguments of commands that take only `--full` (inbox, next). By default only the lines needed to decide; `--full`
/// adds the routine lines.
pub(crate) fn full_only(rest: &[String], usage: &str) -> Res<bool> {
    let a = Args::parse(rest, &[], &["full"], usage)?;
    no_args(&a.pos, usage)?;
    Ok(a.has("full"))
}
