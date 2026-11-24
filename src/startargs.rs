//! Parsing the arguments of `bnt start` (up to checking their types). start and `bnt queue add` share it.

use std::path::Path;

use crate::ctx::Args;
use crate::error::{Fail, Res};
use crate::names::{self, BIN};
use crate::records::Declare;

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

pub const KINDS: &[&str] = &["repo", "machine", "scratch", "external"];

/// The arguments of start after their types are checked. `bnt queue add` checks them the same way before it queues.
#[derive(Debug, Clone)]
#[expect(dead_code, reason = "the command line reads the fields from stage 3")]
#[expect(clippy::struct_excessive_bools, reason = "stage 6c")]
pub(crate) struct StartArgs {
    pub(crate) kind: String,
    pub(crate) project: String,
    /// `--model` (None when absent; start fills it with [`crate::config::Config::lead_model`]).
    pub(crate) model: Option<String>,
    pub(crate) repo: Option<String>,
    pub(crate) short: String,
    pub(crate) theme: String,
    pub(crate) base: Option<String>,
    pub(crate) wait_ok: bool,
    pub(crate) declare: Option<Declare>,
    /// `--mcp`: the job may use MCP.
    pub(crate) mcp: bool,
    /// `--web`: the job may use the web tools.
    pub(crate) web: bool,
    /// `--artifact`: a job that makes things (only the lead gets the Artifact and Claude Docs tools).
    pub(crate) artifact: bool,
    /// `--rollback`: how to undo. Required for machine and external; repo and scratch keep it when given.
    pub(crate) rollback: Option<String>,
    /// `--surface sdk|term`: where the lead starts (`[launch] surface` when absent).
    pub(crate) surface: Option<String>,
    /// The wrapped content of `--external-file` (only start sets it; the parsed and the queued arguments always have None).
    pub(crate) external: Option<String>,
}

pub(crate) fn start_usage() -> String {
    format!(
        "{BIN} start --project <p> [--kind repo|machine|scratch|external] [--model m] [--base B] [--wait-ok] [--paths a,b] [--shared c,d] [--mcp] [--web] [--artifact] [--surface sdk|term] [--rollback '<how to undo>'] [--external-file <path>] [--force] [<repo>] <short> <theme> (job text on stdin. --external-file: text the user pasted (wrapped as external text and appended after the job text). repo only for kind repo and machine. --rollback is required for machine and external. --mcp: the job uses MCP. --web: the job reads the web (WebFetch for lead, worker and reviewer). --artifact: a making job (Artifact and Claude Docs tools for the lead only). --surface: where the lead runs (sdk: the Agent SDK host, term: a terminal. Default: config [launch] surface, else term. Workers and reviewers stay in terminals). --force passes the load and free space gates) | {BIN} start --from-queue <ID> [--force]"
    )
}

/// With `--exclusive`, one warning line on stderr (it is ignored and does not stop anything).
pub(crate) fn warn_exclusive(args: &[String]) {
    let flag = format!("--{}", names::EXCLUSIVE_FLAG);
    if args.contains(&flag) {
        eprintln!(
            "Warning: ignored {flag} (overlapping declarations between repo jobs are reported and let through. Set the order with {BIN} queue add --{}. This argument will be removed)",
            names::QUEUE_AFTER_FLAG
        );
    }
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
            "paths",
            "shared",
            names::ROLLBACK_FLAG,
            names::SURFACE_FLAG,
        ],
        &[
            "wait-ok",
            names::EXCLUSIVE_FLAG,
            names::MCP_FLAG,
            names::WEB_FLAG,
            names::ARTIFACT_FLAG,
        ],
        &usage,
    )?;
    let kind = a.val("kind").unwrap_or("repo").to_string();
    if !KINDS.contains(&kind.as_str()) {
        return Err(Fail::usage(format!("--kind {kind} is not allowed"), usage));
    }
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
    if rollback.is_none() && rollback_required(&kind) {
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
    let needs_repo = matches!(kind.as_str(), "repo" | "machine");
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
                usage,
            ));
        }
    }
    if !valid_word(&short, 12, &['-']) {
        return Err(Fail::usage(
            format!("bad short name: {short} (lower-case letters, digits and hyphens, up to 12)"),
            usage,
        ));
    }
    if !valid_word(&theme, 40, &['-']) {
        return Err(Fail::usage(
            format!("bad theme: {theme} (lower-case letters, digits and hyphens, up to 40)"),
            usage,
        ));
    }
    let paths = split_list(a.val("paths"));
    let shared = split_list(a.val("shared"));
    // --exclusive is accepted and ignored (the start or queue add that got it prints the warning)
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
        wait_ok: a.has("wait-ok"),
        declare,
        mcp: a.has(names::MCP_FLAG),
        web: a.has(names::WEB_FLAG),
        artifact: a.has(names::ARTIFACT_FLAG),
        rollback,
        surface,
        external: None,
    })
}

/// The kinds that need `--rollback` (machine, external).
pub(crate) fn rollback_required(kind: &str) -> bool {
    matches!(kind, "machine" | "external")
}
