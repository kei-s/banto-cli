//! Delegated approval (`bnt post answer <ID> --approve X --via delegated`).
//!
//! Only approvals inside the range of `[[delegate]]` in the config ([`crate::config::Delegate`]) pass. The checks, in
//! order:
//! 1. The config: one element meets repo, approve, until and jobs together ([`matches`]; otherwise the names of the
//!    missed keys)
//! 2. X is in the "Approval" of a decision of the message being answered
//! 3. Not after a conflict: no events `automerge` op=refuse why=head-changed after the job's last approval (unless the
//!    message being answered is a new question posted after that refusal)
//! 4. The integration diff (base…the integration head) does not touch the approval core: [`CORE_PATHS`] and the
//!    `core` of the element that passed. The repo of [`CORE_PATHS`] is told by its content, not its owner: the
//!    `[package] name` of the root Cargo.toml, else the folder name ([`repo_id`])
//! 5. The user is not asked about everything ([`crate::askall`])
//! 6. For merge, the change hits no exception ([`crate::mergeask`]): only the user approves one
//!
//! Any miss fails with exit 5. For a merge passed by delegation, the head kept in the approval's events is the head at
//! approval time; `automerge enable` and the re-entry of sync carry it to the current head the same way as a button
//! approval (`sync::carry`, chain and diff). After a carry, the range, the expiry and the approval core are checked
//! again ([`recheck_carried`]); the merge commands look for exceptions themselves, carried or not. `merge --to-base`
//! passes only at the kept head ([`bound_head`]).
//! It guards only against an LLM's mistakes; no stop is added for paths that only a deliberate act could take.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::config::Config;
use crate::decisions::Decision;
use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::ledger::Ledger;
use crate::mergeask::MergeAsk;
use crate::message::MessageRow;
use crate::names::{self, BIN};
use crate::records::JobFull;

/// The built-in approval core, per repo (other repos, such as the UI app, give theirs in `core` of `[[delegate]]`).
/// When the integration diff of a delegation touches any of it, the delegation does not pass (ask with buttons). The
/// key is the repo name without the owner; [`repo_id`] tells the repo by its content, so a fork, another owner or
/// another folder name still matches. An element is a path inside the repo or `<dir>/**` (all below it). For
/// banto-cli: the files that read or make approvals or check roles (the coverage test in tests/delegate.rs stops a
/// missing `src/` file), and the approval sections of install and the shipped guides.
/// Each core `src/<name>.rs` is listed with `src/<name>/**`, so that splitting a file into `src/<name>/` (for example
/// `src/cli/post.rs`) does not silently take it out of the core. The new layers `src/store/` (the ledger SQL) and
/// `src/wake/` (delivery and wake) are core from the start.
pub const CORE_PATHS: &[(&str, &[&str])] = &[(
    names::CRATE,
    &[
        "src/message.rs",
        "src/message/**",
        "src/context.rs",
        "src/context/**",
        "src/flow.rs",
        "src/flow/**",
        "src/sync.rs",
        "src/sync/**",
        "src/ext/**",
        "src/decisions.rs",
        "src/decisions/**",
        "src/pretool.rs",
        "src/pretool/**",
        "src/optable.rs",
        "src/optable/**",
        "src/hook.rs",
        "src/hook/**",
        "src/config.rs",
        "src/config/**",
        "src/launch.rs",
        "src/launch/**",
        "src/names.rs",
        "src/names/**",
        "src/sdk.rs",
        "src/sdk/**",
        "src/agent/**",
        "src/delegate.rs",
        "src/delegate/**",
        "src/lib.rs",
        "src/lib/**",
        "src/cli.rs",
        "src/cli/**",
        "src/ctx.rs",
        "src/ctx/**",
        "src/messageview.rs",
        "src/messageview/**",
        "src/startargs.rs",
        "src/startargs/**",
        "src/configview.rs",
        "src/configview/**",
        "src/approval.rs",
        "src/approval/**",
        "src/mergeask.rs",
        "src/mergeask/**",
        "src/exceptions.rs",
        "src/exceptions/**",
        "src/repofile.rs",
        "src/repofile/**",
        "src/apprnotice.rs",
        "src/apprnotice/**",
        "src/apprledger.rs",
        "src/apprledger/**",
        "src/ask.rs",
        "src/ask/**",
        "src/digest.rs",
        "src/digest/**",
        "src/askall.rs",
        "src/askall/**",
        "src/askdel.rs",
        "src/askdel/**",
        "src/backlog.rs",
        "src/backlog/**",
        "src/workercmd.rs",
        "src/workercmd/**",
        "src/workers.rs",
        "src/workers/**",
        "src/guide.rs",
        "src/guide/**",
        "src/handoff.rs",
        "src/handoff/**",
        "src/lifecycle.rs",
        "src/lifecycle/**",
        "src/pause.rs",
        "src/pause/**",
        "src/queue.rs",
        "src/queue/**",
        "src/stats.rs",
        "src/stats/**",
        "src/bin/bnt-stats.rs",
        "src/slot.rs",
        "src/slot/**",
        "src/mcpcheck.rs",
        "src/mcpcheck/**",
        "src/store/**",
        "src/wake/**",
        "sdk-host/**",
        "scripts/install.sh",
        "scripts/bnt-rollback",
        "share/docs/banto-recover.md",
        "share/docs/banto.md",
    ],
)];

/// A key that the delegation check missed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Miss {
    Repo,
    Approve,
    Until,
    Jobs,
}

impl Miss {
    pub fn key(self) -> &'static str {
        match self {
            Miss::Repo => "repo",
            Miss::Approve => "approve",
            Miss::Until => "until",
            Miss::Jobs => "jobs",
        }
    }
}

/// The delegation check missed (the missed keys per element; empty without elements).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoMatch(pub Vec<(String, Vec<Miss>)>);

impl NoMatch {
    /// "element a: repo, until / element b: approve" ("no [[delegate]] in the config" without elements).
    pub fn describe(&self) -> String {
        if self.0.is_empty() {
            return format!("no [[{}]] in the config", names::DELEGATE_TABLE);
        }
        self.0
            .iter()
            .map(|(n, m)| {
                format!(
                    "element {n}: {}",
                    m.iter().map(|x| x.key()).collect::<Vec<_>>().join(", ")
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// The path to compare (the real path when it exists, else without a trailing /).
fn norm(p: &Path) -> PathBuf {
    std::fs::canonicalize(p)
        .unwrap_or_else(|_| PathBuf::from(p.to_string_lossy().trim_end_matches('/').to_string()))
}

/// The names of the `[[delegate]]` elements of the config that by themselves meet repo, approve (all the kinds), until
/// (today ≤ until) and jobs (the job name, when given). today is `YYYY-MM-DD` (the local date, TZ). A job without a repo
/// misses on the repo key.
pub fn matches(
    cfg: &Config,
    job: &str,
    repo: Option<&Path>,
    kinds: &[&str],
    today: &str,
) -> Result<String, NoMatch> {
    let repo = repo.map(norm);
    let mut misses = Vec::new();
    for d in cfg.delegates() {
        let mut m = Vec::new();
        if !repo
            .as_ref()
            .is_some_and(|r| d.repos.iter().any(|x| norm(Path::new(x)) == *r))
        {
            m.push(Miss::Repo);
        }
        if !kinds.iter().all(|k| d.approve.iter().any(|a| a == k)) {
            m.push(Miss::Approve);
        }
        if today > d.until.as_str() {
            m.push(Miss::Until);
        }
        if let Some(rs) = &d.jobs
            && !rs.iter().any(|r| r == job)
        {
            m.push(Miss::Jobs);
        }
        if m.is_empty() {
            return Ok(d.name.clone());
        }
        misses.push((d.name.clone(), m));
    }
    Err(NoMatch(misses))
}

/// Tells the [`CORE_PATHS`] key from the repo's content (None for an unknown repo). In order: the `[package] name` of
/// the root Cargo.toml, the last part of the path (the folder name). A file that is missing or unreadable does not match, and the next one is tried.
pub fn repo_id(repo: &Path) -> Option<&'static str> {
    let known = |name: &str| CORE_PATHS.iter().map(|(id, _)| *id).find(|id| *id == name);
    let cargo = std::fs::read_to_string(repo.join("Cargo.toml"))
        .ok()
        .and_then(|t| cargo_name(&t));
    let tail = repo.file_name().map(|n| n.to_string_lossy().to_string());
    [cargo, tail].into_iter().flatten().find_map(|n| known(&n))
}

/// `[package] name` of Cargo.toml (None when it cannot be read or is missing).
fn cargo_name(text: &str) -> Option<String> {
    use toml::de::{DeTable, DeValue};
    fn field<'a, 'i>(t: &'a DeTable<'i>, key: &str) -> Option<&'a DeValue<'i>> {
        t.iter()
            .find(|(k, _)| k.get_ref().as_ref() == key)
            .map(|(_, v)| v.get_ref())
    }
    let doc = DeTable::parse(text).ok()?;
    let DeValue::Table(pkg) = field(doc.get_ref(), "package")? else {
        return None;
    };
    match field(pkg, "name")? {
        DeValue::String(s) => Some(s.to_string()),
        _ => None,
    }
}

/// Whether a relative path matches a core element (`<dir>/**` is everything below it).
pub fn is_core_pattern(pattern: &str, path: &str) -> bool {
    match pattern.strip_suffix("/**") {
        Some(dir) => path.starts_with(&format!("{dir}/")),
        None => pattern == path,
    }
}

/// The paths of the diff that touch the repo's built-in core ([`CORE_PATHS`]; none for an unknown repo) or one of
/// `extra` (the `core` of the delegation element).
pub fn core_hits(repo: &Path, files: &[String], extra: &[String]) -> Vec<String> {
    let built_in = repo_id(repo)
        .and_then(|id| CORE_PATHS.iter().find(|(i, _)| *i == id))
        .map_or(&[][..], |(_, p)| *p);
    files
        .iter()
        .filter(|f| {
            built_in.iter().any(|p| is_core_pattern(p, f))
                || extra.iter().any(|p| is_core_pattern(p, f))
        })
        .cloned()
        .collect()
}

/// The paths of the integration diff (`git diff --name-only <base>...<integration>`). base is whichever of the local
/// `<base>` and `origin/<base>` exists (with both, the paths common to both diffs, so files that came in after the older
/// base are not counted). Err when neither exists.
pub fn changed_paths(repo: &Path, base: &str, branch: &str) -> Result<Vec<String>, String> {
    let mut sets: Vec<Vec<String>> = Vec::new();
    for b in [base.to_string(), format!("{}/{base}", crate::sync::REMOTE)] {
        let exists = crate::ext::git::git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{b}^{{commit}}"),
            ],
        )
        .map(|r| r.ok())
        .unwrap_or(false);
        if !exists {
            continue;
        }
        let r = crate::ext::git::git(
            repo,
            &["diff", "--name-only", "-z", &format!("{b}...{branch}")],
        )
        .map_err(|f| f.msg)?;
        if !r.ok() {
            return Err(format!("git diff {b}...{branch} failed: {}", r.why()));
        }
        sets.push(
            r.stdout
                .split('\0')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
        );
    }
    let mut it = sets.into_iter();
    let Some(first) = it.next() else {
        return Err(format!("base {base} is not in repo {}", repo.display()));
    };
    Ok(it.fold(first, |acc, s| {
        acc.into_iter().filter(|f| s.contains(f)).collect()
    }))
}

/// What the delegation check needs, gathered outside the ledger (git is read outside the ledger transaction).
#[derive(Debug, Clone)]
pub struct Input {
    /// the name of the element that passed the check
    pub name: String,
    /// the `core` of that element
    pub core: Vec<String>,
    pub repo: Option<PathBuf>,
    /// the integration diff (the reason when it cannot be read)
    pub changed: Result<Vec<String>, String>,
    /// the exceptions that the change hits ([`Input::look_for_exceptions`])
    pub ask: MergeAsk,
}

impl Input {
    /// Finds the exceptions that the change hits, when `kinds` has merge.
    pub fn look_for_exceptions(
        &mut self,
        l: &mut Ledger,
        env: &Env,
        cfg: &Config,
        r: &JobFull,
        kinds: &[&str],
    ) -> Res<()> {
        if kinds.contains(&"merge") {
            self.ask = crate::mergeask::look(l, env, cfg, r)?;
        }
        Ok(())
    }
}

/// A refusal of delegation. `ask_fix` is how to ask the user ([`crate::config::Config::ask_user_fix`]; follows
/// `[ask] channel`).
fn refuse(msg: String, ask_fix: &str) -> Fail {
    Fail::new(Code::Unanswerable, msg, ask_fix).with_reason(crate::error::Reason::OutsideDelegation)
}

/// The refusal when the config check ([`matches`]) misses (exit 15, reason outside-delegation).
pub fn no_match_fail(job: &str, kinds: &str, e: &NoMatch, ask_fix: &str) -> Fail {
    refuse(
        format!(
            "--approve {kinds} for job {job} is outside the delegation (missed keys: {}). Ask the user",
            e.describe()
        ),
        ask_fix,
    )
}

/// Checks 2 to 6 (the needed approval, after a conflict, the approval core, asking about everything, the exceptions).
/// [`crate::message::post_answer`] calls it before posting.
pub fn check_answer(
    conn: &Connection,
    job: &str,
    message: i64,
    pts: &[Decision],
    kinds: &[&str],
    input: &Input,
    ask_fix: &str,
) -> Res<()> {
    let lack = crate::approval::not_asked(pts, kinds);
    if !lack.is_empty() {
        return Err(refuse(
            format!(
                "--approve {} is not in the \"Approval\" of the decisions of the message (missed key: approval). Not passed by delegation. Ask the user",
                lack.join(",")
            ),
            ask_fix,
        ));
    }
    if refused_after_approval(conn, job, message)? {
        return Err(refuse(
            format!(
                "job {job}: head changed after the last approval and auto-merge was refused (missed key: after conflict). Not passed by delegation. Ask the user"
            ),
            ask_fix,
        ));
    }
    let Some(repo) = input.repo.as_deref() else {
        return Err(refuse(
            format!("job {job} has no repo (missed key: repo). Ask the user"),
            ask_fix,
        ));
    };
    let files = input.changed.as_ref().map_err(|why| {
        refuse(format!(
            "cannot read the integration diff ({why}), so cannot check the delegation. Ask the user"
        ), ask_fix)
    })?;
    let hits = core_hits(repo, files, &input.core);
    if !hits.is_empty() {
        return Err(refuse(
            format!(
                "paths not passed by delegation: {}. Ask the user",
                hits.join(", ")
            ),
            ask_fix,
        ));
    }
    // while the user is asked about everything, nobody answers for them
    if let Some(off) = crate::askall::in_force(conn, Some(job))?.first() {
        return Err(refuse(
            format!(
                "the user said to ask about everything ({}). Not passed by delegation. Ask the user",
                off.label()
            ),
            ask_fix,
        ));
    }
    // a merge that hits an exception needs the user, as the approval core does
    if !input.ask.hits().is_empty() {
        return Err(refuse(
            format!(
                "the change hits exceptions not passed by delegation: {}. Ask the user",
                input.ask.names()
            ),
            ask_fix,
        ));
    }
    Ok(())
}

/// Whether, after the job's last approval (events `approve`; approvals of withdrawn answers do not count), there is an
/// events `automerge` op=refuse why=head-changed, and the message `message` being answered was not posted after that
/// refusal (events `post`). An answer to a new question posted after the refusal is not taken as after a conflict (the
/// new question approves the current head).
pub fn refused_after_approval(conn: &Connection, job: &str, message: i64) -> Res<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM events r WHERE r.job=?1 AND r.ev=?2
           AND json_extract(r.data, '$.op')='refuse' AND json_extract(r.data, '$.why')='head-changed'
           AND r.seq > coalesce((SELECT max(e.seq) FROM events e WHERE e.job=?1 AND e.ev=?3
             AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.id=json_extract(e.data, '$.message') AND m.superseded=1)), 0)
           AND NOT EXISTS (SELECT 1 FROM events p WHERE p.job=?1 AND p.ev=?4 AND p.seq > r.seq
             AND json_extract(p.data, '$.message')=?5)",
        params![
            job,
            crate::flow::EV_AUTOMERGE,
            names::APPROVE_EVENT,
            crate::message::POST_EVENT,
            message
        ],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// The head kept in the events of an approval passed by delegation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegatedHead {
    Head(String),
    /// the approval was delegated, but no head was kept
    Missing,
}

impl DelegatedHead {
    pub fn head(&self) -> Option<&str> {
        match self {
            DelegatedHead::Head(h) => Some(h),
            DelegatedHead::Missing => None,
        }
    }
}

/// When the approval message `ap` was passed by delegation, the head kept in that approval's events. None when it was
/// not delegated.
pub fn delegated_head(conn: &Connection, job: &str, ap: i64) -> Res<Option<DelegatedHead>> {
    Ok(conn
        .query_row(
            "SELECT json_extract(data, '$.head') FROM events WHERE job=?1 AND ev=?2
               AND json_extract(data, '$.message')=?3 AND json_extract(data, '$.via')=?4
             ORDER BY seq DESC LIMIT 1",
            params![job, names::APPROVE_EVENT, ap, crate::message::VIA_DELEGATED],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .map(|h| h.map_or(DelegatedHead::Missing, DelegatedHead::Head)))
}

/// Ties a delegated approval to its head (only `merge --to-base`; no carry): when the approval message `ap` is
/// delegated, whether the kept head is the current head (Err with the reason when not). None when not delegated (the
/// rule stays as before).
pub fn bound_head(
    conn: &Connection,
    job: &str,
    ap: i64,
    head: &str,
) -> Res<Option<Result<(), String>>> {
    Ok(delegated_head(conn, job, ap)?.map(|h| match h {
        DelegatedHead::Head(h) if crate::ext::git::same_sha(&h, head) => Ok(()),
        DelegatedHead::Head(h) => Err(format!(
            "the delegated approval (message {ap}) is bound to head {}, not the current head {} ({BIN} merge --to-base does not carry delegated approvals)",
            crate::flow::short(&h),
            crate::flow::short(head)
        )),
        DelegatedHead::Missing => Err(format!(
            "the delegated approval (message {ap}) has no head ({BIN} merge --to-base does not carry delegated approvals)"
        )),
    }))
}

/// The check after a delegated merge approval was carried to another head (passed by `sync::carry`): the range and the
/// expiry of the config ([`matches`], with the one kind merge) and the approval core ([`core_hits`], on the current
/// integration diff). Err with the reason when it misses (then ask again).
pub fn recheck_carried(cfg: &Config, r: &JobFull, today: &str) -> Result<(), String> {
    let name = matches(
        cfg,
        &r.name,
        r.repo.as_deref().map(Path::new),
        &["merge"],
        today,
    )
    .map_err(|e| {
        format!(
            "the delegated approval is outside the current config (missed keys: {})",
            e.describe()
        )
    })?;
    let input = gather(cfg, r, name);
    let Some(repo) = input.repo.as_deref() else {
        return Err(
            "the job has no repo (cannot check the core paths of the delegated approval)".into(),
        );
    };
    let files = input
        .changed
        .as_ref()
        .map_err(|why| format!("cannot read the integration diff ({why})"))?;
    let hits = core_hits(repo, files, &input.core);
    if hits.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "paths not passed by delegation: {}",
            hits.join(", ")
        ))
    }
}

/// Reads the job's integration diff into the delegation input (name is the element that passed the check; post answer
/// and inbox use it).
pub fn gather(cfg: &Config, r: &JobFull, name: String) -> Input {
    let changed = match crate::flow::git_target(r) {
        Ok((repo, branch)) => {
            let base = r
                .base
                .clone()
                .unwrap_or_else(|| crate::limits::BASE_DEFAULT.to_string());
            changed_paths(&repo, &base, &branch)
        }
        Err(f) => Err(f.msg),
    };
    let core = cfg
        .delegates()
        .iter()
        .find(|d| d.name == name)
        .map(|d| d.core.clone())
        .unwrap_or_default();
    Input {
        name,
        core,
        repo: r.repo.as_deref().map(PathBuf::from),
        changed,
        ask: MergeAsk::default(),
    }
}

/// The delegation line of inbox (`delegation <name> (until <until>) can pass: …`). Only when every decision of the
/// message has an "Approval", all of them fit one element ([`matches`]) and [`check_answer`] (the needed approval, after
/// a conflict, the approval core) passes too; that is, only when answering with `--via delegated` now would pass. None
/// when it cannot be read or it misses.
pub fn offer_line(
    l: &mut Ledger,
    env: &Env,
    cfg: &Config,
    m: &MessageRow,
    today: &str,
) -> Option<String> {
    if cfg.delegates().is_empty() {
        return None;
    }
    let pts: Vec<Decision> = serde_json::from_str(m.decisions.as_deref()?).ok()?;
    if pts.is_empty() || pts.iter().any(|p| p.approvals().is_empty()) {
        return None;
    }
    let mut kinds: Vec<&str> = Vec::new();
    for k in pts
        .iter()
        .flat_map(|p| p.approvals().iter().map(String::as_str))
    {
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    }
    let r = l
        .read(|tx| crate::records::get_job_full(tx, &m.job))
        .ok()??;
    let name = matches(
        cfg,
        &r.name,
        r.repo.as_deref().map(Path::new),
        &kinds,
        today,
    )
    .ok()?;
    let until = cfg
        .delegates()
        .iter()
        .find(|d| d.name == name)?
        .until
        .clone();
    let mut input = gather(cfg, &r, name);
    input.look_for_exceptions(l, env, cfg, &r, &kinds).ok()?;
    // only whether it passes (the fix of a refusal is not shown)
    l.read(|tx| check_answer(tx, &r.name, m.id, &pts, &kinds, &input, ""))
        .ok()?;
    Some(format!(
        "{}{} (until {until}): {BIN} post answer {} --approve {} --via delegated{}",
        names::DELEGATE_MARK,
        input.name,
        m.id,
        kinds.join(","),
        crate::message::wait_choice_hint(m.kind)
    ))
}

/// The sha256 of each element of the delegation config (its name and the sha256 of its normalized content, in the order
/// written).
pub fn element_shas(cfg: &Config) -> Vec<(String, String)> {
    cfg.delegates()
        .iter()
        .map(|d| {
            let v = serde_json::json!({
                "name": d.name,
                "approve": d.approve,
                "repos": d.repos,
                "jobs": d.jobs,
                "until": d.until,
                "why": d.why,
                "core": d.core,
            });
            (d.name.clone(), crate::sha::hex(v.to_string().as_bytes()))
        })
        .collect()
}

/// Compares the previous sha256 of each element with the current one and returns the names of the elements that were
/// added, removed or changed (the removed ones after the current order).
pub fn changed_elements(prev: &[(String, String)], now: &[(String, String)]) -> Vec<String> {
    let mut out: Vec<String> = now
        .iter()
        .filter(|(n, h)| !prev.iter().any(|(pn, ph)| pn == n && ph == h))
        .map(|(n, _)| n.clone())
        .collect();
    out.extend(
        prev.iter()
            .filter(|(n, _)| !now.iter().any(|(nn, _)| nn == n))
            .map(|(n, _)| n.clone()),
    );
    out
}

/// Reads the record under the state root ([`names::DELEGATE_SHA_FILE`]; one `<name>\t<sha256>` per line); empty when
/// missing.
pub fn read_shas(root: &Path) -> std::io::Result<Vec<(String, String)>> {
    match std::fs::read_to_string(root.join(names::DELEGATE_SHA_FILE)) {
        Ok(t) => Ok(t
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(n, h)| (n.to_string(), h.to_string()))
            .collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Rewrites the record (from a temporary file with rename).
pub fn write_shas(root: &Path, shas: &[(String, String)]) -> std::io::Result<()> {
    let body: String = shas.iter().map(|(n, h)| format!("{n}\t{h}\n")).collect();
    let dst = root.join(names::DELEGATE_SHA_FILE);
    let tmp = root.join(format!("{}.tmp", names::DELEGATE_SHA_FILE));
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &dst)
}

/// Today (`YYYY-MM-DD` of the local date, TZ).
pub fn today() -> String {
    crate::timefmt::local_full(crate::timefmt::now_ms())[..10].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes a repo under a throwaway temporary folder (removed when the first value drops) and puts the files in it.
    fn scratch(rel: &str, files: &[(&str, &str)]) -> (crate::testdir::TestDir, std::path::PathBuf) {
        let base = crate::testdir::TestDir::new("delegate");
        let r = base.join(rel);
        std::fs::create_dir_all(&r).unwrap();
        for (f, body) in files {
            std::fs::write(r.join(f), body).unwrap();
        }
        (base, r)
    }

    #[test]
    fn repo_id_by_contents_and_core_patterns() {
        let (_base, cli) = scratch(
            "example/banto-cli",
            &[("Cargo.toml", "[package]\nname = \"banto-cli\"\n")],
        );
        assert_eq!(repo_id(&cli), Some("banto-cli"));
        // the folder name when the content does not tell, and None when nothing does
        assert_eq!(
            repo_id(Path::new("/nowhere/x/banto-cli")),
            Some("banto-cli")
        );
        assert_eq!(repo_id(Path::new("/nowhere/x/other")), None);
        let files = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            core_hits(
                &cli,
                &files(&["README.md", "src/delegate.rs", "sdk-host/a/b.ts"]),
                &[]
            ),
            files(&["src/delegate.rs", "sdk-host/a/b.ts"])
        );
        assert!(core_hits(&cli, &files(&["sdk-hostx/a.ts", "docs/x.md"]), &[]).is_empty());
    }

    #[test]
    fn fork_with_other_owner_and_folder_keeps_core() {
        let (_base, r) = scratch(
            "alice/my-bnt",
            &[("Cargo.toml", "[package]\nname = \"banto-cli\"\n")],
        );
        let hits = core_hits(&r, &["src/delegate.rs".to_string()], &[]);
        assert_eq!(hits, vec!["src/delegate.rs".to_string()]);
    }

    /// Splitting a core file into `src/<name>/` keeps it core, and the new layers store and wake are core too.
    #[test]
    fn split_dirs_and_new_layers_stay_core() {
        let (_base, r) = scratch(
            "example/banto-cli",
            &[("Cargo.toml", "[package]\nname = \"banto-cli\"\n")],
        );
        let files = [
            "src/cli/post.rs",
            "src/store/terms.rs",
            "src/wake/mod.rs",
            "src/timefmt/x.rs",
            "README.md",
        ]
        .map(String::from);
        let hits = core_hits(&r, &files, &[]);
        assert_eq!(
            hits,
            vec![
                "src/cli/post.rs".to_string(),
                "src/store/terms.rs".to_string(),
                "src/wake/mod.rs".to_string(),
            ]
        );
    }
}
