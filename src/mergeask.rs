//! Whether a merge needs the user's approval: the one function [`judge`]. It does when main-merge is on the always-ask
//! list that counts ([`Asks`]: the config's, or every item while the user is asked about everything), and in every
//! repository when the change hits an exception: its content ([`crate::exceptions`]), an `[[ask]]` of the default
//! branch's `bnt.toml`, or a change of `bnt.toml` that does more than add an `[[ask]]` ([`crate::repofile`]). What
//! cannot be read is a hit.
//!
//! A merge step that goes on because no approval is needed leaves a row in the ledger that says so ([`note_go`]).
//!
//! The reasons name secrets and resources and hold the text of hooks: they go to the lead and into a final or question,
//! never into a pull request, a commit or a comment on GitHub.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Value, json};

use crate::askall::{self, Asks};
use crate::config::Config;
use crate::decisions::Decision;
use crate::env::Env;
use crate::error::{Code, Fail, Reason, Res};
use crate::exceptions::{self, Kind, Repository, SettingsScope, Visibility};
use crate::ext::git::{DefaultBase, default_base, git, rev};
use crate::external::inline;
use crate::flow::{self, ASK_MERGE, short};
use crate::ledger::Ledger;
use crate::message;
use crate::names::{BIN, REPO_FILE};
use crate::records::JobFull;
use crate::repofile::{self, DefaultFile, OwnChange};
use crate::sync::REMOTE;

/// The most reasons shown of one hit, and paths of one `[[ask]]` (the rest is a count).
const SHOWN: usize = 3;

/// The `why` of the automerge events when a hit stopped auto-merge.
pub const WHY: &str = "exception";

/// The event of a merge step that went on without an approval ([`note_go`]), and with an op of the state of `bnt go`
/// ([`askall`]).
pub const EV_GO: &str = "go";
/// The key of a go row with the approval of the user (the answer's message ID) that covers the merge though nobody had to
/// ask for it. Absent when there is none: nobody approved the merge.
pub const GO_BY_USER: &str = "by_user";
/// The key in the event of a merge step that asking about everything stopped ([`note_go`]; the value is
/// [`askall::WHY`]). Such an event names no go, but no approval carries it either: when GitHub merged the PR before the
/// step was undone, nobody was asked.
pub const STEP_STOPPED: &str = "stopped";

/// The name of the hit for a change, or a part of it, that git cannot show.
const UNREADABLE: &str = "unreadable change";

/// One exception that the change hits, as a person reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// what the decision of a final or question must name
    pub name: String,
    /// the reasons, cut at [`SHOWN`]
    why: String,
}

impl Hit {
    fn new(name: &str, why: String) -> Hit {
        Hit {
            name: inline(name),
            why,
        }
    }

    pub fn line(&self) -> String {
        format!("- {}: {}", self.name, self.why)
    }
}

/// The answer of [`judge`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeAsk {
    /// main-merge is on the always-ask list that counts
    by_list: bool,
    /// the user is asked about everything ([`Asks::everything`])
    everything: Option<String>,
    hits: Vec<Hit>,
    /// None when the change was not judged (the list asks anyway, or there is no head)
    against: Option<Against>,
}

/// What a change was judged against.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Against {
    /// the commit of the base branch
    base: String,
    /// the commit whose `bnt.toml` was read (None without the file)
    repo_file: Option<String>,
}

/// Who asks [`judge`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    /// what the user is shown or answers, before the merge: every hit, from the refs that are there
    Look,
    /// right before a merge: the default branch is fetched first. When the list asks anyway, the hits matter only to a
    /// delegated approval, so without one git is not called
    Merge { delegated: bool },
}

/// Whether merging `head` (a commit in the git dir `dir`) of job `r` needs the user's approval, with the hits. git runs
/// here, so the caller holds no ledger transaction. `visibility` is asked only when it can change the answer.
pub fn judge(
    env: &Env,
    asks: &Asks,
    r: &JobFull,
    dir: &Path,
    head: &str,
    at: At,
    visibility: impl FnMut() -> Visibility,
) -> MergeAsk {
    let by_list = asks.has(ASK_MERGE);
    let base = r.base.as_deref().unwrap_or(crate::limits::BASE_DEFAULT);
    let (hits, against) = match at {
        At::Merge { delegated: false } if by_list => (Vec::new(), None),
        At::Merge { .. } => {
            fetch_default(dir, base);
            hits(dir, base, head, settings_scope(env, r), visibility)
        }
        At::Look => hits(dir, base, head, settings_scope(env, r), visibility),
    };
    MergeAsk {
        by_list,
        everything: asks.everything(),
        hits,
        against,
    }
}

/// [`judge`] for what the user is shown or answers: at the head of the job's integration branch. Without one there is no
/// change to judge, so only the list counts.
pub fn look(l: &mut Ledger, env: &Env, cfg: &Config, r: &JobFull) -> Res<MergeAsk> {
    let asks = l.read(|tx| Asks::read(tx, cfg, Some(&r.name)))?;
    let (Ok((repo, _)), Some(head)) = (flow::git_target(r), flow::integration_head(r)) else {
        return Ok(MergeAsk::without_head(&asks));
    };
    let known = l.read(|tx| flow::known_visibility(tx, &r.name))?;
    Ok(judge(env, &asks, r, &repo, &head, At::Look, || known))
}

fn hits(
    dir: &Path,
    base: &str,
    head: &str,
    settings: SettingsScope,
    visibility: impl FnMut() -> Visibility,
) -> (Vec<Hit>, Option<Against>) {
    let mut unreadable: Vec<String> = Vec::new();
    let mut repo_file = None;
    // the commit, so that every part is judged against the same one
    let from = match crate::readers::base_ref(dir, base).and_then(|b| commit_of(dir, &b)) {
        Ok(c) => c,
        Err(f) => return (vec![Hit::new(UNREADABLE, inline(&f.msg))], None),
    };
    let mut out = content_hits(dir, &from, head, settings, visibility).unwrap_or_else(|f| {
        unreadable.push(f.msg);
        Vec::new()
    });
    match ask_hits(dir, base, &from, head) {
        Ok((v, commit)) => {
            out.extend(v);
            repo_file = commit;
        }
        Err(f) => unreadable.push(f.msg),
    }
    match repofile::own_change(dir, &from, head) {
        Ok(OwnChange::SameOrAddsAsk) => {}
        Ok(OwnChange::Ask(why)) => out.push(Hit::new(REPO_FILE, some_of(&why, "; "))),
        Err(f) => unreadable.push(f.msg),
    }
    // the same git failure comes from each of the three
    unreadable.dedup();
    if !unreadable.is_empty() {
        let why: Vec<String> = unreadable.iter().map(|m| inline(m)).collect();
        out.push(Hit::new(UNREADABLE, some_of(&why, "; ")));
    }
    let against = Against {
        base: from,
        repo_file,
    };
    (out, Some(against))
}

fn commit_of(dir: &Path, name: &str) -> Res<String> {
    rev(dir, name)?.ok_or_else(|| {
        Fail::new(
            Code::External,
            format!("no commit at {name}"),
            format!("check the job's base ({BIN} show) and the branches of the repository"),
        )
    })
}

/// The hits of [`exceptions::hits`], one per kind and path.
fn content_hits(
    dir: &Path,
    base: &str,
    head: &str,
    settings: SettingsScope,
    mut visibility: impl FnMut() -> Visibility,
) -> Res<Vec<Hit>> {
    let read = |visibility| {
        let repository = Repository {
            visibility,
            settings,
        };
        exceptions::hits(dir, base, head, repository)
    };
    let mut found = read(Visibility::Other)?;
    // a private repository of the user only takes hits of this kind away
    if found.iter().any(|h| h.kind == Kind::Permission) && visibility() == Visibility::OwnPrivate {
        found = read(Visibility::OwnPrivate)?;
    }
    let mut groups: BTreeMap<(Kind, String), BTreeMap<String, usize>> = BTreeMap::new();
    for h in found {
        *groups
            .entry((h.kind, h.path))
            .or_default()
            .entry(h.reason)
            .or_default() += 1;
    }
    Ok(groups
        .into_iter()
        .map(|((kind, path), reasons)| {
            let reasons: Vec<String> = reasons
                .into_iter()
                .map(|(r, n)| if n == 1 { r } else { format!("{r} (x{n})") })
                .collect();
            Hit::new(&format!("{} {path}", word(kind)), some_of(&reasons, "; "))
        })
        .collect())
}

fn word(kind: Kind) -> &'static str {
    match kind {
        Kind::Permission => "permission",
        Kind::DataLoss => "data loss",
        Kind::Cost => "cost",
        Kind::Lock => "lock",
    }
}

/// The hits of the `[[ask]]` of the default branch, and the commit whose file was read (None without a file that can be
/// read). Prints the warnings of the file.
fn ask_hits(dir: &Path, base: &str, from: &str, head: &str) -> Res<(Vec<Hit>, Option<String>)> {
    match repofile::on_default_branch(dir, base)? {
        DefaultFile::Absent => Ok((Vec::new(), None)),
        DefaultFile::Read {
            file,
            commit,
            warnings,
        } => {
            for w in warnings {
                eprintln!("{BIN}: Warning: {w}");
            }
            let hits = repofile::hits(&file.asks, dir, from, head)?
                .iter()
                .map(|h| {
                    let paths: Vec<String> = h.paths.iter().map(|p| inline(p)).collect();
                    let why = format!("{} ({})", inline(&h.ask.why), some_of(&paths, ", "));
                    Hit::new(&h.ask.name, why)
                })
                .collect();
            Ok((hits, Some(commit)))
        }
        DefaultFile::Unreadable { commit, why } => {
            let hit = Hit::new(
                &format!("unreadable {REPO_FILE}"),
                format!(
                    "the default branch's {REPO_FILE} cannot be read at {} ({why}), nor can an earlier version",
                    short(&commit)
                ),
            );
            Ok((vec![hit], None))
        }
    }
}

/// The first [`SHOWN`] of `items`, and how many more there are.
fn some_of(items: &[String], sep: &str) -> String {
    let mut s = items
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(sep);
    if items.len() > SHOWN {
        s.push_str(&format!("{sep}and {} more", items.len() - SHOWN));
    }
    s
}

/// Whether the job's repository is the home settings repository (the git repository at `~/.claude`).
fn settings_scope(env: &Env, r: &JobFull) -> SettingsScope {
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    let home = env.home().ok().and_then(|h| real(&h.join(".claude")));
    let repo = r.repo.as_deref().and_then(|p| real(Path::new(p)));
    if home.is_some() && home == repo {
        SettingsScope::Home
    } else {
        SettingsScope::Repository
    }
}

/// Fetches the default branch of `origin`, so that its `bnt.toml` is the current one. A failure prints a warning and
/// the ref that is there counts.
fn fetch_default(dir: &Path, base: &str) {
    if !git(dir, &["remote", "get-url", REMOTE]).is_ok_and(|x| x.ok()) {
        return;
    }
    let branch = match default_base(dir) {
        DefaultBase::Origin(b) => b,
        DefaultBase::Fallback | DefaultBase::Stale(_) => base.to_string(),
    };
    let refspec = format!("+refs/heads/{branch}:refs/remotes/{REMOTE}/{branch}");
    let why = match git(dir, &["fetch", "-q", REMOTE, &refspec]) {
        Ok(x) if x.ok() => return,
        Ok(x) => x.why(),
        Err(f) => f.msg,
    };
    eprintln!(
        "{BIN}: Warning: cannot fetch {REMOTE}/{branch} ({}); the {REPO_FILE} that was fetched before counts",
        inline(&why)
    );
}

impl MergeAsk {
    /// The answer when there is no head to judge: what the list asks.
    pub fn without_head(asks: &Asks) -> MergeAsk {
        MergeAsk {
            by_list: asks.has(ASK_MERGE),
            everything: asks.everything(),
            hits: Vec::new(),
            against: None,
        }
    }

    /// Whether the merge needs the user's approval.
    pub fn needed(&self) -> bool {
        self.by_list || !self.hits.is_empty()
    }

    /// Whether only the user approves the merge, so that a delegated approval does not pass: there is a hit, or the user
    /// is asked about everything.
    pub fn user_only(&self) -> bool {
        !self.hits.is_empty() || self.everything.is_some()
    }

    pub fn hits(&self) -> &[Hit] {
        &self.hits
    }

    /// The names of the hits, separated by "; ".
    pub fn names(&self) -> String {
        let v: Vec<&str> = self.hits.iter().map(|h| h.name.as_str()).collect();
        v.join("; ")
    }

    fn lines(&self) -> String {
        let v: Vec<String> = self.hits.iter().map(Hit::line).collect();
        v.join("\n")
    }

    /// The lines of the hits for the lead who writes the final (empty without a hit).
    pub fn final_lines(&self) -> Vec<String> {
        if self.hits.is_empty() {
            return Vec::new();
        }
        let head = format!(
            "Exceptions: {} (the merge needs the user's approval; the decision that asks for it names each one)",
            self.hits.len()
        );
        std::iter::once(head)
            .chain(self.hits.iter().map(Hit::line))
            .collect()
    }

    /// How to ask for the approval, and the command `again` to run after it.
    fn ask_fix(&self, again: &str) -> String {
        if self.hits.is_empty() {
            return format!(
                "ask with {BIN} post question, or a final, that has \"- Approval: merge\". Run {again} again after the --approve merge answer"
            );
        }
        format!(
            "ask with {BIN} post question, or a final, that has \"- Approval: merge\" and names each exception in that decision ({}). Run {again} again after the --approve merge answer. Do not copy the reasons into a PR, a commit or a GitHub comment",
            self.names()
        )
    }

    /// The refusal of a merge without an approval, when a hit asks for it. `what` is the operation.
    pub fn refusal(&self, what: &str, again: &str) -> Option<Fail> {
        (!self.hits.is_empty()).then(|| {
            Fail::new(
                Code::Guard,
                format!(
                    "{what} needs the user's approval (--approve merge), because the change hits an exception that is always asked about. None in the ledger\n{}",
                    self.lines()
                ),
                self.ask_fix(again),
            )
        })
    }

    /// The names to give when the approval that is there does not count at this head (empty without a hit).
    pub fn name_note(&self) -> String {
        if self.hits.is_empty() {
            String::new()
        } else {
            format!(
                ". Name each exception that the change hits in that decision: {}",
                self.names()
            )
        }
    }

    /// Why the delegated approval `id` does not pass ([`MergeAsk::user_only`]).
    pub fn delegated_why(&self, id: i64) -> Option<String> {
        if !self.hits.is_empty() {
            return Some(format!(
                "the delegated approval (message {id}) does not pass a change that hits an exception:\n{}\n",
                self.lines()
            ));
        }
        self.everything.as_ref().map(|off| {
            format!(
                "the delegated approval (message {id}) does not pass while the user is asked about everything ({off}). "
            )
        })
    }

    /// The `why` of the event when [`MergeAsk::delegated_why`] stopped auto-merge.
    pub fn delegated_code(&self) -> &'static str {
        if self.hits.is_empty() {
            askall::WHY
        } else {
            WHY
        }
    }

    /// [`MergeAsk::ask_fix`] for a delegated approval that did not pass.
    pub fn delegated_fix(&self, again: &str) -> String {
        format!("ask the user, not the delegation: {}", self.ask_fix(again))
    }

    /// Refuses (exit 2) a decision that asks for the merge approval and does not name every hit, so that the user sees
    /// what they approve. `again` is the command to run again.
    pub fn check_named(&self, decisions: &[Decision], again: &str) -> Res<()> {
        // the longest first: a name inside a longer one does not count for the shorter
        let mut names: Vec<&str> = self.hits.iter().map(|h| h.name.as_str()).collect();
        names.sort_unstable_by_key(|n| (std::cmp::Reverse(n.len()), *n));
        names.dedup();
        for d in decisions.iter().filter(|d| asks_merge(d)) {
            let mut text = decision_text(d);
            let missing: Vec<&str> = names
                .iter()
                .copied()
                .filter(|n| !take_name(&mut text, n))
                .collect();
            let left: Vec<&Hit> = self
                .hits
                .iter()
                .filter(|h| missing.contains(&h.name.as_str()))
                .collect();
            if left.is_empty() {
                continue;
            }
            let lines: Vec<String> = left.iter().map(|h| h.line()).collect();
            let names: Vec<&str> = left.iter().map(|h| h.name.as_str()).collect();
            return Err(Fail::usage(
                format!(
                    "decision {} asks for the merge approval but does not name every exception that the change hits (not posted)\n{}",
                    d.n,
                    lines.join("\n")
                ),
                format!(
                    "write each name as it is here in decision {} ({}), then run {again} again",
                    d.n,
                    names.join("; ")
                ),
            ));
        }
        Ok(())
    }
}

/// The question that holds a merge at `head`: one of the job waits for its answer, and no approval carries the merge
/// (none is needed, and none of the user covers the head).
pub fn held_by_question(
    l: &mut Ledger,
    r: &JobFull,
    ask: &MergeAsk,
    head: &str,
) -> Res<Option<i64>> {
    if ask.needed() {
        return Ok(None);
    }
    let Some(id) = l.read(|tx| message::open_question(tx, &r.name))? else {
        return Ok(None);
    };
    Ok(match flow::user_covers(l, r, head)? {
        Some(_) => None,
        None => Some(id),
    })
}

/// Refuses (exit 5) a merge step that a question holds ([`held_by_question`]). `again` is the command to run after the
/// answer.
pub fn question_gate(
    l: &mut Ledger,
    r: &JobFull,
    ask: &MergeAsk,
    head: &str,
    again: &str,
) -> Res<()> {
    let Some(id) = held_by_question(l, r, ask, head)? else {
        return Ok(());
    };
    Err(Fail::new(
        Code::Guard,
        format!(
            "question {id} of this job waits for its answer, and no approval of the user carries this merge. Not merging until the answer"
        ),
        format!(
            "{}; after the answer, {again} ({BIN} withdraw {id} when the question is not needed any more)",
            crate::wait::bg_step("--message")
        ),
    )
    .with_reason(Reason::OpenQuestion))
}

/// Writes the go row of a merge step at `head` (events [`EV_GO`]: why nobody was asked) and names it in `step`, the data
/// of the event of that step. The caller writes both in one transaction. No row when the merge needs the approval: the
/// approval carries it.
///
/// It reads the state of `bnt go` again: when the user is asked about everything by now and the step does not rest on an
/// approval of the user (`by_user`, still the newest one), no row is written, `step` gets the key
/// [`STEP_STOPPED`] and the state is returned in words ([`askall::everything`]). The step must not go on then, and
/// undoes what it turned on.
#[must_use = "Some means that the merge step must stop"]
pub fn note_go(
    tx: &Connection,
    job: &str,
    ask: &MergeAsk,
    head: &str,
    pr: Option<u64>,
    by_user: Option<i64>,
    step: &mut Value,
) -> Res<Option<String>> {
    if let Some(off) = askall::everything(tx, job)? {
        let newest = crate::approval::approval(tx, job, "merge")?.map(|a| a.id);
        if by_user.is_none() || by_user != newest {
            step[STEP_STOPPED] = json!(askall::WHY);
            return Ok(Some(off));
        }
    }
    if ask.needed() {
        return Ok(None);
    }
    let Some(against) = &ask.against else {
        return Err(Fail::internal(format!(
            "a merge at {} goes on without an approval, but its change was not judged",
            short(head)
        )));
    };
    let mut go = json!({"head": head, "base": against.base, "repo_file": against.repo_file, "bnt": crate::VERSION, "pr": pr});
    if let Some(id) = by_user {
        go[GO_BY_USER] = json!(id);
    }
    step["go"] = json!(message::event(tx, Some(job), "lead", EV_GO, &go)?);
    Ok(None)
}

/// Whether the decision asks for the merge approval.
pub fn asks_merge(d: &Decision) -> bool {
    crate::approval::not_asked(std::slice::from_ref(d), &["merge"]).is_empty()
}

/// Takes `name` out of `text` at every place where it stands as a word of its own. False when there is none.
fn take_name(text: &mut String, name: &str) -> bool {
    let mut kept = String::with_capacity(text.len());
    let mut found = false;
    let mut at = 0;
    while let Some(i) = text[at..].find(name).map(|i| at + i) {
        let end = i + name.len();
        if stands_alone(&text[..i], name, &text[end..]) {
            found = true;
            kept.push_str(&text[at..i]);
            // the text on both sides must not become one word
            kept.push('\n');
            at = end;
        } else {
            // the next place may overlap this one
            let next = i + name.chars().next().map_or(1, char::len_utf8);
            kept.push_str(&text[at..next]);
            at = next;
        }
    }
    kept.push_str(&text[at..]);
    *text = kept;
    found
}

/// Whether `name` between `before` and `after` is no part of a longer word or path. Only an end of the name that is an
/// ASCII letter or digit can be, so Japanese text may touch it. A `.` after the name must end a sentence: before
/// anything else it may start a file extension.
fn stands_alone(before: &str, name: &str, after: &str) -> bool {
    let joins = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/');
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    let start = !word(name.chars().next()) || !before.chars().next_back().is_some_and(joins);
    let mut rest = after.chars();
    let end = !word(name.chars().next_back())
        || match rest.next() {
            Some('.') => rest
                .next()
                .is_none_or(|c| c.is_whitespace() || !c.is_ascii()),
            Some(c) => !joins(c),
            None => true,
        };
    start && end
}

/// Everything the decision says, on one line.
fn decision_text(d: &Decision) -> String {
    let options = d.options.join(" ");
    let all = [
        d.title.as_str(),
        &d.decide,
        &options,
        &d.recommend,
        &d.reason,
        &d.if_not,
        d.undo.as_deref().unwrap_or_default(),
        d.unverified.as_deref().unwrap_or_default(),
    ]
    .join(" ");
    all.split_whitespace().collect::<Vec<_>>().join(" ")
}
