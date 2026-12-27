//! gh tools ([`gh_bin`], [`gh_ok`]) and reading `gh pr view` ([`pr_view`], [`PrView`]) and the required checks of a PR
//! ([`pr_watch`]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::env::Env;
use crate::error::{Code, Fail, Res};
use crate::ext::proc::{Ran, gh_timeout, run_ext};
use crate::names;

/// The absolute path of gh (`BANTO_GH_BIN`, else gh on PATH). exit 13 when there is none.
pub fn gh_bin(env: &Env) -> Res<PathBuf> {
    let var = names::env_var("GH_BIN");
    if let Some(p) = env.banto("GH_BIN") {
        let p = PathBuf::from(p);
        if !p.is_absolute() {
            return Err(Fail::usage(
                format!("{var} is not an absolute path"),
                format!("set {var} to an absolute path"),
            ));
        }
        if p.is_file() {
            return Ok(p);
        }
        return Err(Fail::new(
            Code::External,
            format!("{var}: {} does not exist", p.display()),
            format!("fix {var}"),
        ));
    }
    if let Some(path) = env.get("PATH")
        && let Some(p) = std::env::split_paths(path)
            .map(|d| d.join("gh"))
            .find(|p| p.is_absolute() && p.is_file())
    {
        return Ok(p);
    }
    Err(Fail::new(
        Code::External,
        "gh not found",
        "install gh and log in (check with gh auth status)",
    ))
}

/// Runs gh; a nonzero exit fails with exit 13.
pub fn gh_ok(gh: &Path, args: &[&str], cwd: &Path, what: &str) -> Res<Ran> {
    let r = run_ext(gh, args, cwd, gh_timeout())?;
    if !r.ok() {
        return Err(Fail::new(
            Code::External,
            format!("gh {what} failed: {}", r.why()),
            "check gh auth status and the network, then run the same command again",
        ));
    }
    Ok(r)
}

/// The output of `GET <path>` of the GitHub REST API.
pub fn api_get(gh: &Path, cwd: &Path, path: &str) -> Res<String> {
    gh_ok(gh, &["api", "--method", "GET", path], cwd, "api").map(|r| r.stdout)
}

pub fn gh_json(r: &Ran, what: &str) -> Res<Value> {
    serde_json::from_str(r.stdout.trim()).map_err(|_| {
        Fail::new(
            Code::External,
            format!("gh {what} output is not JSON"),
            "check the gh version (gh --version)",
        )
    })
}

/// The fields that `gh pr view` reads (shared by wait --pr, the merge-wait of next, install, sync and automerge enable).
pub const PR_VIEW_FIELDS: &str = "state,mergeStateStatus,autoMergeRequest,mergeCommit,headRefOid,statusCheckRollup,reviews,comments";

/// The author_association values that count (also bots and the author that is the gh login).
pub const FEEDBACK_ASSOC: &[&str] = &["OWNER", "MEMBER", "COLLABORATOR"];
/// The kinds of authors that count, in the order of the breakdown on a PrChange line.
pub const FEEDBACK_KINDS: &[&str] = &["OWNER", "MEMBER", "COLLABORATOR", "bot", "self"];
/// Review states not counted when the body is empty (only an approval or dismissal mark). PENDING (a draft) is never
/// counted, even with a body.
const REVIEW_MARK_ONLY: &[&str] = &["APPROVED", "DISMISSED"];

/// One comment or review of the PR. It does not hold the body: that is data anyone outside can write, and the lead must
/// not read it as an instruction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeedbackItem {
    pub id: String,
    pub login: String,
    /// authorAssociation (author_association is read too)
    pub assoc: String,
    /// author.is_bot (or isBot), a login ending in `[bot]` or starting with `app/`, or a REST user.type of Bot ([`BotLookup`])
    pub bot: bool,
    /// viewerDidAuthor (the gh login wrote it)
    pub mine: bool,
    /// a review (one of reviews); false for one of comments
    pub review: bool,
}

impl FeedbackItem {
    /// The fields of gh pr view alone cannot decide whether it counts (no bot mark, not the gh login's, and an
    /// author_association that does not count). The real gh gives only the login for reviews and comments, with no bot mark
    /// ([`BotLookup`]).
    pub fn undecided(&self) -> bool {
        !self.bot && !self.mine && !FEEDBACK_ASSOC.contains(&self.assoc.as_str())
    }

    /// The kind that counts ([`FEEDBACK_KINDS`]); None when it does not count.
    pub fn kind(&self, login: Option<&str>) -> Option<&'static str> {
        if self.bot {
            return Some("bot");
        }
        if let Some(k) = FEEDBACK_ASSOC.iter().find(|a| **a == self.assoc) {
            return Some(k);
        }
        if self.mine || login.is_some_and(|l| !l.is_empty() && l.eq_ignore_ascii_case(&self.login))
        {
            return Some("self");
        }
        None
    }
}

/// The conclusion (CheckRun) or state (StatusContext) values of statusCheckRollup that mean failed.
pub const CHECK_FAILED: &[&str] = &[
    "FAILURE",
    "ERROR",
    "CANCELLED",
    "TIMED_OUT",
    "ACTION_REQUIRED",
    "STARTUP_FAILURE",
];

/// The failing word of a statusCheckRollup entry (conclusion, or the StatusContext state when empty), read with
/// [`CHECK_FAILED`].
pub fn check_failed_word(c: &Value) -> Option<&str> {
    let word = c
        .get("conclusion")
        .and_then(Value::as_str)
        .filter(|w| !w.is_empty())
        .or_else(|| c.get("state").and_then(Value::as_str))
        .unwrap_or("");
    CHECK_FAILED.contains(&word).then_some(word)
}

/// The name of a statusCheckRollup entry (CheckRun name or StatusContext context; `?` when neither).
pub fn check_name(c: &Value) -> &str {
    c.get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
        .or_else(|| c.get("context").and_then(Value::as_str))
        .unwrap_or("?")
}

/// The `bucket` words of `gh pr checks --json bucket` that count as a failed required check: `fail` (FAILURE, ERROR,
/// TIMED_OUT, ACTION_REQUIRED) and `cancel` (CANCELLED, which GitHub does not count as passed either).
pub const REQUIRED_FAILED_BUCKETS: &[&str] = &["fail", "cancel"];

/// `state` of a PR in the JSON of gh (OPEN, CLOSED, MERGED; any other word, or none, is kept as it is).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrState {
    Open,
    Closed,
    Merged,
    /// another word (empty when absent)
    Other(String),
}

impl Default for PrState {
    fn default() -> Self {
        PrState::Other(String::new())
    }
}

impl std::fmt::Display for PrState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl serde::Serialize for PrState {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl PrState {
    pub fn parse(word: &str) -> PrState {
        match word {
            "OPEN" => PrState::Open,
            "CLOSED" => PrState::Closed,
            "MERGED" => PrState::Merged,
            other => PrState::Other(other.to_string()),
        }
    }

    /// The word as gh writes it.
    pub fn as_str(&self) -> &str {
        match self {
            PrState::Open => "OPEN",
            PrState::Closed => "CLOSED",
            PrState::Merged => "MERGED",
            PrState::Other(w) => w,
        }
    }

    /// Merged or closed: the auto-merge record is stale.
    pub fn is_closed(&self) -> bool {
        matches!(self, PrState::Merged | PrState::Closed)
    }
}

/// The state of a PR (`gh pr view <number> --json PR_VIEW_FIELDS`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrView {
    pub state: PrState,
    /// CLEAN, BEHIND, BLOCKED, DIRTY, UNSTABLE, HAS_HOOKS, UNKNOWN (empty when absent)
    pub merge_state: String,
    /// autoMergeRequest: None when the field is absent (not read), Some(false) for null, Some(true) otherwise
    pub auto_merge: Option<bool>,
    /// mergeCommit.oid (hex only)
    pub merge_commit: Option<String>,
    /// headRefOid
    pub head: Option<String>,
    /// the required checks that failed or were cancelled, `<name> (<bucket>)` ([`pr_watch`] sets it; empty from
    /// [`pr_view`])
    pub required_failed: Vec<String>,
    /// the names of the required checks GitHub reports now ([`pr_watch`] sets it; empty from [`pr_view`] and when gh
    /// reports none)
    pub required_names: BTreeSet<String>,
    /// the required checks read before for this head and missing now (`crate::flow::mark_missing` sets it from the
    /// ledger): the PR is not read yet
    pub required_missing: Vec<String>,
    /// the PR number ([`pr_view`] sets it; the JSON number is not read)
    pub number: u64,
    /// reviews and comments, without bodies (thread replies, reviewThreads, are not read)
    pub feedback: Vec<FeedbackItem>,
}

impl PrView {
    pub fn from_json(v: &Value) -> PrView {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let auto_merge = v.get("autoMergeRequest").map(|a| !a.is_null());
        let merge_commit = v
            .pointer("/mergeCommit/oid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit()))
            .map(str::to_string);
        let head = v
            .get("headRefOid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut feedback = Vec::new();
        for (key, review) in [("reviews", true), ("comments", false)] {
            let Some(a) = v.get(key).and_then(Value::as_array) else {
                continue;
            };
            for c in a {
                if let Some(f) = feedback_item(c, review) {
                    feedback.push(f);
                }
            }
        }
        PrView {
            state: PrState::parse(&s("state")),
            merge_state: s("mergeStateStatus"),
            auto_merge,
            merge_commit,
            head,
            required_failed: Vec::new(),
            required_names: BTreeSet::new(),
            required_missing: Vec::new(),
            number: 0,
            feedback,
        }
    }

    /// The new reviews and comments that count (IDs not in `seen`), with their kinds.
    pub fn new_feedback(
        &self,
        seen: &BTreeSet<String>,
        login: Option<&str>,
    ) -> Vec<(String, &'static str)> {
        self.feedback
            .iter()
            .filter(|f| !seen.contains(&f.id))
            .filter_map(|f| f.kind(login).map(|k| (f.id.clone(), k)))
            .collect()
    }

    /// Whether an item needs the gh login to decide its kind (not a bot, and an author_association that does not count).
    pub fn needs_login(&self) -> bool {
        self.feedback.iter().any(FeedbackItem::undecided)
    }
}

/// Telling bots apart by the REST `user.type`. The real `gh pr view --json reviews,comments` gives only the login of the
/// author, with no bot mark, and a bot's authorAssociation is CONTRIBUTOR. So only when an author is undecided
/// ([`FeedbackItem::undecided`]) it reads `gh api repos/{owner}/{repo}/issues/<n>/comments` and `…/pulls/<n>/reviews`
/// (GET, `--paginate`) and marks as bot the `node_id` (the same as the id of gh pr view) whose `user.type` is Bot or
/// whose login ends in `[bot]`. IDs once read are remembered and not read again (wait --pr carries it through one wait).
/// When it cannot read them, it goes on without marking bots.
#[derive(Debug, Clone, Default)]
pub struct BotLookup {
    /// IDs already read by REST (including the ones it could not read)
    looked: BTreeSet<String>,
    bots: BTreeSet<String>,
}

impl BotLookup {
    /// Tells the bots among the undecided authors of `view` by REST and sets `bot`.
    pub fn apply(&mut self, gh: &Path, cwd: &Path, view: &mut PrView) {
        for (review, endpoint) in [
            (
                false,
                format!("repos/{{owner}}/{{repo}}/issues/{}/comments", view.number),
            ),
            (
                true,
                format!("repos/{{owner}}/{{repo}}/pulls/{}/reviews", view.number),
            ),
        ] {
            let ask: Vec<String> = view
                .feedback
                .iter()
                .filter(|f| f.review == review && f.undecided() && !self.looked.contains(&f.id))
                .map(|f| f.id.clone())
                .collect();
            if ask.is_empty() {
                continue;
            }
            if let Ok(r) = gh_ok(gh, &["api", &endpoint, "--paginate"], cwd, "api") {
                self.bots.extend(rest_bot_ids(&r.stdout));
            }
            self.looked.extend(ask);
        }
        for f in &mut view.feedback {
            if self.bots.contains(&f.id) {
                f.bot = true;
            }
        }
    }
}

/// The bot node_ids from a REST list of comments or reviews (`--paginate` prints one array per page, one after another).
fn rest_bot_ids(out: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for page in serde_json::Deserializer::from_str(out).into_iter::<Value>() {
        let Ok(Value::Array(a)) = page else {
            break;
        };
        for c in &a {
            let user = c.get("user");
            let s = |k: &str| user.and_then(|u| u.get(k)).and_then(Value::as_str);
            let bot = s("type") == Some("Bot") || s("login").is_some_and(|l| l.ends_with("[bot]"));
            if let (true, Some(id)) = (bot, c.get("node_id").and_then(Value::as_str)) {
                ids.push(id.to_string());
            }
        }
    }
    ids
}

/// `gh pr view <number> --json PR_VIEW_FIELDS`. A gh failure or output that is not JSON fails with exit 13. Undecided
/// authors are told apart by REST ([`BotLookup`], remembered only during this call).
pub fn pr_view(gh: &Path, cwd: &Path, n: u64) -> Res<PrView> {
    pr_view_with(gh, cwd, n, &mut BotLookup::default())
}

/// [`pr_view`] that carries the bot lookup in `bots` (so that a re-read in wait --pr does not read REST again).
fn pr_view_with(gh: &Path, cwd: &Path, n: u64, bots: &mut BotLookup) -> Res<PrView> {
    let v = gh_json(
        &gh_ok(
            gh,
            &["pr", "view", &n.to_string(), "--json", PR_VIEW_FIELDS],
            cwd,
            "pr view",
        )?,
        "pr view",
    )?;
    let mut view = PrView::from_json(&v);
    view.number = n;
    bots.apply(gh, cwd, &mut view);
    Ok(view)
}

/// [`pr_view_with`] and the required checks ([`required_checks`]): what the waits for a PR judge with
/// ([`PrView::change_in`]).
pub fn pr_watch(gh: &Path, cwd: &Path, n: u64, bots: &mut BotLookup) -> Res<PrView> {
    let mut view = pr_view_with(gh, cwd, n, bots)?;
    (view.required_names, view.required_failed) = required_checks(gh, cwd, n);
    Ok(view)
}

/// The names of the required checks of PR `n` and those whose bucket is in [`REQUIRED_FAILED_BUCKETS`], from
/// `gh pr checks <n> --required --json name,bucket` (GitHub's isRequired for this PR, so bnt reads no branch protection
/// or ruleset). The JSON decides, not the exit code: gh exits 1 on a failure and 8 while one is pending, and also 1 when
/// the PR has no checks yet (no JSON). Output that is not JSON (no checks, a gh error) gives none: the waits then go on
/// and read again. It does not tell that all required checks passed (gh leaves out a required check not reported yet,
/// and for a moment after a rerun of one); whether the PR can merge is GitHub's mergeStateStatus.
pub fn required_checks(gh: &Path, cwd: &Path, n: u64) -> (BTreeSet<String>, Vec<String>) {
    let Ok(r) = run_ext(
        gh,
        &[
            "pr",
            "checks",
            &n.to_string(),
            "--required",
            "--json",
            "name,bucket",
        ],
        cwd,
        gh_timeout(),
    ) else {
        return Default::default();
    };
    let Ok(Value::Array(a)) = serde_json::from_str::<Value>(r.stdout.trim()) else {
        return Default::default();
    };
    let names = a
        .iter()
        .filter_map(|c| c.get("name").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    let failed = a
        .iter()
        .filter_map(|c| {
            let bucket = c.get("bucket").and_then(Value::as_str)?;
            REQUIRED_FAILED_BUCKETS.contains(&bucket).then(|| {
                // the names are outside text (the YAML on the PR branch, outside services): shown on one line
                let name = c.get("name").and_then(Value::as_str).unwrap_or("?");
                format!("{} ({bucket})", crate::external::inline(name))
            })
        })
        .collect();
    (names, failed)
}

/// The gh login (`gh api user` login). None when it cannot be read (then it goes on without the login match).
pub fn gh_login(gh: &Path, cwd: &Path) -> Option<String> {
    let r = gh_ok(gh, &["api", "user"], cwd, "api user").ok()?;
    let v = gh_json(&r, "api user").ok()?;
    v.get("login")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// One review or comment (None without an id; also None for a draft review and for an approval or dismissal with an
/// empty body).
fn feedback_item(c: &Value, review: bool) -> Option<FeedbackItem> {
    let id = match c.get("id")? {
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    if review {
        let state = c.get("state").and_then(Value::as_str).unwrap_or("");
        let empty = c
            .get("body")
            .and_then(Value::as_str)
            .is_none_or(|b| b.trim().is_empty());
        if state == "PENDING" || (empty && REVIEW_MARK_ONLY.contains(&state)) {
            return None;
        }
    }
    let author = c.get("author").or_else(|| c.get("user"));
    let login = author
        .and_then(|a| a.get("login"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let flag = |a: Option<&Value>, k: &str| a.and_then(|a| a.get(k)).and_then(Value::as_bool);
    let bot = flag(author, "is_bot")
        .or_else(|| flag(author, "isBot"))
        .unwrap_or(false)
        || login.ends_with("[bot]")
        || login.starts_with("app/");
    let assoc = c
        .get("authorAssociation")
        .or_else(|| c.get("author_association"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mine = c
        .get("viewerDidAuthor")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(FeedbackItem {
        id,
        login,
        assoc,
        bot,
        mine,
        review,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rest_bots_from_pages() {
        let out = r#"[{"id":1,"node_id":"IC_a","user":{"login":"alice","type":"User"}},{"id":2,"node_id":"IC_b","user":{"login":"github-actions[bot]","type":"Bot"}}]
[{"id":3,"node_id":"IC_c","user":{"login":"odd[bot]"}},{"id":4,"user":{"type":"Bot"}}]"#;
        assert_eq!(rest_bot_ids(out), ["IC_b", "IC_c"]);
        assert!(rest_bot_ids("").is_empty());
        assert!(rest_bot_ids("Not Found").is_empty());
    }
}
