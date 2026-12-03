//! Parsing the arguments of `bnt start` (up to checking their types). start and `bnt queue add` share it.

use std::path::Path;

use crate::ctx::Args;
use crate::error::{Fail, Res};
use crate::names::{self, BIN};
use crate::records::{Declare, JobKind};

pub(crate) fn valid_word(s: &str, max: usize, extra: &[char]) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || extra.contains(&c))
}

pub(crate) fn split_list(s: Option<&str>) -> Vec<String> {
    s.map(|v| {
        v.split(',')
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(str::to_string)
            .collect()
    })
    .unwrap_or_default()
}

/// The arguments of start after their types are checked. `bnt queue add` checks them the same way before it queues.
#[derive(Debug, Clone)]
pub(crate) struct StartArgs {
    pub(crate) kind: JobKind,
    pub(crate) project: String,
    /// `--model` (None when absent; start fills it with [`crate::config::Config::lead_model`]).
    pub(crate) model: Option<String>,
    pub(crate) repo: Option<String>,
    pub(crate) short: String,
    pub(crate) theme: String,
    pub(crate) base: Option<String>,
    /// `--branch`: the name of the integration branch (None: [`names::BRANCH_PREFIX`]`<theme>`). Only kind repo and machine take it.
    pub(crate) branch: Option<BranchName>,
    pub(crate) wait_ok: bool,
    pub(crate) declare: Option<Declare>,
    /// `--mcp`, `--web` and `--artifact`.
    pub(crate) allow: crate::records::Allow,
    /// `--rollback`: how to undo. Required for machine and external; repo and scratch keep it when given.
    pub(crate) rollback: Option<String>,
    /// `--surface sdk|term`: where the lead starts (`[launch] surface` when absent).
    pub(crate) surface: Option<String>,
    /// The wrapped content of `--external-file` (only start sets it; the parsed and the queued arguments always have None).
    pub(crate) external: Option<String>,
}

pub(crate) fn start_usage() -> String {
    let args = start_args_rules();
    let chars = BRANCH_CHARS;
    let prefix = names::BRANCH_PREFIX;
    let mains = crate::pretool::MAIN_BRANCHES.join(" or ");
    format!(
        "{BIN} start --project <p> [--kind repo|machine|scratch|external] [--model m] [--base B] [--branch <name>] [--wait-ok] [--paths a,b] [--shared c,d] [--mcp] [--web] [--artifact] [--surface sdk|term] [--rollback '<how to undo>'] [--external-file <path>] [--force] [<repo>] <short> <theme> (job text on stdin. {args}. --external-file: text the user pasted (wrapped as external text and appended after the job text). repo only for kind repo and machine. --rollback is required for machine and external. --mcp: the job uses MCP. --web: the job reads the web (WebFetch for lead, worker and reviewer). --artifact: a making job (Artifact and Claude Docs tools for the lead only). --surface: where the lead runs (sdk: the Agent SDK host, term: a terminal. Default: config [launch] surface, else term. Workers and reviewers stay in terminals). --branch: the name of the integration branch that bnt pushes as the PR head (default {prefix}<theme>; repo and machine only; a valid git branch name of {chars}, not under {prefix}, not the base or {mains}, and not the branch of another job not done in the same repo). --force passes the load and free space gates) | {BIN} start --from-queue <ID> [--force]"
    )
}

/// Checks the arguments of start (the caller removes `--from-queue` first).
pub(crate) fn parse_start(rest: &[String]) -> Res<StartArgs> {
    let usage = start_usage();
    let a = Args::parse(
        rest,
        &[
            "project",
            "kind",
            "model",
            "base",
            "branch",
            "paths",
            "shared",
            names::ROLLBACK_FLAG,
            names::SURFACE_FLAG,
        ],
        &[
            "wait-ok",
            names::MCP_FLAG,
            names::WEB_FLAG,
            names::ARTIFACT_FLAG,
        ],
        &usage,
    )?;
    let word = a.val("kind").unwrap_or(JobKind::Repo.as_str());
    let Some(kind) = JobKind::parse(word) else {
        return Err(Fail::usage(format!("--kind {word} is not allowed"), usage));
    };
    let surface = a.val(names::SURFACE_FLAG).map(str::to_string);
    if let Some(x) = &surface
        && !crate::config::SURFACES.contains(&x.as_str())
    {
        return Err(Fail::usage(
            format!(
                "--{} {x} is not allowed (one of {})",
                names::SURFACE_FLAG,
                crate::config::SURFACES.join(", ")
            ),
            usage,
        ));
    }
    // how to undo: required for machine and external; only spaces count as none
    let rollback = a
        .val(names::ROLLBACK_FLAG)
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(str::to_string);
    if rollback.is_none() && kind.needs_rollback() {
        return Err(Fail::usage(
            format!(
                "kind {kind} needs --{} '<how to undo>' (not empty)",
                names::ROLLBACK_FLAG
            ),
            format!(
                "write in one sentence how to undo a breakage in --{} '<how to undo>' and run it again (for a queued item: cancel it, add the flag and queue it again)",
                names::ROLLBACK_FLAG
            ),
        ));
    }
    let project = a
        .val("project")
        .ok_or_else(|| Fail::usage("--project is required", usage.clone()))?
        .to_string();
    if !valid_word(&project, 64, &['-', '_', '.']) || project.starts_with('.') {
        return Err(Fail::usage(format!("bad --project: {project}"), usage));
    }
    let model = a.val("model").map(str::to_string);
    if let Some(model) = &model
        && !valid_word(model, 32, &['-', '.'])
    {
        return Err(Fail::usage(format!("bad --model: {model}"), usage));
    }
    let needs_repo = matches!(kind, JobKind::Repo | JobKind::Machine);
    let (repo, short, theme) = match (needs_repo, a.pos.as_slice()) {
        (true, [r, s, t]) => (Some(r.clone()), s.clone(), t.clone()),
        (false, [s, t]) => (None, s.clone(), t.clone()),
        (true, _) => {
            return Err(Fail::usage(
                format!("kind {kind} takes three: <repo> <short> <theme>"),
                usage,
            ));
        }
        (false, _) => {
            return Err(Fail::usage(
                format!("kind {kind} takes two: <short> <theme> (no repo)"),
                usage,
            ));
        }
    };
    if let Some(r) = &repo {
        let p = Path::new(r);
        if !p.is_absolute() || !p.is_dir() {
            return Err(Fail::usage(
                format!("repo must be the absolute path of an existing folder: {r}"),
                repo_fix(r),
            ));
        }
    }
    if !valid_word(&short, names::START_SHORT_MAX, &['-']) {
        return Err(Fail::usage(
            format!(
                "bad short name: {short} ({}, up to {})",
                names::START_WORD_CHARS,
                names::START_SHORT_MAX
            ),
            short_fix(&short),
        ));
    }
    if !valid_word(&theme, names::START_THEME_MAX, &['-']) {
        return Err(Fail::usage(
            format!(
                "bad theme: {theme} ({}, up to {})",
                names::START_WORD_CHARS,
                names::START_THEME_MAX
            ),
            theme_fix(&theme),
        ));
    }
    let branch = a
        .val("branch")
        .map(|b| {
            if !needs_repo {
                return Err(Fail::usage(
                    format!("kind {kind} has no integration branch, so it takes no --branch"),
                    usage.clone(),
                ));
            }
            BranchName::parse(b)
                .map_err(|why| Fail::usage(format!("bad --branch {b}: {why}"), usage.clone()))
        })
        .transpose()?;
    let paths = split_list(a.val("paths"));
    let shared = split_list(a.val("shared"));
    let declare = if paths.is_empty() && shared.is_empty() {
        None
    } else {
        Some(Declare {
            repo: repo.clone(),
            paths,
            shared,
            base_branch: a.val("base").map(str::to_string),
        })
    };
    Ok(StartArgs {
        kind,
        project,
        model,
        repo,
        short,
        theme,
        base: a.val("base").map(str::to_string),
        branch,
        wait_ok: a.has("wait-ok"),
        declare,
        allow: crate::records::Allow {
            mcp: a.has(names::MCP_FLAG),
            web: a.has(names::WEB_FLAG),
            artifact: a.has(names::ARTIFACT_FLAG),
        },
        rollback,
        surface,
        external: None,
    })
}

/// The characters a `--branch` name may have (a subset of what git allows, so the name is also safe in a shell word and a
/// URL).
const BRANCH_CHARS: &str = "a-z, A-Z, 0-9, '-', '_', '.' and '/'";

/// The name of a job's integration branch given with `--branch`, checked once where it enters: the rules of
/// `git check-ref-format --branch` on the characters of [`BRANCH_CHARS`], and not under [`names::BRANCH_PREFIX`] (that
/// namespace is for the names bnt makes itself: the default integration branch and the task branches).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchName(String);

impl BranchName {
    /// Checks `s`; the error says which rule it breaks.
    pub fn parse(s: &str) -> Result<BranchName, String> {
        if s.is_empty() {
            return Err("empty".into());
        }
        if !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
        {
            return Err(format!("use only {BRANCH_CHARS}"));
        }
        if s.starts_with('-') {
            return Err("it starts with '-'".into());
        }
        if s == "HEAD" {
            return Err("HEAD is not a branch name".into());
        }
        if s.contains("..") {
            return Err("it has '..'".into());
        }
        if s.ends_with('.') {
            return Err("it ends with '.'".into());
        }
        if s.split('/').any(str::is_empty) {
            return Err("it starts or ends with '/', or has '//'".into());
        }
        if s.split('/')
            .any(|c| c.starts_with('.') || c.ends_with(".lock"))
        {
            return Err("a part between '/' starts with '.' or ends with '.lock'".into());
        }
        if s.starts_with(names::BRANCH_PREFIX) {
            return Err(format!(
                "names under {} are for the branches bnt makes itself; leave out --branch for the default",
                names::BRANCH_PREFIX
            ));
        }
        Ok(BranchName(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The rules of the positional arguments of start (the usage, `bnt help` and `bnt help start` print the same text; the
/// numbers come from the constants in names).
pub fn start_args_rules() -> String {
    let chars = names::START_WORD_CHARS;
    format!(
        "<repo>: the absolute path of an existing folder (the local clone, not owner/repo). \
<short>: {chars}, up to {} (e.g. {}). <theme>: {chars}, up to {} (no Japanese; put a Japanese title at the head of the job text). \
machine and external need --rollback '<how to undo>'",
        names::START_SHORT_MAX,
        names::START_SHORT_EXAMPLE,
        names::START_THEME_MAX,
    )
}

/// How to fix a bad repo (an owner/repo form, a relative path, a folder that does not exist).
fn repo_fix(r: &str) -> String {
    let p = Path::new(r);
    let how = "pass the absolute path of your local clone";
    if !p.is_absolute() && r.matches('/').count() == 1 && !r.starts_with('.') {
        format!("{r} looks like owner/repo; {how}")
    } else if !p.is_absolute() {
        format!("pass an absolute path, not a relative one; {how}")
    } else {
        format!("the folder does not exist; {how}")
    }
}

/// Whether a character is outside the allowed set (the length and emptiness are not looked at).
fn has_bad_char(s: &str) -> bool {
    s.chars()
        .any(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
}

/// How to fix a bad short (too long, a character outside the set, empty).
fn short_fix(short: &str) -> String {
    let max = names::START_SHORT_MAX;
    let ex = names::START_SHORT_EXAMPLE;
    let chars = names::START_WORD_CHARS;
    if has_bad_char(short) {
        format!("use only {chars} in <short>, up to {max} (e.g. {ex})")
    } else if short.len() > max {
        format!(
            "shorten <short> to {max} characters or fewer (it has {}; e.g. {ex})",
            short.len()
        )
    } else {
        format!("give a <short> of {chars}, up to {max} (e.g. {ex})")
    }
}

/// How to fix a bad theme (Japanese or other characters outside the set, too long, empty).
fn theme_fix(theme: &str) -> String {
    let max = names::START_THEME_MAX;
    let chars = names::START_WORD_CHARS;
    if !theme.is_ascii() {
        format!(
            "write <theme> in {chars} (up to {max}); put the Japanese title at the head of the job text"
        )
    } else if has_bad_char(theme) {
        format!("use only {chars} in <theme>, up to {max}")
    } else if theme.len() > max {
        format!(
            "shorten <theme> to {max} characters or fewer (it has {})",
            theme.len()
        )
    } else {
        format!("give a <theme> of {chars}, up to {max}")
    }
}
