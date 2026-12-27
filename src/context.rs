//! The context (whose call it is) and the binding of sessions.
//!
//! - Lead, worker, reviewer: `BANTO_ROLE`, `BANTO_JOB`, `BANTO_TASK`, `BANTO_BIND` and the bind and session_id of the
//!   terms table. Writes are allowed only when the bound session_id equals `CLAUDE_CODE_SESSION_ID` of the environment
//! - Banto: has no env. Both `HC_TERMINAL_ID` and the agent pid that `bnt banto register` wrote in the ledger must
//!   match (an SDK banto registers with its terminal name, and the host's claim remembers the hc address of
//!   `HC_TERMINAL_ID`)
//! - The UI (banto's screen): only `BANTO_ROLE=ui`. It is tied to no job, and it may write only the things listed in
//!   [`Role::Ui`], and only when the call does not come from below an agent the ledger knows ([`refuse_below_agent`])
//! - None of these (a person): read only
//!
//! The binding is done by `bnt hook session-start` (`src/hook.rs`) with [`bind_session`].

use rusqlite::{Connection, OptionalExtension, params};

use crate::env::{Env, HC_TERMINAL_VAR};
use crate::error::{Code, Fail, Res};
use crate::ledger;
use crate::names::{self, BIN};
use crate::timefmt;

crate::word::word_enum! {
    /// A role without its task: terms.role of the banto and the lead, convs.role, `BANTO_ROLE` and the label
    /// `banto.role`.
    pub enum RoleKind {
        Banto => "banto",
        Lead => "lead",
        Worker => "worker",
        Reviewer => "reviewer",
        Ui => "ui",
    }
}

crate::word::word_enum! {
    /// `terms.status`: the state of a terminal and its agent, one set of words for both surfaces. A terminal gets hc's
    /// states ([`crate::hc::Peer`], copied by the watcher, a delivery and a wait); an Agent SDK conversation writes its own
    /// state ([`crate::sdk::ConvState`]: the host's claim and `sdk state`, bnt's lost and close). NULL is a terminal
    /// registered with no state yet. Every write goes through [`set_status`].
    pub enum TermStatus {
        Idle => "idle",
        Working => "working",
        Blocked => "blocked",
        /// hc: the terminal ended or is not there
        Gone => "gone",
        /// hc: the agent ended its turn (`done` or `error`)
        Done => "done",
        /// hc: no status (the terminal does not report it)
        Other => "other",
        /// hc: the terminal is live but the role's agent died in it (only the shell is left; [`crate::hc::Peer::Dead`])
        Dead => "dead",
        /// SDK: the host went down or could not start
        Lost => "lost",
        /// SDK: the conversation was closed
        Closed => "closed",
    }
}

impl TermStatus {
    /// The state of a stored word. hc's older words `finished` and `error` read as gone and done (bnt writes neither
    /// now). None for any other word.
    pub fn read(word: &str) -> Option<TermStatus> {
        match word {
            "finished" => Some(TermStatus::Gone),
            "error" => Some(TermStatus::Done),
            w => TermStatus::parse(w),
        }
    }

    /// The hc state that delivery and a wait fall back to when hc does not answer. None for the words of an SDK
    /// conversation: its state is read from convs ([`crate::sdk::conv_peer`]), and a lost or closed terminal row
    /// tells nothing hc can be asked about (delivery defers; a wait reads it as unknown).
    pub fn peer(self) -> Option<crate::hc::Peer> {
        use crate::hc::Peer;
        match self {
            TermStatus::Idle => Some(Peer::Idle),
            TermStatus::Working => Some(Peer::Working),
            TermStatus::Blocked => Some(Peer::Blocked),
            TermStatus::Gone => Some(Peer::Gone),
            TermStatus::Done => Some(Peer::Done),
            TermStatus::Other => Some(Peer::Other),
            TermStatus::Dead => Some(Peer::Dead),
            TermStatus::Lost | TermStatus::Closed => None,
        }
    }
}

impl From<crate::hc::Peer> for TermStatus {
    fn from(p: crate::hc::Peer) -> TermStatus {
        use crate::hc::Peer;
        match p {
            Peer::Idle => TermStatus::Idle,
            Peer::Working => TermStatus::Working,
            Peer::Blocked => TermStatus::Blocked,
            Peer::Gone => TermStatus::Gone,
            Peer::Done => TermStatus::Done,
            Peer::Other => TermStatus::Other,
            Peer::Dead => TermStatus::Dead,
        }
    }
}

impl From<crate::sdk::ConvState> for TermStatus {
    fn from(c: crate::sdk::ConvState) -> TermStatus {
        use crate::sdk::ConvState;
        match c {
            ConvState::Idle => TermStatus::Idle,
            ConvState::Working => TermStatus::Working,
            ConvState::Blocked => TermStatus::Blocked,
            ConvState::Lost => TermStatus::Lost,
            ConvState::Closed => TermStatus::Closed,
        }
    }
}

/// When a copy of hc's state was known (epoch ms): the time hc gives with the state ([`AskedAt::of_hc`]), for `hc get`
/// and a line of hc events alike ([`crate::hc::get_state`]); else when the get was asked (taken right before it) or the
/// line was read. It is never newer than the state it describes. A store of that read writes it as status_at, and
/// loses to a status known or written at or after it ([`StatusWrite::Changed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskedAt(i64);

impl AskedAt {
    /// Now: take it before the ask.
    pub fn now() -> AskedAt {
        AskedAt(timefmt::now_ms())
    }

    /// A time hc gives with a state (`status_ms`: when the status word last changed; `finished_ms`: when it ended). The
    /// state was hc's at that time, so a line that waited in the pipe keeps the time of its state, not of its read.
    pub fn of_hc(ms: i64) -> AskedAt {
        AskedAt(ms)
    }
}

/// Which terms rows [`set_status`] writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusWrite<'a> {
    /// a copy of hc's state (the watcher, a delivery, a wait, next): only when the word changes, so status_at keeps
    /// when the state last changed, and only when the stored status_at is older than the time of the read. status_at
    /// becomes that time, so the row always holds the time of its value (or of a later Always or OfJob write), and a
    /// read of an older state never overwrites a newer one, in whichever order they are stored (a tie keeps the stored
    /// one)
    Changed(AskedAt),
    /// always, with status_at the given time of the write (an SDK conversation's state, written with the same time as
    /// convs.state_at)
    Always(i64),
    /// only while the row is still that job's (a stopped stray terminal), with status_at the given time
    OfJob(&'a str, i64),
}

/// x -> `status` in terms.status (transitions 57, 58 and 59 of stage 20a), with the status_at of `w`. True when a row
/// was written.
pub fn set_status(conn: &Connection, name: &str, status: TermStatus, w: StatusWrite) -> Res<bool> {
    let n = match w {
        StatusWrite::Changed(AskedAt(asked)) => conn.execute(
            "UPDATE terms SET status=?1, status_at=?2 WHERE name=?3 AND status IS NOT ?1 \
             AND (status_at IS NULL OR status_at < ?2)",
            params![status, asked, name],
        )?,
        StatusWrite::Always(now) => conn.execute(
            "UPDATE terms SET status=?1, status_at=?2 WHERE name=?3",
            params![status, now, name],
        )?,
        StatusWrite::OfJob(job, now) => conn.execute(
            "UPDATE terms SET status=?1, status_at=?2 WHERE name=?3 AND job=?4",
            params![status, now, name, job],
        )?,
    };
    Ok(n > 0)
}

/// The state of terminal `name` in the ledger (None: no row, no state yet, or a word that is not a state).
pub fn stored_status(conn: &Connection, name: &str) -> Res<Option<TermStatus>> {
    let w: Option<Option<String>> = conn
        .query_row(
            "SELECT status FROM terms WHERE name=?1",
            params![name],
            |r| r.get(0),
        )
        .optional()?;
    Ok(w.flatten().as_deref().and_then(TermStatus::read))
}

/// The name of the ui role (the value of `BANTO_ROLE`, the sender of messages, the actor of events).
pub const UI: &str = RoleKind::Ui.as_str();

/// What the ui role may run (for the refusal text).
fn ui_only() -> String {
    format!(
        "the {UI} role can run only {BIN} post answer (without --approve and --wait-ok), {BIN} ask answer, {BIN} perm answer, pause, resume, {BIN} go off, {BIN} reopen <job> (a lead that does not run) and {BIN} backlog keep, drop, hold and unhold"
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    Banto,
    Lead,
    Worker(String),
    Reviewer(String),
    /// The UI. Decided by `BANTO_ROLE=ui` alone and tied to no job. It may write only these (the source for what ui may
    /// write; the ui lines of `bnt help`, `bnt next` and `bnt whoami` say the same in short), and each of them is refused
    /// when the call comes from below an agent the ledger knows ([`Ctx::require_role`]; reads are not checked):
    /// - `post answer` (without `--approve` or `--wait-ok`)
    /// - `ask answer` (the answer to a ledger ask; only ui may run it; `src/ask.rs`)
    /// - `perm answer` (the answer to a permission prompt of an agent, never an approval; only ui may run it;
    ///   `src/perm.rs`)
    /// - `pause`, `resume` (pausing new starts)
    /// - `go off` (asking about everything; not `go on`; `src/askall.rs`)
    /// - `reopen <job>` of an open job whose lead does not run, without a request (`lifecycle::ui_may_reopen`)
    /// - `backlog keep`, `drop`, `hold`, `unhold` (not `close` or `add`; `src/backlog.rs`)
    Ui,
}

impl Role {
    /// The name used as a message recipient and an events actor (banto | lead | worker:<task> | reviewer:<task> | ui).
    pub fn addr(&self) -> String {
        match self {
            Role::Worker(t) | Role::Reviewer(t) => format!("{}:{t}", self.kind()),
            Role::Banto | Role::Lead | Role::Ui => self.kind().as_str().into(),
        }
    }

    /// The role without its task.
    pub fn kind(&self) -> RoleKind {
        match self {
            Role::Banto => RoleKind::Banto,
            Role::Lead => RoleKind::Lead,
            Role::Worker(_) => RoleKind::Worker,
            Role::Reviewer(_) => RoleKind::Reviewer,
            Role::Ui => RoleKind::Ui,
        }
    }

    /// The role of an address ([`Role::addr`]; None for any other word).
    pub fn from_addr(addr: &str) -> Option<Role> {
        let (kind, task) = match addr.split_once(':') {
            Some((k, t)) => (k, Some(t)),
            None => (addr, None),
        };
        match (RoleKind::parse(kind)?, task) {
            (RoleKind::Banto, None) => Some(Role::Banto),
            (RoleKind::Lead, None) => Some(Role::Lead),
            (RoleKind::Ui, None) => Some(Role::Ui),
            (RoleKind::Worker, Some(t)) => Some(Role::Worker(t.to_string())),
            (RoleKind::Reviewer, Some(t)) => Some(Role::Reviewer(t.to_string())),
            (RoleKind::Banto | RoleKind::Lead | RoleKind::Ui, Some(_))
            | (RoleKind::Worker | RoleKind::Reviewer, None) => None,
        }
    }

    pub fn task(&self) -> Option<&str> {
        match self {
            Role::Worker(t) | Role::Reviewer(t) => Some(t),
            _ => None,
        }
    }

    /// The job terminal of the role (None for the banto and the ui).
    pub fn job_term(&self) -> Option<JobTerm<'_>> {
        match self {
            Role::Lead => Some(JobTerm::Lead),
            Role::Worker(t) => Some(JobTerm::Worker(t)),
            Role::Reviewer(t) => Some(JobTerm::Reviewer(t)),
            Role::Banto | Role::Ui => None,
        }
    }

    pub fn parse(kind: &str, task: Option<&str>) -> Option<Role> {
        match (kind, task) {
            ("lead", _) => Some(Role::Lead),
            ("worker", Some(t)) => Some(Role::Worker(t.to_string())),
            ("reviewer", Some(t)) => Some(Role::Reviewer(t.to_string())),
            _ => None,
        }
    }
}

/// A terminal bnt starts for a job. The banto's terminal is not named from a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobTerm<'a> {
    Lead,
    Worker(&'a str),
    Reviewer(&'a str),
}

impl JobTerm<'_> {
    /// The one place that builds a terminal name from the job's short ([`names::TERM_PREFIX`] first).
    pub fn name(self, short: &str) -> String {
        let p = names::TERM_PREFIX;
        match self {
            JobTerm::Lead => format!("{p}{short}"),
            JobTerm::Worker(t) => format!("{p}{short}-{t}"),
            JobTerm::Reviewer(t) => format!("{p}{short}{}{t}", names::REVIEWER_TERM_SEP),
        }
    }

    pub fn role(self) -> Role {
        match self {
            JobTerm::Lead => Role::Lead,
            JobTerm::Worker(t) => Role::Worker(t.into()),
            JobTerm::Reviewer(t) => Role::Reviewer(t.into()),
        }
    }
}

/// The terminal name of a role of job `job`: the newest name in terms for the role, else a new name
/// ([`JobTerm::name`]). A job opened before [`names::TERM_PREFIX`] keeps the bare name of its rows (the ledger is not
/// rewritten), so a live terminal under that name is still found.
pub fn job_term(conn: &Connection, job: &str, short: &str, t: JobTerm) -> Res<String> {
    Ok(match latest_term(conn, &t.role().addr(), Some(job))? {
        Some(row) => row.name,
        None => t.name(short),
    })
}

/// terms.role holds the address ([`Role::addr`]).
impl rusqlite::types::FromSql for Role {
    fn column_result(v: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        let s = v.as_str()?;
        Role::from_addr(s).ok_or_else(|| {
            rusqlite::types::FromSqlError::Other(format!("not a role address: {s}").into())
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    /// writes are allowed
    Bound,
    /// read only (the reason)
    Unbound(String),
}

#[derive(Debug, Clone)]
pub struct Ctx {
    /// the role (None when it cannot be decided, a person reading status or show)
    pub role: Option<Role>,
    /// the job name of a lead, worker or reviewer
    pub job: Option<String>,
    /// the terminal (HC_TERMINAL_ID for the banto, else terms.name)
    pub term: Option<String>,
    pub binding: Binding,
    /// for the ui: the agents the ledger knows, which a write must not come from (empty for the other roles, which are
    /// not checked)
    pub agents: Vec<AgentPid>,
}

fn fix_unbound() -> String {
    format!("no binding; ask the banto to run {BIN} reopen <job>")
}

impl Ctx {
    pub fn none(reason: impl Into<String>) -> Ctx {
        Ctx {
            role: None,
            job: None,
            term: None,
            binding: Binding::Unbound(reason.into()),
            agents: Vec::new(),
        }
    }

    pub fn actor(&self) -> String {
        self.role
            .as_ref()
            .map(Role::addr)
            .unwrap_or_else(|| "human".into())
    }

    /// Call it before a write: exit 3 when the role cannot be decided, there is no binding, or the role is ui.
    pub fn require_writer(&self) -> Res<&Role> {
        let role = self.writer()?;
        if *role == Role::Ui {
            return Err(Fail::context(
                format!("this write cannot be run from the {} terminal", role.kind()),
                ui_only(),
            ));
        }
        Ok(role)
    }

    /// Whether there is a role and it is bound (ui passes too).
    fn writer(&self) -> Res<&Role> {
        let Some(role) = &self.role else {
            let why = match &self.binding {
                Binding::Unbound(r) => r.clone(),
                Binding::Bound => String::new(),
            };
            return Err(Fail::context(
                format!("this terminal has no role ({why})"),
                format!(
                    "as the banto, run {BIN} banto register first; leads and workers run it from a terminal {BIN} launched"
                ),
            ));
        };
        if let Binding::Unbound(why) = &self.binding {
            return Err(Fail::context(
                format!("called as {} but cannot write: {why}", role.kind()),
                fix_unbound(),
            ));
        }
        Ok(role)
    }

    /// Limits the writing roles (ui passes only when allowed has "ui"). Every write of the ui goes through here, so this
    /// is where a ui call from below an agent is refused ([`refuse_below_agent`]).
    pub fn require_role(&self, allowed: &[RoleKind], what: &str) -> Res<&Role> {
        let role = self.writer()?;
        if !allowed.contains(&role.kind()) {
            if *role == Role::Ui {
                return Err(Fail::context(
                    format!("{what} cannot be run from the {} terminal", role.kind()),
                    ui_only(),
                ));
            }
            return Err(Fail::context(
                format!("{what} cannot be run from the {} terminal", role.kind()),
                format!(
                    "run it from the terminal of: {}",
                    allowed
                        .iter()
                        .map(|k| k.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        if *role == Role::Ui {
            // the only place that starts ps: the reads of the ui do not come here
            refuse_below_agent(
                &self.agents,
                crate::sys::ancestors(usize::MAX),
                timefmt::now_ms(),
            )?;
        }
        Ok(role)
    }

    /// In a post answer by the ui role, refuses an approval (`--approve`) and a wait permission (`--wait-ok`): only the
    /// banto gives them (exit 15, reason ui-grant).
    pub fn refuse_ui_grants(&self, approve: bool, wait_ok: bool) -> Res<()> {
        if self.role != Some(Role::Ui) {
            return Ok(());
        }
        let what = match (approve, wait_ok) {
            (true, true) => "--approve and --wait-ok",
            (true, false) => "--approve",
            (false, true) => "--wait-ok",
            (false, false) => return Ok(()),
        };
        Err(Fail::new(
            Code::Unanswerable,
            format!(
                "the {} cannot give {what} (only the banto gives approvals and wait permission)",
                Role::Ui.kind()
            ),
            format!(
                "answer without {what} (the banto gives approvals and wait permission with {BIN} post answer from the banto's terminal)"
            ),
        )
        .with_reason(crate::error::Reason::UiGrant))
    }

    /// In a post answer by the ui role, refuses when a decision of the message being answered needs an approval (exit 15,
    /// reason `needs-approval`). The banto gives approvals with `--approve`; if ui answered first in text, it could not be
    /// answered again. A message without decisions, an old message without approve, and a message whose decisions all have
    /// an empty approve ("none") pass.
    pub fn refuse_ui_needs_approval(
        &self,
        message_id: i64,
        kind: crate::message::MessageKind,
        pts: &[crate::decisions::Decision],
    ) -> Res<()> {
        if self.role != Some(Role::Ui) {
            return Ok(());
        }
        let need: Vec<String> = pts
            .iter()
            .filter(|p| !p.approvals().is_empty())
            .map(|p| format!("decision {} ({})", p.n, p.approvals().join(", ")))
            .collect();
        if need.is_empty() {
            return Ok(());
        }
        Err(Fail::new(
            Code::Unanswerable,
            format!(
                "message {message_id} has decisions that need approval ({}), so the {} cannot answer it",
                need.join("; "),
                Role::Ui.kind()
            ),
            format!(
                "answer from the banto's terminal with {BIN} post answer {message_id} --approve <kind>{} (ask with the buttons and put the job name or #PR in the question)",
                crate::message::wait_choice_hint(kind)
            ),
        )
        .with_reason(crate::error::Reason::NeedsApproval))
    }

    pub fn job_name(&self) -> Res<&str> {
        self.job
            .as_deref()
            .ok_or_else(|| Fail::context("no job in context", "run it from the lead's terminal"))
    }
}

/// A row of terms.
#[derive(Debug, Clone)]
pub struct TermRow {
    pub name: String,
    pub job: Option<String>,
    pub role: Role,
    pub session_id: Option<String>,
}

fn term_by_bind(conn: &Connection, bind: &str) -> Res<Option<TermRow>> {
    Ok(conn
        .query_row(
            "SELECT name, job, role, session_id FROM terms WHERE bind=?1",
            params![bind],
            |r| {
                Ok(TermRow {
                    name: r.get(0)?,
                    job: r.get(1)?,
                    role: r.get(2)?,
                    session_id: r.get(3)?,
                })
            },
        )
        .optional()?)
}

/// The newest terminal row of a role ([`latest_term`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestTerm {
    pub name: String,
    pub session_id: Option<String>,
    pub status: Option<TermStatus>,
}

/// The newest terminal of the role address `role` (in job `job`; any job for None): the one read of the recipient's,
/// the banto's and the lead's terminal. Newest is the row registered last (terms `rowid`: the order rows were first
/// written; [`register_term`] keeps it when it registers the same name again, and names are fixed per role and job),
/// not the row whose state changed last (status_at changes with every state the watcher or a delivery copies).
pub fn latest_term(conn: &Connection, role: &str, job: Option<&str>) -> Res<Option<LatestTerm>> {
    Ok(conn
        .query_row(
            "SELECT name, session_id, status FROM terms WHERE role=?1 AND (?2 IS NULL OR job=?2)
             ORDER BY rowid DESC LIMIT 1",
            params![role, job],
            |r| {
                Ok(LatestTerm {
                    name: r.get(0)?,
                    session_id: r.get(1)?,
                    status: r
                        .get::<_, Option<String>>(2)?
                        .as_deref()
                        .and_then(TermStatus::read),
                })
            },
        )
        .optional()?)
}

pub fn banto_term(conn: &Connection) -> Res<Option<String>> {
    Ok(latest_term(conn, "banto", None)?.map(|t| t.name))
}

/// When `HC_TERMINAL_ID` is the banto's terminal in the ledger, returns the registered terminal name. It must equal
/// the terminal name itself or the hc address remembered for that terminal (an SDK banto registers with the terminal
/// name `banto-sdk-<number>`, while the agent's `HC_TERMINAL_ID` is the hc address; the host's claim remembers the
/// address).
pub fn banto_term_of(conn: &Connection, hc: &str) -> Res<Option<String>> {
    let Some(t) = banto_term(conn)? else {
        return Ok(None);
    };
    let same = t == hc || term_addr(conn, &t)?.as_deref() == Some(hc);
    Ok(same.then_some(t))
}

/// Remembers the hc address of a terminal (removed when it equals the terminal name or is absent; from the claim of an
/// SDK host).
pub fn set_term_addr(conn: &Connection, name: &str, addr: Option<&str>) -> Res<()> {
    match addr.filter(|a| *a != name) {
        Some(a) => ledger::meta_put(conn, &term_addr_key(name), a),
        None => ledger::meta_del(conn, &term_addr_key(name)).map(|_| ()),
    }
}

/// Decides the context. When it cannot be decided it returns no role (read only); a mismatch in env is exit 3.
pub fn resolve(conn: &Connection, env: &Env) -> Res<Ctx> {
    let role_var = names::env_var("ROLE");
    if let Some(kind) = env.banto("ROLE") {
        let task = env.banto("TASK");
        // the UI is tied to no job (BANTO_JOB, BANTO_TASK and BANTO_BIND are not read); it is ui even on the banto's terminal
        if kind == UI {
            return Ok(Ctx {
                role: Some(Role::Ui),
                job: None,
                term: env.get(HC_TERMINAL_VAR).map(str::to_string),
                binding: Binding::Bound,
                agents: agent_pids(conn)?,
            });
        }
        if kind == "banto" {
            return Err(Fail::context(
                format!("{role_var}=banto is not used"),
                format!(
                    "the banto has no env; unset {role_var} and register with {BIN} banto register"
                ),
            ));
        }
        let role = Role::parse(kind, task).ok_or_else(|| {
            Fail::context(
                format!(
                    "unknown {role_var}={kind} ({} is needed, or the role name is wrong)",
                    names::env_var("TASK")
                ),
                format!(
                    "{role_var} is one of lead, worker, reviewer, {UI} (worker and reviewer also need {})",
                    names::env_var("TASK")
                ),
            )
        })?;
        let job = env.banto("JOB").ok_or_else(|| {
            Fail::context(
                format!("no {}", names::env_var("JOB")),
                format!("run it from a terminal {BIN} launched"),
            )
        })?;
        let exists: i64 = conn.query_row(
            "SELECT count(*) FROM jobs WHERE name=?1",
            params![job],
            |r| r.get(0),
        )?;
        if exists == 0 {
            return Err(Fail::context(
                format!("job {job} is not in the ledger"),
                format!(
                    "check the value of {} and the {} root ({})",
                    names::env_var("JOB"),
                    BIN,
                    names::env_var(names::ROOT)
                ),
            ));
        }
        let Some(bind) = env.banto("BIND") else {
            return Ok(Ctx {
                role: Some(role),
                job: Some(job.into()),
                term: None,
                binding: Binding::Unbound(format!("no {}", names::env_var("BIND"))),
                agents: Vec::new(),
            });
        };
        let Some(t) = term_by_bind(conn, bind)? else {
            return Ok(Ctx {
                role: Some(role),
                job: Some(job.into()),
                term: None,
                binding: Binding::Unbound("bind is not in the ledger".into()),
                agents: Vec::new(),
            });
        };
        // terms.role is the role and the task (worker:<task>, reviewer:<task>); changing BANTO_TASK cannot make it another task
        if t.job.as_deref() != Some(job) || t.role != role {
            return Err(Fail::context(
                format!(
                    "the ledger for bind (job {}, role {}) differs from the env (job {job}, role {})",
                    t.job.as_deref().unwrap_or("-"),
                    t.role.addr(),
                    role.addr()
                ),
                "check that you are not calling from another job's terminal",
            ));
        }
        let kind = crate::agent::running(env);
        let binding = match (&t.session_id, crate::agent::profile(kind).session_id_var) {
            (None, _) => Binding::Unbound("not bound by SessionStart".into()),
            (Some(bound), Some(var)) => match env.get(var) {
                None => Binding::Unbound(format!("no {var}")),
                Some(now) if bound != now => {
                    Binding::Unbound("called from another session (a child agent)".into())
                }
                Some(_) => Binding::Bound,
            },
            // an agent that puts no session ID in its Bash: the agent pid SessionStart remembered for the terminal
            (Some(_), None) => match (term_pid(conn, &t.name)?, crate::agent::caller_pid(kind, env)) {
                (Some(at_start), Some(now)) if at_start == now => Binding::Bound,
                _ => Binding::Unbound(
                    "not the agent the terminal started with (its pid differs from the one SessionStart remembered)"
                        .into(),
                ),
            },
        };
        return Ok(Ctx {
            role: Some(role),
            job: Some(job.into()),
            term: Some(t.name),
            binding,
            agents: Vec::new(),
        });
    }

    if let Some(hc) = env.get(HC_TERMINAL_VAR) {
        if let Some(term) = banto_term_of(conn, hc)? {
            let term = term.as_str();
            // child agents inherit the terminal ID, so the pid of the agent that registered must match too
            let fix = format!("as the banto, run {BIN} banto register again in this agent session");
            let Some(registered) = term_pid(conn, term)? else {
                return Ok(Ctx::none(format!(
                    "the banto registration has no agent pid (old registration). {fix}"
                )));
            };
            if !is_banto(
                conn,
                None,
                crate::agent::caller_pid(crate::agent::running(env), env),
            )? {
                return Ok(Ctx::none(format!(
                    "terminal {term} is the banto, but this is not the agent that registered (pid {registered}). {fix}"
                )));
            }
            return Ok(Ctx {
                role: Some(Role::Banto),
                job: None,
                term: Some(term.into()),
                binding: Binding::Bound,
                agents: Vec::new(),
            });
        }
        return Ok(Ctx::none(format!(
            "terminal {hc} is not registered as the banto"
        )));
    }
    Ok(Ctx::none(format!(
        "neither {role_var} nor {HC_TERMINAL_VAR}"
    )))
}

/// A `term` event (the one SQL that writes events is [`crate::message::event`])
fn event(conn: &Connection, job: Option<&str>, actor: &str, data: &serde_json::Value) -> Res<()> {
    crate::message::event(conn, job, actor, "term", data).map(|_| ())
}

/// Writes the terminal and the bind in the ledger (start, reopen, worker and reviewer call it before they start the agent;
/// there is no session_id yet). A restart clears the old terminal state (gone and so on). A name that another (job, role)
/// of a job not done holds is refused ([`refuse_held_name`]).
pub fn register_term(conn: &Connection, name: &str, job: &str, role: &Role, bind: &str) -> Res<()> {
    refuse_held_name(conn, name, job, role)?;
    ledger::meta_del(conn, &term_addr_key(name))?;
    ledger::meta_del(conn, &term_pid_key(name))?;
    conn.execute(
        "INSERT INTO terms(name, job, role, bind, session_id, status_at) VALUES (?1, ?2, ?3, ?4, NULL, ?5)
         ON CONFLICT(name) DO UPDATE SET job=excluded.job, role=excluded.role, bind=excluded.bind,
           session_id=NULL, status=NULL, status_at=excluded.status_at",
        params![name, job, role.addr(), bind, timefmt::now_ms()],
    )?;
    event(
        conn,
        Some(job),
        &role.addr(),
        &serde_json::json!({"op": "register", "term": name}),
    )
}

/// One terminal name belongs to one live (job, role): the delivery lock is keyed by the name and the wait lock by the
/// (job, role), so two live owners of one name would share deliveries and fight over the row. [`JobTerm::name`] can give
/// the same name to two roles (short `conv` with worker `cursor` and short `conv-cursor`), and a reviewer opened before
/// [`names::REVIEWER_TERM_SEP`] kept `<short>-<task>-reviewer`, the name of worker `<task>-reviewer`. The same (job,
/// role) may register again (reopen, a restart), and a done job's name is free.
/// [`register_term`] runs it as the last check in its transaction; worker and reviewer also run it before they look at or
/// stop the terminal, so that they never stop or report on another role's terminal.
pub fn refuse_held_name(conn: &Connection, name: &str, job: &str, role: &Role) -> Res<()> {
    let held: Option<(String, Role, Option<crate::records::JobState>)> = conn
        .query_row(
            "SELECT t.job, t.role, j.state FROM terms t LEFT JOIN jobs j ON j.name = t.job
             WHERE t.name = ?1 AND t.job IS NOT NULL",
            [name],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((owner, owner_role, state)) = held else {
        return Ok(());
    };
    let live = state.is_some_and(|s| s != crate::records::JobState::Done);
    if !live || (owner == job && owner_role == *role) {
        return Ok(());
    }
    Err(Fail::new(
        Code::Usage,
        format!(
            "terminal name {name} is held by the {} of job {owner}, which is not done",
            owner_role.addr()
        ),
        "use another short or task name (no terminal was started)",
    ))
}

fn term_addr_key(name: &str) -> String {
    format!("term_addr:{name}")
}

/// The `HC_TERMINAL_ID` (an hc address such as `t7`) when it was bound at startup. Kept in the ledger meta, so that a
/// rebind can match it even when terms.name is an hc name.
pub fn term_addr(conn: &Connection, name: &str) -> Res<Option<String>> {
    ledger::meta_get(conn, &term_addr_key(name))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindOutcome {
    /// bound for the first time (startup)
    Bound,
    /// bound again (clear, compact or resume from the same terminal)
    Rebound,
    /// nothing done (the reason)
    Ignored(String),
}

fn term_pid_key(name: &str) -> String {
    format!("term_pid:{name}")
}

/// Deletes the per-terminal meta rows of terminal `name`: `term_pid:`, `term_addr:` and the Stop hook marks of its
/// bind (`hook_stop_last:`, `hook_stop_report:`, `hook_turn_end:`, `hook_hc_osc:`). Called when the terminal is stopped
/// and marked gone ([`crate::workers`]'s stop of a worker or reviewer) and when its job is cleaned up at finish
/// ([`crate::workers::forget_job`]). Nothing reads them after that: a restarted terminal registers again
/// ([`register_term`] sets them anew, with a new bind), and the pid readers skip terminals that are not alive.
pub fn forget_term_meta(conn: &Connection, name: &str) -> Res<()> {
    let bind: Option<String> = conn
        .query_row("SELECT bind FROM terms WHERE name=?1", params![name], |r| {
            r.get(0)
        })
        .optional()?
        .flatten();
    ledger::meta_del(conn, &term_pid_key(name))?;
    ledger::meta_del(conn, &term_addr_key(name))?;
    if let Some(b) = bind {
        ledger::meta_del(conn, &crate::hook::stop_key(&b))?;
        ledger::meta_del(conn, &crate::hook::report_key(&b))?;
        ledger::meta_del(conn, &crate::hook::turn_end_key(&b))?;
        ledger::meta_del(conn, &format!("{}:{b}", names::HC_OSC_META))?;
    }
    Ok(())
}

/// The agent pid when it was bound at startup (the hook's parent; a rebind checks with it that it is the terminal's
/// first agent).
pub fn term_pid(conn: &Connection, name: &str) -> Res<Option<u32>> {
    Ok(ledger::meta_get(conn, &term_pid_key(name))?.and_then(|v| v.parse().ok()))
}

/// Whether the terminal of `bind` is in the ledger without the agent pid that SessionStart remembers (its SessionStart
/// hook has not run). False for a bind that is not in the ledger.
pub fn lacks_start_mark(conn: &Connection, bind: &str) -> Res<bool> {
    Ok(match term_by_bind(conn, bind)? {
        Some(t) => term_pid(conn, &t.name)?.is_none(),
        None => false,
    })
}

/// The agent pids of the workers and reviewers in the ledger (remembered at startup) → (job, role). Closed jobs are left
/// out. The PreToolUse hook uses it to tell roles apart (src/pretool.rs).
pub fn worker_pids(conn: &Connection) -> Res<std::collections::HashMap<u32, (String, Role)>> {
    let mut st = conn.prepare(
        "SELECT t.job, t.role, m.value FROM terms t
         JOIN meta m ON m.key = 'term_pid:' || t.name
         JOIN jobs r ON r.name = t.job
         WHERE (t.role LIKE 'worker:%' OR t.role LIKE 'reviewer:%') AND r.state <> 'done'",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let mut out = std::collections::HashMap::new();
    for row in rows {
        let (job, role, pid) = row?;
        let Some((kind, task)) = role.split_once(':') else {
            continue;
        };
        if let (Some(role), Ok(pid)) = (Role::parse(kind, Some(task)), pid.parse::<u32>()) {
            out.insert(pid, (job, role));
        }
    }
    Ok(out)
}

/// The agent pids of the leads in the ledger (remembered at startup) → job. Closed jobs are left out. The PreToolUse
/// hook uses it to tell a lead's `bnt wait … &`, merges into main and publishing (src/pretool.rs).
pub fn lead_pids(conn: &Connection) -> Res<std::collections::HashMap<u32, String>> {
    let mut st = conn.prepare(
        "SELECT t.job, m.value FROM terms t
         JOIN meta m ON m.key = 'term_pid:' || t.name
         JOIN jobs r ON r.name = t.job
         WHERE t.role = 'lead' AND r.state <> 'done'",
    )?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = std::collections::HashMap::new();
    for row in rows {
        let (job, pid) = row?;
        if let Ok(pid) = pid.parse::<u32>() {
            out.insert(pid, job);
        }
    }
    Ok(out)
}

/// An agent the ledger knows: the banto's, or one of a role of a job that is not done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPid {
    pub term: String,
    pub pid: u32,
    /// When the ledger last recorded this agent with its pid, so the agent started before it (epoch ms; None when the
    /// ledger does not tell).
    pub seen_at: Option<i64>,
}

/// How much later than [`AgentPid::seen_at`] a process must have started to be read as another one (the clock may have
/// been set in between).
const PID_REUSE_SLACK_MS: i64 = 60_000;

impl AgentPid {
    /// Whether `p` is this agent. A process that started after the agent was recorded only got the pid of an agent that
    /// died.
    fn is(&self, p: &crate::sys::Parent, now: i64) -> bool {
        let started = p
            .age
            .and_then(|a| i64::try_from(a.as_millis()).ok())
            .map(|a| now - a);
        let reused = matches!((started, self.seen_at),
            (Some(start), Some(seen)) if start > seen + PID_REUSE_SLACK_MS);
        p.pid == self.pid && !reused
    }
}

/// The agents of the banto and of every role of a job that is not done: the pid SessionStart or `bnt banto register`
/// remembered, and for an Agent SDK conversation also the pid its host claimed with (the claude it started).
pub fn agent_pids(conn: &Connection) -> Res<Vec<AgentPid>> {
    let mut st = conn.prepare(&format!(
        "SELECT t.name, CAST(m.value AS INTEGER),
                (SELECT max(e.at) FROM events e WHERE e.job IS t.job AND e.ev='term'
                   AND json_extract(e.data, '$.pid') = CAST(m.value AS INTEGER))
         FROM terms t JOIN meta m ON m.key = 'term_pid:' || t.name LEFT JOIN jobs r ON r.name = t.job
         WHERE t.role = 'banto' OR r.state <> 'done'
         UNION ALL
         SELECT term, owner_pid, state_at FROM convs
         WHERE surface = '{sdk}' AND owner_pid IS NOT NULL AND {open}
           AND (job IS NULL OR job IN (SELECT name FROM jobs WHERE state <> 'done'))",
        sdk = crate::limits::SURFACE_SDK,
        open = crate::sdk::not_ended_sql(),
    ))?;
    let rows = st.query_map([], |r| {
        Ok(AgentPid {
            term: r.get(0)?,
            pid: r.get(1)?,
            seen_at: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Refuses a write of the ui that comes from below one of `agents`, up to the top of the processes, so that an agent
/// does not answer in the user's place by a slip, also from inside a script. It also refuses when it cannot tell
/// (`parents` is None, or does not reach the top). Not a wall: a process cut off from its parents passes
/// (docs/contributing/ask-rules-enforcement.md).
fn refuse_below_agent(
    agents: &[AgentPid],
    parents: Option<crate::sys::Parents>,
    now: i64,
) -> Res<()> {
    let refuse = |msg: String, fix: String| {
        Err(Fail::context(msg, fix).with_reason(crate::error::Reason::UiFromAgent))
    };
    let unknown = |why: &str| {
        refuse(
            format!(
                "cannot tell whether an agent made this {UI} call: {why} (nothing was written)"
            ),
            format!("run the same command again. If it keeps failing, check ps with {BIN} doctor"),
        )
    };
    let Some(parents) = parents else {
        return unknown("the list of processes cannot be read");
    };
    if let Some(a) = agents
        .iter()
        .find(|a| parents.procs.iter().any(|p| a.is(p, now)))
    {
        return refuse(
            format!(
                "this {UI} call comes from below the agent of terminal {} (pid {}) (nothing was written)",
                a.term, a.pid
            ),
            format!(
                "an agent asks the user with {BIN} {} (a lead: {BIN} post question) and does not answer it. If you are a person and your screen was started from an agent's terminal, start the screen again from a terminal outside it",
                names::ASK_CMD
            ),
        );
    }
    if !parents.to_top {
        return unknown("its parent processes cannot be followed to the top");
    }
    Ok(())
}

/// The permission mode a SessionStart input names, against the mode bnt launched the role with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeSeen<'a> {
    /// the input has no `permission_mode`
    Unknown,
    /// the same mode as the launch
    Same,
    /// another mode (a resumed session that kept its saved mode)
    Other(&'a str),
}

fn resume_key(bind: &str) -> String {
    format!("resume_of:{bind}")
}

/// Marks the bind of a launch that resumes the saved session `sid` (written with [`register_term`], before the agent
/// starts): only that session's `resume` binds it ([`bind_session`]).
pub fn mark_resume(conn: &Connection, bind: &str, sid: &str) -> Res<()> {
    ledger::meta_put(conn, &resume_key(bind), sid)
}

/// The value of a resume mark whose session came back in another permission mode: nothing binds the bind any more
/// (not even a startup, so a child agent cannot take it), and the launch stops waiting ([`resume_refused`]).
const RESUME_REFUSED: &str = "";

/// Removes the resume mark of a bind (a resume that did not start; its terminal gets a new bind).
pub fn forget_resume(conn: &Connection, bind: &str) -> Res<()> {
    ledger::meta_del(conn, &resume_key(bind)).map(|_| ())
}

/// Whether [`bind_session`] refused the resume of a marked bind (its session came back in another permission mode).
pub fn resume_refused(conn: &Connection, bind: &str) -> Res<bool> {
    Ok(ledger::meta_get(conn, &resume_key(bind))?.as_deref() == Some(RESUME_REFUSED))
}

/// The session that terminal `term` of (job, role) was bound to last: terms.session_id, else the newest row of
/// term_sessions. Read before [`register_term`] clears terms.session_id.
pub fn saved_session(conn: &Connection, term: &str, job: &str, role: &Role) -> Res<Option<String>> {
    let now: Option<String> = conn
        .query_row(
            "SELECT session_id FROM terms WHERE name=?1 AND job=?2 AND role=?3 AND session_id IS NOT NULL",
            params![term, job, role.addr()],
            |r| r.get(0),
        )
        .optional()?;
    if now.is_some() {
        return Ok(now);
    }
    Ok(conn
        .query_row(
            "SELECT session_id FROM term_sessions WHERE term=?1 AND job=?2 AND role=?3 ORDER BY at DESC, rowid DESC LIMIT 1",
            params![term, job, role.addr()],
            |r| r.get(0),
        )
        .optional()?)
}

/// Called from the SessionStart hook.
///
/// - `startup`: binds only a bind that is not bound yet (a child agent cannot bind again) and not marked for a resume
///   ([`mark_resume`]). It remembers `hc_terminal` (the hc address) and `agent_pid` (the pid of the agent that called
///   the hook)
/// - `resume` of a bind marked for a resume: binds only the marked session, in the launch's permission mode (`mode`
///   [`ModeSeen::Other`] marks it refused, so nothing binds it and the launch stops waiting and starts fresh). It
///   remembers the same as startup
/// - `clear`, `resume`: binds again only when `hc_terminal` equals terms.name or the remembered address **and**
///   `agent_pid` equals the pid remembered at startup (a child agent inherits the same HC_TERMINAL_ID, so the terminal
///   alone cannot tell them apart)
/// - `compact`: does not bind again (it assumes that compact keeps the session_id; unverified)
pub fn bind_session(
    conn: &Connection,
    bind: &str,
    session_id: &str,
    source: &str,
    hc_terminal: Option<&str>,
    agent_pid: Option<u32>,
    mode: ModeSeen,
) -> Res<BindOutcome> {
    let Some(t) = term_by_bind(conn, bind)? else {
        return Ok(BindOutcome::Ignored("bind is not in the ledger".into()));
    };
    let marked = ledger::meta_get(conn, &resume_key(bind))?;
    let outcome = match (source, &t.session_id, &marked) {
        ("resume", None, Some(m)) if m != session_id => {
            return Ok(BindOutcome::Ignored(
                "the bind is marked for the resume of another session".into(),
            ));
        }
        ("resume", None, Some(_)) => match mode {
            ModeSeen::Other(m) => {
                ledger::meta_put(conn, &resume_key(bind), RESUME_REFUSED)?;
                return Ok(BindOutcome::Ignored(format!(
                    "the resumed session runs in permission mode {m}, not the launch's"
                )));
            }
            ModeSeen::Unknown | ModeSeen::Same => {
                forget_resume(conn, bind)?;
                BindOutcome::Bound
            }
        },
        ("startup", None, Some(_)) => {
            return Ok(BindOutcome::Ignored(
                "the bind is marked for a resume (startup does not bind it)".into(),
            ));
        }
        (_, _, _) => {
            return bind_unmarked(conn, &t, bind, session_id, source, hc_terminal, agent_pid);
        }
    };
    write_binding(
        conn,
        &t,
        bind,
        session_id,
        source,
        hc_terminal,
        agent_pid,
        outcome,
    )
}

/// [`bind_session`] of a bind that is not marked for a resume (or already bound).
fn bind_unmarked(
    conn: &Connection,
    t: &TermRow,
    bind: &str,
    session_id: &str,
    source: &str,
    hc_terminal: Option<&str>,
    agent_pid: Option<u32>,
) -> Res<BindOutcome> {
    let outcome = match (source, &t.session_id) {
        ("startup", None) => BindOutcome::Bound,
        ("startup", Some(s)) if s == session_id => {
            return Ok(BindOutcome::Ignored(
                "already bound to the same session".into(),
            ));
        }
        ("startup", Some(_)) => {
            return Ok(BindOutcome::Ignored(
                "already bound to another session (startup does not rebind)".into(),
            ));
        }
        ("compact", _) => {
            return Ok(BindOutcome::Ignored(
                "compact does not rebind (session_id is assumed unchanged)".into(),
            ));
        }
        ("clear" | "resume", _) => {
            if t.session_id.is_none() {
                // only startup binds (so that a child agent (`claude --resume`) does not bind first)
                return Ok(BindOutcome::Ignored(
                    "not bound by startup yet (sources other than startup only rebind)".into(),
                ));
            }
            let addr = term_addr(conn, &t.name)?;
            let same = hc_terminal.is_some_and(|h| h == t.name || addr.as_deref() == Some(h));
            if !same {
                return Ok(BindOutcome::Ignored(
                    "the terminal differs from the one in terms, so no rebind".into(),
                ));
            }
            let pid = term_pid(conn, &t.name)?;
            if pid.is_none() || pid != agent_pid {
                return Ok(BindOutcome::Ignored(
                    "not the terminal's first agent (the pid at startup), so no rebind".into(),
                ));
            }
            BindOutcome::Rebound
        }
        (other, _) => return Ok(BindOutcome::Ignored(format!("unknown source: {other}"))),
    };
    write_binding(
        conn,
        t,
        bind,
        session_id,
        source,
        hc_terminal,
        agent_pid,
        outcome,
    )
}

/// Writes a binding that [`bind_session`] accepted (the session, its history row, and for a first binding the address
/// and the agent pid).
#[allow(clippy::too_many_arguments)]
fn write_binding(
    conn: &Connection,
    t: &TermRow,
    bind: &str,
    session_id: &str,
    source: &str,
    hc_terminal: Option<&str>,
    agent_pid: Option<u32>,
    outcome: BindOutcome,
) -> Res<BindOutcome> {
    conn.execute(
        "UPDATE terms SET session_id=?1, status_at=?2 WHERE bind=?3",
        params![session_id, timefmt::now_ms(), bind],
    )?;
    record_session(conn, &t.name)?;
    if outcome == BindOutcome::Bound {
        // the launch that returned "still confirming" for this bind now has its mark
        if boot_pending(conn, bind)? {
            event(
                conn,
                t.job.as_deref(),
                &t.role.addr(),
                &serde_json::json!({"op": names::OP_BOOT_CONFIRMED, "term": t.name, "bind": bind}),
            )?;
        }
        if let Some(h) = hc_terminal {
            ledger::meta_put(conn, &term_addr_key(&t.name), h)?;
        }
        if let Some(p) = agent_pid {
            ledger::meta_put(conn, &term_pid_key(&t.name), &p.to_string())?;
        }
    }
    event(
        conn,
        t.job.as_deref(),
        &t.role.addr(),
        &serde_json::json!({"op": "bind", "term": t.name, "source": source, "pid": agent_pid}),
    )?;
    Ok(outcome)
}

/// Keeps the session terminal `term` is bound to now (terms.session_id) in the history table term_sessions, so that a
/// later session of the same terminal does not lose it (`bnt-stats --cache` reads it). Every write of a new session_id
/// into terms calls this in the same transaction. The same session again keeps its first row; no session, no row.
fn record_session(conn: &Connection, term: &str) -> Res<()> {
    conn.execute(
        "INSERT OR IGNORE INTO term_sessions(term, session_id, role, job, at)
         SELECT name, session_id, role, job, ?2 FROM terms WHERE name=?1 AND session_id IS NOT NULL",
        params![term, timefmt::now_ms()],
    )?;
    Ok(())
}

/// Has the SessionStart hook bound this bind (`terms.session_id` is set)? The mark that the launched agent started:
/// the trust and added-folder prompts come before SessionStart.
pub fn is_bound(conn: &Connection, bind: &str) -> Res<bool> {
    Ok(conn
        .query_row(
            "SELECT session_id IS NOT NULL FROM terms WHERE bind=?1",
            params![bind],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

fn boot_pending(conn: &Connection, bind: &str) -> Res<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE ev='term' AND json_extract(data, '$.op')=?1
           AND json_extract(data, '$.bind')=?2)",
        params![names::OP_BOOT_PENDING, bind],
        |r| r.get(0),
    )?)
}

/// Record that a launch could not confirm the start in time (events op [`names::OP_BOOT_PENDING`]). In the same
/// write it looks at the binding again: if SessionStart bound it meanwhile, it records nothing and returns false
/// (the start is confirmed)
pub fn record_boot_pending(
    conn: &Connection,
    job: &str,
    role: RoleKind,
    term: &str,
    bind: &str,
    waited_ms: u64,
) -> Res<bool> {
    if is_bound(conn, bind)? {
        return Ok(false);
    }
    event(
        conn,
        Some(job),
        role.as_str(),
        &serde_json::json!({"op": names::OP_BOOT_PENDING, "term": term, "bind": bind, "waited_ms": waited_ms}),
    )?;
    Ok(true)
}

/// Writes [`names::OP_BOOT_STUCK`]: what a launch last saw when it stopped at a prompt (exit 5).
pub fn record_boot_stuck(
    conn: &Connection,
    job: &str,
    role: RoleKind,
    term: &str,
    bind: &str,
    seen: &crate::workers::LastSeen,
) -> Res<()> {
    event(
        conn,
        Some(job),
        role.as_str(),
        &serde_json::json!({"op": names::OP_BOOT_STUCK, "term": term, "bind": bind, "seen": seen.kind.as_str(),
            "state": seen.state, "msg": seen.msg, "tail": seen.tail}),
    )
}

/// The banto's session (`CLAUDE_CODE_SESSION_ID` at `bnt banto register`; the watcher matches with it).
pub fn banto_session(conn: &Connection) -> Res<Option<String>> {
    Ok(latest_term(conn, "banto", None)?.and_then(|t| t.session_id))
}

/// Is this agent the registered banto? The ledger's registration decides (the banto has no role env): its
/// session ID (`terms.session_id` of role banto) equals `session_id`, or its agent pid ([`banto_pid`]) equals
/// `agent_pid`. [`resolve`] asks with the pid, the Stop hook ([`is_banto_stop`]) and the banto's Stop checks
/// with the session ID, and the pre-tool `find_leader` matches the same [`banto_pid`] against the caller's
/// ancestors.
pub fn is_banto(conn: &Connection, session_id: Option<&str>, agent_pid: Option<u32>) -> Res<bool> {
    if let Some(sid) = session_id
        && banto_session(conn)?.as_deref() == Some(sid)
    {
        return Ok(true);
    }
    Ok(agent_pid.is_some() && banto_pid(conn)? == agent_pid)
}

/// Is this Stop hook the banto's? The registered banto ([`is_banto`] by session ID), or a banto that was
/// taken over and still has its notice waiting ([`names::BANTO_TAKEN_META_PREFIX`]; `take_taken_notice` gives it
/// once). Not decided by the absence of `BANTO_ROLE`
pub fn is_banto_stop(conn: &Connection, session_id: &str) -> Res<bool> {
    if is_banto(conn, Some(session_id), None)? {
        return Ok(true);
    }
    let key = format!("{}{session_id}", names::BANTO_TAKEN_META_PREFIX);
    ledger::meta_has(conn, &key)
}

/// The banto's agent pid (remembered at `bnt banto register`).
pub fn banto_pid(conn: &Connection) -> Res<Option<u32>> {
    match banto_term(conn)? {
        Some(t) => term_pid(conn, &t),
        None => Ok(None),
    }
}

/// The incident op when a delivery to the banto reaches nobody ([`note_banto_unreachable`]).
pub const BANTO_UNREACHABLE_OP: &str = "banto-unreachable";
const BANTO_UNREACHABLE_ACTOR: &str = "deliver";

/// Why messages to the banto have nowhere to go. The registered terminal has no SDK conversation (with one, they go to
/// the host), and one of these holds:
/// - the registered terminal is the hc address remembered for an open SDK banto conversation ([`term_addr`]; that agent
///   has `BANTO_SURFACE=sdk`, so the watcher does not run, and delivery looks the conversation up by terminal name, so
///   nothing arrives)
/// - the registration has no agent pid, or the agent of that pid has ended (the watcher cannot match the banto's
///   agent)
///
/// None without a registration or when delivery can arrive.
pub fn banto_unreachable(conn: &Connection) -> Res<Option<String>> {
    let Some(t) = banto_term(conn)? else {
        return Ok(None);
    };
    if crate::sdk::sdk_conv(conn, &t)?.is_some() {
        return Ok(None);
    }
    if let Some(c) = crate::sdk::banto_conv_for(conn, None, Some(&t), false)? {
        return Ok(Some(format!(
            "registered terminal {t} is the hc address of the SDK banto (terminal {}); neither the watcher nor the host delivers to it",
            c.term
        )));
    }
    Ok(match banto_pid(conn)? {
        None => Some(format!(
            "registered terminal {t} has no agent pid, so the watcher cannot wake it"
        )),
        Some(p) if !crate::sys::pid_alive(i64::from(p)) => Some(format!(
            "the agent of registered terminal {t} (pid {p}) has ended, so the watcher cannot wake it"
        )),
        Some(_) => None,
    })
}

/// For [`banto_unreachable`], keeps one incident line in events (not again when the same incident exists after the last
/// register). It shows on the banto watcher line of status ([`banto_watch_problem`]).
pub fn note_banto_unreachable(conn: &Connection) -> Res<()> {
    let Some(why) = banto_unreachable(conn)? else {
        return Ok(());
    };
    let last_op: Option<String> = conn
        .query_row(
            "SELECT json_extract(data, '$.op') FROM events
             WHERE (actor='banto' AND ev='term' AND json_extract(data, '$.op')='banto-register')
                OR (ev='incident' AND json_extract(data, '$.op')=?1)
             ORDER BY seq DESC LIMIT 1",
            params![BANTO_UNREACHABLE_OP],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if last_op.as_deref() == Some(BANTO_UNREACHABLE_OP) {
        return Ok(());
    }
    crate::message::event(
        conn,
        None,
        BANTO_UNREACHABLE_ACTOR,
        "incident",
        &serde_json::json!({"op": BANTO_UNREACHABLE_OP, "term": banto_term(conn)?, "why": why}),
    )?;
    Ok(())
}

/// Why the banto's watcher cannot run (shown in status): after register, the watcher of the banto's agent (same pid)
/// ended quietly on a session_id mismatch, or register had no session_id or pid.
pub fn banto_watch_problem(conn: &Connection) -> Res<Option<String>> {
    if banto_term(conn)?.is_none() {
        return Ok(None);
    }
    if banto_session(conn)?.is_none() || banto_pid(conn)?.is_none() {
        return Ok(Some(
            "could not get the session_id or the agent pid at register".into(),
        ));
    }
    let last: Option<(Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT json_extract(data, '$.op'), json_extract(data, '$.why') FROM events
             WHERE (actor='hook:watch' AND ev='note')
                OR (actor='banto' AND ev='term' AND json_extract(data, '$.op')='banto-register')
                OR (ev='incident' AND json_extract(data, '$.op')=?1)
             ORDER BY seq DESC LIMIT 1",
            params![BANTO_UNREACHABLE_OP],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match last {
        Some((Some(op), Some(why))) if op == BANTO_UNREACHABLE_OP => Some(why),
        Some((Some(op), why)) if op == "watch-mismatch" => {
            Some(if why.as_deref() == Some("registered-claude-gone") {
                "the agent that registered has ended (it was relaunched)".to_string()
            } else {
                "the watcher ended on a session_id mismatch with the ledger".to_string()
            })
        }
        _ => None,
    })
}

/// Updates the banto's session (the watcher calls it on a SessionStart of clear or resume).
pub fn rebind_banto_session(conn: &Connection, term: &str, session_id: &str) -> Res<()> {
    conn.execute(
        "UPDATE terms SET session_id=?1 WHERE role='banto' AND name=?2",
        params![session_id, term],
    )?;
    record_session(conn, term)?;
    event(
        conn,
        None,
        "banto",
        &serde_json::json!({"op": "banto-rebind", "term": term}),
    )
}

/// When the registered banto's agent (the registered pid) is alive and differs from `agent_pid`, returns that
/// terminal and pid (alive is judged by `sys::pid_alive`, as in `banto start --sdk`; an unknown `agent_pid` counts as
/// different). When the registration has no pid and the terminal is an SDK conversation waiting for its claim (convs
/// surface sdk, no state), returns the terminal and None, so that between `banto start --sdk --take-over` and the claim
/// the old banto cannot register again and take it back (a conversation that never starts is made lost by `bnt status`
/// after the grace time). A waiting conversation whose session_id is `session_id` (the caller's own conversation) is
/// not read as another banto.
pub fn live_other_banto(
    conn: &Connection,
    agent_pid: Option<u32>,
    session_id: Option<&str>,
) -> Res<Option<(String, Option<u32>)>> {
    let Some(t) = banto_term(conn)? else {
        return Ok(None);
    };
    Ok(match banto_pid(conn)? {
        Some(p) => {
            (Some(p) != agent_pid && crate::sys::pid_alive(i64::from(p))).then_some((t, Some(p)))
        }
        None => crate::sdk::claim_pending(conn, &t, session_id)?.then_some((t, None)),
    })
}

/// Refuses with exit 7 when [`live_other_banto`] finds one (a later register must not win).
pub fn refuse_live_other_banto(
    conn: &Connection,
    agent_pid: Option<u32>,
    session_id: Option<&str>,
) -> Res<()> {
    let fix = format!(
        "end that agent, then run it again; only to take over, {BIN} banto register --{}",
        names::TAKE_OVER_FLAG
    );
    match live_other_banto(conn, agent_pid, session_id)? {
        Some((t, Some(p))) => Err(Fail::new(
            Code::Already,
            format!("another live banto exists (terminal {t}, agent pid {p})"),
            fix,
        )),
        Some((t, None)) => Err(Fail::new(
            Code::Already,
            format!("an SDK banto is waiting to claim (terminal {t})"),
            format!(
                "wait for it to start ({BIN} status marks it lost after a grace period if it does not); only to take over, {BIN} banto register --{}",
                names::TAKE_OVER_FLAG
            ),
        )),
        None => Ok(()),
    }
}

/// Takes the notice for the old banto that was taken over, once ([`names::BANTO_TAKEN_META_PREFIX`]; removed when
/// taken). The value is the terminal that took over.
pub fn take_taken_notice(conn: &Connection, session_id: &str) -> Res<Option<String>> {
    let key = format!("{}{session_id}", names::BANTO_TAKEN_META_PREFIX);
    let v = ledger::meta_get(conn, &key)?;
    if v.is_some() {
        ledger::meta_del(conn, &key)?;
    }
    Ok(v)
}

/// Registers the banto's terminal (other banto rows are removed; the same terminal is overwritten) and returns the
/// previous terminal. Refusing another banto that is alive is the caller's job ([`refuse_live_other_banto`]).
///
/// `session_id` (`CLAUDE_CODE_SESSION_ID` of Bash) and `agent_pid` (the pid of the agent that ran register) are for
/// the watcher's match. `take_over` is set by `--take-over` (events keep the mark and the old pid, and the notice mark
/// [`names::BANTO_TAKEN_META_PREFIX`] goes on the old banto's session_id).
pub fn register_banto(
    conn: &Connection,
    term: &str,
    session_id: Option<&str>,
    agent_pid: Option<u32>,
    take_over: bool,
) -> Res<Option<String>> {
    let prev = banto_term(conn)?;
    let prev_pid = banto_pid(conn)?;
    let prev_sid = banto_session(conn)?;
    let taken = |sid: &str| format!("{}{sid}", names::BANTO_TAKEN_META_PREFIX);
    // a conversation that registers again keeps no earlier take-over notice
    if let Some(sid) = session_id {
        ledger::meta_del(conn, &taken(sid))?;
    }
    if take_over && let Some(ps) = prev_sid.as_deref().filter(|ps| Some(*ps) != session_id) {
        ledger::meta_put(conn, &taken(ps), term)?;
    }
    conn.execute(
        "DELETE FROM terms WHERE role='banto' AND name<>?1",
        params![term],
    )?;
    conn.execute(
        "INSERT INTO terms(name, job, role, session_id, status_at) VALUES (?1, NULL, 'banto', ?3, ?2)
         ON CONFLICT(name) DO UPDATE SET job=NULL, role='banto', bind=NULL, session_id=excluded.session_id,
           status_at=excluded.status_at",
        params![term, timefmt::now_ms(), session_id],
    )?;
    record_session(conn, term)?;
    // the wake mark of the earlier conversation is not carried over (the wake is placed again after the registration)
    ledger::meta_del(conn, crate::names::BANTO_KICK_META)?;
    match agent_pid {
        Some(p) => ledger::meta_put(conn, &term_pid_key(term), &p.to_string())?,
        None => {
            ledger::meta_del(conn, &term_pid_key(term))?;
        }
    }
    event(
        conn,
        None,
        "banto",
        &if take_over {
            serde_json::json!({"op": "banto-register", "term": term, "prev": prev, "pid": agent_pid,
                "take_over": true, "prev_pid": prev_pid})
        } else {
            serde_json::json!({"op": "banto-register", "term": term, "prev": prev, "pid": agent_pid})
        },
    )?;
    // a banto that is not SDK has no screen to answer ledger asks, so its open asks are withdrawn (answered asks stay)
    crate::ask::withdraw_if_not_sdk(conn)?;
    Ok(prev.filter(|p| p != term))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::{Parent, Parents};

    #[test]
    fn ui_write_is_refused_when_the_parents_do_not_reach_the_top() {
        let above = |to_top| {
            Some(Parents {
                procs: vec![Parent { pid: 20, age: None }],
                to_top,
            })
        };
        assert!(refuse_below_agent(&[], above(true), 0).is_ok());
        let f = refuse_below_agent(&[], above(false), 0).unwrap_err();
        assert_eq!(
            (f.code, f.reason()),
            (Code::Context, crate::error::Reason::UiFromAgent)
        );
    }
}
