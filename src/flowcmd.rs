//! The entries of `bnt merge`, `bnt cleanup`, `bnt pr` and `bnt automerge` (arguments and output); the work is in
//! `src/flow.rs`.

use std::path::PathBuf;

use crate::ctx::{Args, no_args, open_ctx};
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::flow::{self, Merged, Pick};
use crate::ground::Off;
use crate::names::{BIN, NEXT_MARK};
use crate::sync;
use crate::workers;

/// The arguments of `bnt merge`, parsed once.
enum MergeArgs {
    /// `bnt merge <task>`: the task's verified head into the integration branch
    Task(String),
    /// `bnt merge --to-base`: the integration branch into base (a repo without a remote)
    ToBase,
}

impl MergeArgs {
    fn parse(rest: &[String]) -> Res<MergeArgs> {
        let usage = format!("{BIN} merge <task> | --to-base");
        let a = Args::parse(rest, &[], &["to-base"], &usage)?;
        if a.has("to-base") {
            no_args(&a.pos, &usage)?;
            return Ok(MergeArgs::ToBase);
        }
        let [task] = a.pos.as_slice() else {
            return Err(Fail::usage("give one task", usage));
        };
        Ok(MergeArgs::Task(task.clone()))
    }
}

pub fn cmd_merge(rest: &[String], env: &Env) -> Res<()> {
    let task = match MergeArgs::parse(rest)? {
        MergeArgs::ToBase => return merge_to_base(env),
        MergeArgs::Task(t) => t,
    };
    let task = task.as_str();
    let (mut l, ctx) = open_ctx(env)?;
    let (m, branch, iwt, swept) = flow::merge(&mut l, &ctx, task)?;
    match m {
        Merged::New(h) => println!(
            "Merged: {branch} → integration ({}, head {})",
            iwt.display(),
            flow::short(&h)
        ),
        Merged::Already => println!("Already merged: {branch} (in the integration branch)"),
        Merged::NoGit { already } => {
            println!(
                "{}: task {task} (no integration: repo {} is not a git repo; recorded as verified in the ledger)",
                if already {
                    "Already recorded"
                } else {
                    "Recorded"
                },
                iwt.display()
            );
            println!(
                "{NEXT_MARK}{BIN} merge the other tasks too. When all are done, {BIN} next (no verify --integration, sync, pr, automerge or install; go straight to final)"
            );
            return Ok(());
        }
    }
    if let Some(s) = swept {
        println!("{}", s.line());
    }
    println!(
        "{NEXT_MARK}merge the other tasks, then {BIN} verify --integration. Clean up with {BIN} cleanup {task}"
    );
    Ok(())
}

/// `bnt merge --to-base`: for a repo with no remote, merges the integration branch into base with --no-ff.
fn merge_to_base(env: &Env) -> Res<()> {
    let (mut l, ctx) = open_ctx(env)?;
    let o = flow::merge_to_base(&mut l, env, &ctx)?;
    match (&o.merge, o.already) {
        (Some(m), false) => println!(
            "Merged into base: {} → {} ({}, merge commit {}, integration head {})",
            o.branch,
            o.base,
            o.wt.display(),
            flow::short(m),
            flow::short(&o.head)
        ),
        _ => println!(
            "Already merged into base: {} is in {} (integration head {})",
            o.branch,
            o.base,
            flow::short(&o.head)
        ),
    }
    println!(
        "{NEXT_MARK}{BIN} cleanup --merged → cat notice.md | {BIN} finish done --result success (no push or PR)"
    );
    Ok(())
}

/// The arguments of `bnt cleanup`, parsed once.
enum CleanupArgs {
    /// `--sweep-done`: the build output in the workspaces of closed jobs
    SweepDone,
    /// `--stray`: the terminals of tasks that are gone
    Stray,
    /// tasks by name, `--merged` or `--discard [<task>…]`
    Pick(Pick),
}

impl CleanupArgs {
    fn parse(rest: &[String]) -> Res<CleanupArgs> {
        let usage = format!(
            "{BIN} cleanup <task>… | --merged | --discard [<task>…] | --stray | --sweep-done"
        );
        let a = Args::parse(
            rest,
            &[],
            &["merged", "discard", "stray", "sweep-done"],
            &usage,
        )?;
        if a.has("sweep-done") {
            if a.has("merged") || a.has("discard") || a.has("stray") || !a.pos.is_empty() {
                return Err(Fail::usage(
                    "--sweep-done takes no task, --merged, --discard or --stray",
                    usage,
                ));
            }
            return Ok(CleanupArgs::SweepDone);
        }
        if a.has("stray") {
            if a.has("merged") || a.has("discard") || !a.pos.is_empty() {
                return Err(Fail::usage(
                    "--stray takes no task, --merged or --discard",
                    usage,
                ));
            }
            return Ok(CleanupArgs::Stray);
        }
        let pick = match (a.has("merged"), a.has("discard"), a.pos.is_empty()) {
            (true, true, _) => {
                return Err(Fail::usage("give --merged or --discard, not both", usage));
            }
            (true, false, true) => Pick::Merged,
            (true, false, false) => return Err(Fail::usage("--merged takes no task", usage)),
            (false, true, _) => Pick::Discard(a.pos),
            (false, false, false) => Pick::Tasks(a.pos),
            (false, false, true) => {
                return Err(Fail::usage("give a task, --merged or --discard", usage));
            }
        };
        Ok(CleanupArgs::Pick(pick))
    }
}

pub fn cmd_cleanup(rest: &[String], env: &Env) -> Res<()> {
    let pick = match CleanupArgs::parse(rest)? {
        CleanupArgs::SweepDone => return cleanup_sweep_done(env),
        CleanupArgs::Stray => return cleanup_stray(env),
        CleanupArgs::Pick(p) => p,
    };
    let (mut l, ctx) = open_ctx(env)?;
    let done = flow::cleanup(&mut l, env, &ctx, &pick)?;
    if done.is_empty() {
        println!("Nothing to clean up");
    } else {
        println!("Cleaned up: {}", done.len());
        for c in &done {
            for line in &c.lines {
                println!("{line}");
            }
            if c.lines.is_empty() {
                println!("{}: ledger only (no worktree or branch)", c.task);
            }
        }
    }
    println!(
        "{NEXT_MARK}nothing to do (the integration worktree is kept; it goes after the PR and finish)"
    );
    Ok(())
}

/// `bnt cleanup --sweep-done`.
fn cleanup_sweep_done(env: &Env) -> Res<()> {
    let (mut l, ctx) = open_ctx(env)?;
    let done = flow::sweep_done(&mut l, env, &ctx)?;
    let bytes: u64 = done.iter().map(|r| r.swept.bytes).sum();
    let dirs: usize = done.iter().map(|r| r.swept.dirs).sum();
    if dirs == 0 {
        println!("No build output to remove in the workspaces of closed jobs");
    } else {
        println!(
            "Cleaned up: {dirs} build output dirs in the workspaces of closed jobs (about {} MB)",
            flow::mb(bytes)
        );
    }
    for r in &done {
        let mut line = format!(
            "{}: {} dirs (about {} MB)",
            r.job,
            r.swept.dirs,
            flow::mb(r.swept.bytes)
        );
        for n in &r.swept.notes {
            line.push_str(&format!(". Note: {n}"));
        }
        println!("{line}");
    }
    println!(
        "{NEXT_MARK}nothing to do (worktrees, branches, the ledger and reports are kept; workspaces of active jobs are not touched)"
    );
    Ok(())
}

/// `bnt cleanup --stray`.
fn cleanup_stray(env: &Env) -> Res<()> {
    let (mut l, ctx) = open_ctx(env)?;
    let done = workers::cleanup_stray(&mut l, env, &ctx)?;
    if done.is_empty() {
        println!("No stray terminals");
    } else {
        println!("Cleaned up: {} stray terminals", done.len());
        for x in &done {
            println!(
                "{}: stopped and removed (job {}, task {}, {})",
                x.term, x.job, x.task, x.role
            );
        }
    }
    println!(
        "{NEXT_MARK}nothing to do (worktrees and branches are kept. If not needed, reopen the job and ask the lead to clean up)"
    );
    Ok(())
}

/// Step 2 of finish: stops and removes the worker and reviewer terminals of the job, and prints it. A failure does not
/// stop finish.
pub fn print_stop_workers(l: &mut crate::ledger::Ledger, env: &Env, job: &str) {
    match workers::stop_workers(l, env, workers::Scope::Job(job), "finish") {
        Ok(v) => {
            for s in v {
                println!("Stopped: {} (task {}, {})", s.term, s.task, s.role);
            }
        }
        Err(f) => println!(
            "Note: cannot stop the worker and reviewer terminals ({})",
            f.msg
        ),
    }
}

/// Prints the cleanup after finish (`flow::finish_sweep`). A failure does not stop finish.
pub fn print_finish_sweep(l: &mut crate::ledger::Ledger, env: &Env, job: &str) {
    match flow::finish_sweep(l, env, job) {
        Ok(s) => {
            for line in s.lines() {
                println!("{line}");
            }
        }
        Err(f) => println!(
            "Note: cleanup stopped partway ({}). Remove the remaining worktrees and targets with {BIN} cleanup or by hand",
            f.msg
        ),
    }
}

/// The arguments of `bnt pr create`, parsed once.
struct PrCreateArgs {
    /// `--title`, not empty
    title: String,
    /// `--file` as given (made absolute against the caller's cwd before use)
    file: String,
}

impl PrCreateArgs {
    fn parse(rest: &[String]) -> Res<PrCreateArgs> {
        let usage = format!("{BIN} pr create --title <title> --file <body-file>");
        let Some(sub) = rest.first().map(String::as_str) else {
            return Err(Fail::usage("no pr subcommand", usage));
        };
        if sub != "create" {
            return Err(Fail::usage(format!("unknown pr subcommand: {sub}"), usage));
        }
        let a = Args::parse(&rest[1..], &["title", "file"], &[], &usage)?;
        no_args(&a.pos, &usage)?;
        let (Some(title), Some(file)) = (a.val("title"), a.val("file")) else {
            return Err(Fail::usage("--title and --file are required", usage));
        };
        if title.trim().is_empty() {
            return Err(Fail::usage("--title is empty", usage));
        }
        Ok(PrCreateArgs {
            title: title.to_string(),
            file: file.to_string(),
        })
    }
}

pub fn cmd_pr(rest: &[String], env: &Env) -> Res<()> {
    let PrCreateArgs { title, file } = PrCreateArgs::parse(rest)?;
    let (mut l, ctx) = open_ctx(env)?;
    // gh runs in the integration worktree, so a relative path is made absolute against the caller's cwd first
    let file = std::path::absolute(PathBuf::from(&file)).map_err(|e| {
        Fail::usage(
            format!("cannot make the body file path absolute: {file} ({e})"),
            "pass an absolute path to --file",
        )
    })?;
    let o = flow::pr_create(&mut l, env, &ctx, &title, &file)?;
    println!(
        "{}: {} (head {})",
        if o.created {
            "Created the PR"
        } else {
            "The PR exists (pushed)"
        },
        o.url,
        flow::short(&o.head)
    );
    if let Some(id) = o.info {
        println!("info {id} to the banto (PR: {})", o.url);
    }
    println!(
        "{NEXT_MARK}when the merge approval (--approve merge) comes, {BIN} automerge enable. Until then, {BIN} finish hold --result success"
    );
    Ok(())
}

/// The arguments of `bnt automerge`, parsed once.
enum AutomergeArgs {
    /// `enable [--method m]`: m is one of [`flow::METHODS`]
    Enable { method: Option<String> },
    /// `disable`
    Disable,
}

impl AutomergeArgs {
    fn parse(rest: &[String]) -> Res<AutomergeArgs> {
        let usage = format!("{BIN} automerge enable [--method merge|squash|rebase] | disable");
        let Some(sub) = rest.first().map(String::as_str) else {
            return Err(Fail::usage("give enable or disable", usage));
        };
        let a = Args::parse(&rest[1..], &["method"], &[], &usage)?;
        no_args(&a.pos, &usage)?;
        match sub {
            "enable" => {
                let method = a.val("method");
                if let Some(m) = method
                    && !flow::METHODS.iter().any(|(x, _)| *x == m)
                {
                    return Err(Fail::usage(format!("--method {m} is not allowed"), usage));
                }
                Ok(AutomergeArgs::Enable {
                    method: method.map(str::to_string),
                })
            }
            "disable" => {
                if a.has("method") {
                    return Err(Fail::usage("disable takes no --method", usage));
                }
                Ok(AutomergeArgs::Disable)
            }
            other => Err(Fail::usage(
                format!("unknown automerge subcommand: {other}"),
                usage,
            )),
        }
    }
}

pub fn cmd_automerge(rest: &[String], env: &Env) -> Res<()> {
    match AutomergeArgs::parse(rest)? {
        AutomergeArgs::Enable { method } => {
            let (mut l, ctx) = open_ctx(env)?;
            let o = flow::automerge_enable(&mut l, env, &ctx, method.as_deref())?;
            println!("{}", o.line);
            if o.way == flow::Way::Serial {
                if o.merged {
                    println!(
                        "Merged serially: PR {} (head {}, {}; GitHub showed it mergeable)",
                        o.number,
                        flow::short(&o.head),
                        o.method
                    );
                    println!("{NEXT_MARK}{BIN} next (install and cleanup after the merge)");
                } else {
                    println!(
                        "Queued for serial merge: PR {} (head {}, {}, GitHub shows: {})",
                        o.number,
                        flow::short(&o.head),
                        o.method,
                        o.waiting
                    );
                    println!(
                        "{NEXT_MARK}do not push. Wait: {} (when GitHub shows it mergeable, {BIN} next gives {BIN} automerge enable, which checks the approved head and merges)",
                        crate::wait::bg_step("--pr --message")
                    );
                }
                return Ok(());
            }
            println!(
                "Enabled auto-merge: PR {} (head {}, {})",
                o.number,
                flow::short(&o.head),
                o.method
            );
            if let Some(how) = &o.how {
                println!(
                    "Method: {} (the repo allows more than one, so bnt chose: {how}. To change it, {BIN} automerge disable, then pass --method)",
                    o.method
                );
            }
            println!(
                "{NEXT_MARK}do not push. {BIN} finish hold --result success (first line of the body: waiting for auto-merge). Do not wait with {BIN} wait --pr: while held, bnt watches the PR: on merged it reopens the job itself, and it wakes the banto on closed without merge, behind, conflict, a failed required check, auto-merge off or a ready PR that GitHub does not merge; the reopen brings you back to {BIN} next"
            );
            Ok(())
        }
        AutomergeArgs::Disable => {
            let (mut l, ctx) = open_ctx(env)?;
            let (n, off) = flow::automerge_disable(&mut l, env, &ctx)?;
            if let Off::Closed(state) = off {
                println!("PR {n} is already {state}: nothing to turn off");
                println!("{NEXT_MARK}{BIN} next");
                return Ok(());
            }
            println!("Disabled auto-merge (and the serial wait): PR {n}");
            println!("{NEXT_MARK}tell the banto why ({BIN} post info or the finish body)");
            Ok(())
        }
    }
}

pub fn cmd_sync(rest: &[String], env: &Env) -> Res<()> {
    let usage = format!("{BIN} sync");
    let a = Args::parse(rest, &[], &[], &usage)?;
    no_args(&a.pos, &usage)?;
    let (mut l, ctx) = open_ctx(env)?;
    let o = sync::sync(&mut l, env, &ctx)?;
    if o.up_to_date {
        println!(
            "Up to date: the integration branch has {} and there is nothing to push (head {})",
            o.upstream,
            flow::short(&o.head)
        );
        println!("{NEXT_MARK}nothing to do (before final, go on to final. {BIN} help pr)");
        return Ok(());
    }
    match &o.merged {
        Some(h) => println!(
            "Merged in: {} → integration (merge commit {})",
            o.upstream,
            flow::short(h)
        ),
        None => println!(
            "Already merged in (has {}, head {})",
            o.upstream,
            flow::short(&o.head)
        ),
    }
    if let Some(p) = &o.prepared {
        println!("{p}");
    }
    if let Some(v) = &o.verify {
        println!("{v}");
    }
    match &o.pushed {
        Some(url) => {
            println!("Pushed: head {} (PR {url})", flow::short(&o.head));
            match &o.automerge {
                Some(sync::AutoSync::Reenabled { pr, method, lines }) => {
                    println!(
                        "Disabled auto-merge, pushed and enabled it again: PR {pr} (head {}, {method})",
                        flow::short(&o.head)
                    );
                    for line in lines {
                        println!("{line}");
                    }
                    println!("{NEXT_MARK}go back to waiting for auto-merge ({BIN} next)");
                    return Ok(());
                }
                Some(sync::AutoSync::Refused { why }) => {
                    println!(
                        "Disabled auto-merge and pushed. The approval cannot carry over, so auto-merge stays off ({why})"
                    );
                    println!(
                        "{NEXT_MARK}at final, ask the banto again for merge approval at the current head {}. When the --approve merge answer comes, {BIN} automerge enable",
                        flow::short(&o.head)
                    );
                    return Ok(());
                }
                None => {}
            }
            if o.approved {
                println!(
                    "{NEXT_MARK}{BIN} automerge enable (merge is approved. If the change is only the merge-in, the approval carries over and the merged commits are listed; tell the banto with {BIN} post info. If it cannot carry over (exit 5), ask again at final)"
                );
            } else {
                println!(
                    "{NEXT_MARK}at final, ask the banto (again) for merge approval. When the --approve merge answer comes, {BIN} automerge enable"
                );
            }
        }
        None => println!(
            "{NEXT_MARK}no PR yet (not pushed). Push and create the PR with {BIN} pr create ({BIN} help pr)"
        ),
    }
    Ok(())
}
