//! `bnt ask-delete <path>… --why '<reason>'`: turns what a lead or a worker cannot delete under its permissions into a
//! request to the user to delete it. bnt deletes nothing. It makes each path absolute, checks that it exists and is not a
//! place that must not be deleted, measures its size, and posts a question to the banto (in the decisions format) with a
//! ```sh block of `rm -rf -- '<path>'` for the user to run in a terminal or through the banto (no leading `!`: in a shell
//! it would invert the exit code), and `ls -d -- '<path>'` to check that it is gone. The question is sent as the lead, so
//! the answer reaches the lead.

use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::context::Role;
use crate::ctx::{Args, open_ctx};
use crate::deliver::{self, Delivery};
use crate::env::Env;
use crate::error::{Fail, Res};
use crate::message::{self, Posted};
use crate::messageview::print_post;
use crate::names::{ASK_DELETE_CMD, ASK_DELETE_EVENT, ASK_DELETE_WHY_FLAG, BIN};
use crate::records;

/// One path to delete (absolute, with its size; None when it cannot be measured).
#[derive(Debug, Clone)]
pub struct Target {
    pub path: PathBuf,
    pub kib: Option<u64>,
}

fn usage() -> String {
    format!(
        "{BIN} {ASK_DELETE_CMD} <path>… --{ASK_DELETE_WHY_FLAG} '<reason>' (lead, worker. bnt deletes nothing. It builds a block for the user to run in a question to the banto)"
    )
}

pub fn cmd_ask_delete(rest: &[String], env: &Env) -> Res<()> {
    let usage = usage();
    let a = Args::parse(rest, &[ASK_DELETE_WHY_FLAG], &[], &usage)?;
    let why = a
        .val(ASK_DELETE_WHY_FLAG)
        .map(one_line)
        .filter(|w| !w.is_empty())
        .ok_or_else(|| {
            Fail::usage(
                format!("--{ASK_DELETE_WHY_FLAG} is missing or empty"),
                format!("run again with the reason as --{ASK_DELETE_WHY_FLAG} '<reason>'"),
            )
        })?;
    if a.pos.is_empty() {
        return Err(Fail::usage("no path to delete", usage));
    }
    let (mut l, ctx) = open_ctx(env)?;
    let role = ctx
        .require_role(
            &[
                crate::context::RoleKind::Lead,
                crate::context::RoleKind::Worker,
            ],
            &format!("{BIN} {ASK_DELETE_CMD}"),
        )?
        .clone();
    let job = ctx.job_name()?.to_string();
    let cwd = std::env::current_dir().map_err(|e| {
        Fail::usage(
            format!("cannot read the current folder: {e}"),
            "run it in a folder that exists",
        )
    })?;
    let repo = l
        .read(|tx| records::get_job_full(tx, &job))?
        .and_then(|r| r.repo)
        .map(PathBuf::from);
    let guard = Guard::new(env, repo.as_deref(), &cwd)?;
    // if any path is refused, nothing is posted (all are checked first)
    let mut paths = Vec::new();
    for p in &a.pos {
        let abs = absolute(&cwd, p)?;
        guard.check(&abs)?;
        if !paths.contains(&abs) {
            paths.push(abs);
        }
    }
    let targets = measure(&paths);
    let body = question_body(&job, &role, &why, &targets);
    let data = event_data(&role, &why, &targets);
    let mut r = l.write(|tx| {
        let r =
            message::post_as_lead(tx, &job, crate::message::MessageKind::Question, &body, None)?;
        if let Posted::New(id) = r.posted {
            let mut d = data.clone();
            d["message"] = json!(id);
            message::event(tx, Some(&job), &role.addr(), ASK_DELETE_EVENT, &d)?;
        }
        Ok(r)
    })?;
    let id = r.posted.id();
    r.notes.push(format!(
        "bnt deleted nothing. The user deletes (runs the rm -rf commands in the body of message {id}). The answer goes to the lead"
    ));
    r.next = match role {
        Role::Worker(_) => format!(
            "go on without deleting and write \"ask-delete: message {id}\" in ASSUMED of the report (the answer goes to the lead)"
        ),
        _ => format!("wait for the banto's answer (to message {id}). Do not delete it yourself"),
    };
    let d = deliver::deliver_posted(&mut l, env, id).unwrap_or_else(|f| {
        Delivery::Deferred(format!("failed to record the delivery: {}", f.msg))
    });
    print_post(&r, &d);
    match d.as_fail(&r.job, &r.recipient) {
        Some(f) => Err(f),
        None => Ok(()),
    }
}

/// Turns newlines and control characters into spaces (so the decisions format does not break).
fn one_line(s: &str) -> String {
    s.split(|c: char| c.is_control())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Makes an argument absolute. The last part is not followed (a symlink names the link itself, and `rm -rf` removes only
/// the link). The parent is resolved (`/tmp` → `/private/tmp` and the like), so the comparison with the refused places
/// holds.
fn absolute(cwd: &Path, arg: &str) -> Res<PathBuf> {
    if arg.chars().any(char::is_control) {
        return Err(Fail::usage(
            format!("path has a newline or control character: {arg:?}"),
            "a path with a newline or control character cannot be requested (tell the user directly)",
        ));
    }
    let p = cwd.join(arg);
    if std::fs::symlink_metadata(&p).is_err() {
        return Err(Fail::usage(
            format!("no such path: {}", p.display()),
            format!(
                "pass only paths that exist (check with ls -ld '{}')",
                p.display()
            ),
        ));
    }
    let canon = |q: &Path| {
        std::fs::canonicalize(q).map_err(|e| {
            Fail::usage(
                format!("cannot make the path absolute: {} ({e})", q.display()),
                "pass a readable path",
            )
        })
    };
    let abs = match (p.parent(), p.file_name()) {
        // a last part of `..` or `/` resolves the whole path
        (Some(parent), Some(name)) if !arg.ends_with("..") => canon(parent)?.join(name),
        _ => canon(&p)?,
    };
    if abs.to_str().is_none() {
        return Err(Fail::usage(
            format!("path is not UTF-8: {}", abs.display()),
            "only UTF-8 paths can be requested",
        ));
    }
    Ok(abs)
}

/// Places that must not be deleted (themselves, and their ancestors).
struct Guard {
    /// (path, name, whether its ancestors are refused too)
    keep: Vec<(PathBuf, String, bool)>,
}

impl Guard {
    fn new(env: &Env, repo: Option<&Path>, cwd: &Path) -> Res<Guard> {
        let mut keep = Vec::new();
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        keep.push((PathBuf::from("/"), "/".to_string(), false));
        keep.push((real(&env.home()?), "HOME".to_string(), true));
        keep.push((real(&env.state_root()?), "the state root".to_string(), true));
        for dir in repo.into_iter().chain(std::iter::once(cwd)) {
            if let Some(main) = main_worktree(dir) {
                keep.push((
                    main,
                    "the root of the repo's main worktree".to_string(),
                    true,
                ));
            }
        }
        Ok(Guard { keep })
    }

    fn check(&self, abs: &Path) -> Res<()> {
        // the parent is resolved and a symlink at the end keeps its name (only the link goes), so compare as is
        for (k, name, ancestors) in &self.keep {
            let hit = abs == k.as_path() || (*ancestors && k.starts_with(abs));
            if hit {
                let what = if abs == k.as_path() {
                    format!("{name} itself")
                } else {
                    format!("an ancestor of {name} ({})", k.display())
                };
                return Err(Fail::usage(
                    format!("must not be deleted: {} ({what})", abs.display()),
                    "/, HOME, the state root, the root of the repo's main worktree and their ancestors cannot be requested. Pass the paths of the contents one by one",
                ));
            }
        }
        Ok(())
    }
}

/// The root of the main worktree of the git repository that holds `dir` (the parent of the shared .git); None outside git.
fn main_worktree(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let r = crate::ext::git::git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()?;
    if !r.ok() {
        return None;
    }
    let common = PathBuf::from(r.stdout.trim());
    if common.file_name()? != ".git" {
        return None;
    }
    std::fs::canonicalize(common.parent()?).ok()
}

/// Measures the size like `du -sk`: blocks × 512 in KiB, symlinks not followed, the same file (dev, ino) counted once.
/// None when any part cannot be read.
pub fn measure(paths: &[PathBuf]) -> Vec<Target> {
    let mut seen = HashSet::new();
    paths
        .iter()
        .map(|p| Target {
            path: p.clone(),
            kib: walk(p, &mut seen).map(|b| b.div_ceil(1024)),
        })
        .collect()
}

fn walk(p: &Path, seen: &mut HashSet<(u64, u64)>) -> Option<u64> {
    let m = std::fs::symlink_metadata(p).ok()?;
    if !seen.insert((m.dev(), m.ino())) {
        return Some(0);
    }
    let mut bytes = m.blocks() * 512;
    if m.is_dir() {
        for e in std::fs::read_dir(p).ok()? {
            bytes += walk(&e.ok()?.path(), seen)?;
        }
    }
    Some(bytes)
}

/// A size in KiB for people (`64 KiB`, `813.2 MiB (832,716 KiB)`); None is "unknown".
fn size_label(kib: Option<u64>) -> String {
    let Some(k) = kib else {
        return "unknown (some parts are unreadable)".into();
    };
    let exact = format!("{} KiB", group(k));
    let (v, unit) = if k >= 1024 * 1024 {
        (k as f64 / (1024.0 * 1024.0), "GiB")
    } else if k >= 1024 {
        (k as f64 / 1024.0, "MiB")
    } else {
        return exact;
    };
    format!("{v:.1} {unit} ({exact})")
}

fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Quotes for sh with single quotes (a `'` inside becomes `'\''`).
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn total(targets: &[Target]) -> Option<u64> {
    targets.iter().map(|t| t.kib).sum()
}

fn total_label(targets: &[Target]) -> String {
    match total(targets) {
        Some(k) => size_label(Some(k)),
        None => {
            let known: u64 = targets.iter().filter_map(|t| t.kib).sum();
            format!("unknown (measured {})", size_label(Some(known)))
        }
    }
}

fn asker(role: &Role) -> String {
    match role.task() {
        Some(t) => format!("{} (task {t})", role.kind()),
        None => role.kind().to_string(),
    }
}

/// Where the commands are, in words that hold without the rest of the body (the inbox and AskUserQuestion show only the
/// decision fields). The id is not known yet when the body is built (`post_as_lead` gives it), so it names this message.
const COMMANDS_HERE: &str = "the rm -rf commands in the body of this message";

/// How many paths the Decide line names before "and N more".
const LISTED_PATHS: usize = 3;

/// The paths on one line: the first few, then "and N more".
fn path_list(targets: &[Target]) -> String {
    let mut s = targets
        .iter()
        .take(LISTED_PATHS)
        .map(|t| one_line(&t.path.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(", ");
    let rest = targets.len().saturating_sub(LISTED_PATHS);
    if rest > 0 {
        s.push_str(&format!(" and {rest} more (all in the History section)"));
    }
    s
}

/// The body of the question to the banto (decisions format; the block goes in the history section).
pub fn question_body(job: &str, role: &Role, why: &str, targets: &[Target]) -> String {
    let n = targets.len();
    let who = asker(role);
    let total = total_label(targets);
    let listed = path_list(targets);
    let mut s = format!(
        "Delete job ({BIN} {ASK_DELETE_CMD}): {who} wants to delete {n} paths (total {total}). Job {job}. \
         bnt built this because permissions cannot delete them. bnt, the lead and the worker delete nothing. The user chooses, and if deleting, runs {COMMANDS_HERE}\n\n\
         ## Decision 1: delete {n} paths (total {total})?\n\
         - Decide: whether the user deletes these {n} paths (total {total}) by hand: {listed}\n\
         - Options: A delete (the user runs {COMMANDS_HERE}) / B keep\n\
         - Recommend: A\n\
         - Why: {why}\n\
         - If not chosen: they stay (bnt, the lead and the worker delete nothing)\n\
         - Approval: none (the user deletes by hand. bnt deletes nothing)\n\n\
         ## History\n\n\
         Asked by: {who}, job {job}\n\
         Reason: {why}\n\
         Size: total {total}\n"
    );
    for t in targets {
        s.push_str(&format!("- {}: {}\n", t.path.display(), size_label(t.kib)));
    }
    s.push_str(&format!(
        "\nBlock for the user to run in a terminal or the UI's run (when choosing A. After it runs, the banto answers \"deleted\"). \
         {}:\n\n```sh\n",
        crate::agent::profile(crate::agent::BANTO).run_by_hand_hint
    ));
    for t in targets {
        s.push_str(&format!(
            "rm -rf -- {}\n",
            sh_quote(&t.path.to_string_lossy())
        ));
    }
    s.push_str(
        "```\n\nCheck after deleting (gone if it says no such file. The banto checks before answering):\n\n```sh\n",
    );
    for t in targets {
        s.push_str(&format!(
            "ls -d -- {}\n",
            sh_quote(&t.path.to_string_lossy())
        ));
    }
    s.push_str("```\n");
    s
}

fn event_data(role: &Role, why: &str, targets: &[Target]) -> serde_json::Value {
    json!({
        "by": role.addr(),
        "why": why,
        "paths": targets
            .iter()
            .map(|t| json!({"path": t.path.to_string_lossy(), "kib": t.kib}))
            .collect::<Vec<_>>(),
        "total_kib": total(targets),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_single_quote() {
        assert_eq!(sh_quote("/a/it's"), r"'/a/it'\''s'");
        assert_eq!(sh_quote("/a b"), "'/a b'");
    }

    #[test]
    fn labels_sizes() {
        assert_eq!(size_label(Some(64)), "64 KiB");
        assert_eq!(size_label(Some(2048)), "2.0 MiB (2,048 KiB)");
        assert!(size_label(None).starts_with("unknown"));
    }

    #[test]
    fn body_passes_the_decision_check() {
        let t = vec![
            Target {
                path: "/x/it's".into(),
                kib: Some(4),
            },
            Target {
                path: "/x/b".into(),
                kib: None,
            },
        ];
        let body = question_body("20261118-x", &Role::Worker("a".into()), "an old copy", &t);
        let p = crate::decisions::parse(&body, false).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].options.len(), 2);
        assert!(p[0].approvals().is_empty());
        assert_eq!(p[0].recommend_index, Some(1));
        assert!(body.contains(r"rm -rf -- '/x/it'\''s'"));
        assert!(!body.lines().any(|l| l.starts_with("! ")), "{body}");
        assert!(body.contains("unknown (measured 4 KiB)"));
    }
}
