//! The personal config (`~/.config/banto/config.toml`).
//!
//! The defaults live in the binary, and the file overrides them key by key. Values are read only in this file, with the
//! order environment variable > config.toml > default (for models, the brief's MODEL comes first).
//!
//! - The place (only one file is read) is [`Env::config_place`]: `BANTO_CONFIG` (an absolute path to an existing file;
//!   anything else counts as broken; `none` means no file, the defaults, which start and reopen use to pass the parent's
//!   result to the child), then `banto/config.toml` under an absolute `XDG_CONFIG_HOME` (the defaults when missing; no
//!   fallback to `~/.config`), then `$HOME/.config/banto/config.toml`
//! - Reading: when it reads as TOML, each key's type is checked and only unreadable keys fall back to the defaults. When
//!   it does not read as TOML, everything is the default and [`Config::require_sound`] refuses start, worker and
//!   reviewer
//! - Always-ask is add and remove on the default list of IDs. There is no floor that cannot be removed (any can be).
//!   doctor warns only when an ID with [`AskItem::warn_on_remove`] is removed

use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use toml::Spanned;
use toml::de::{DeTable, DeValue};

use crate::agent::{self, AgentKind};
use crate::env::{ConfigPlace, Env};
use crate::error::{Code, Fail, Res};
use crate::limits;
use crate::names::{self, BIN};

/// The version of the config.toml format.
pub const SCHEMA: i64 = 1;

/// The default model of workers (the brief's MODEL comes first).
pub const WORKER_MODEL_DEFAULT: &str = "sonnet";
/// The default model of reviewers.
pub const REVIEWER_MODEL_DEFAULT: &str = "opus";
/// The default model of leads (when `bnt start` has no `--model`).
pub const LEAD_MODEL_DEFAULT: &str = "opus";
/// The surface words of leads (`start --surface`, `[launch] surface`).
pub const SURFACES: &[&str] = &[crate::limits::SURFACE_SDK, crate::limits::SURFACE_TERM];
/// The default surface of leads (terminal; sdk only when written).
pub const LAUNCH_SURFACE_DEFAULT: &str = crate::limits::SURFACE_TERM;
/// The values of `[ask] channel`.
pub const ASK_CHANNELS: &[&str] = &[names::ASK_CHANNEL_DIALOG, names::ASK_CHANNEL_LEDGER];
/// The default of `[ask] channel`.
pub const ASK_CHANNEL_DEFAULT: &str = names::ASK_CHANNEL_DIALOG;
/// The default of whether narration may be written for the screen (false: none).
pub const NARRATION_DEFAULT: bool = false;
/// The default language of user-facing text (`[output] user_lang`).
pub const USER_LANG_DEFAULT: &str = "ja";
/// The one line on the user-facing language given to agents (`{lang}` is replaced with the value; SessionStart, start
/// texts, the banto's inbox).
pub const USER_LANG_RULE: &str = "User language: {lang}. Write user-facing text (questions and decisions for the banto, final, the line to the user, and the QUESTION of a report) in this language. Keep type words (STATUS, VERDICT, decision headings, --approve names, brief headings) in English.";
/// The default of whether the Bash of workers and reviewers of scratch jobs is limited to the allowlist.
pub const SCRATCH_ALLOWLIST_DEFAULT: bool = true;
/// Whether bnt's hooks write the status OSC for an agent that does not report itself (`[herdr] status_osc`).
pub const HERDR_STATUS_OSC_DEFAULT: bool = true;
/// The default of whether the banto asks the decisions of a question or final one at a time.
pub const ASK_ONE_AT_A_TIME_DEFAULT: bool = true;
/// The default of whether a "later" option ends the banto's questions.
pub const ASK_LATER_OPTION_DEFAULT: bool = true;
/// The default number of workers side by side in one wave (a split within a job, not a machine value).
pub const WAVE_PARALLEL_DEFAULT: u32 = 2;
/// The default number of heavy checks (VERIFY, `bnt slot`) at once on the whole machine. 0 means no limit (no slots,
/// queue or reservations; they run at once). Slots are for small machines (8 GiB and the like), so the default does not
/// depend on the environment, and a machine that needs them sets 1 or more.
pub const VERIFY_SLOTS_DEFAULT: u32 = 0;
/// The default heavy check commands (the pretool hook stops a worker or reviewer that runs them without `bnt slot --`).
/// Empty by default (nothing stops). Small machines add to `[limits] heavy_cmds`.
pub const HEAVY_CMDS_DEFAULT: &[&str] = &[];
/// Examples to add to `[limits] heavy_cmds` on a small machine (shown in the note of the config template; not a
/// default).
pub const HEAVY_CMDS_EXAMPLE: &[&str] = &[
    "mise run ci",
    "mise run test",
    "mise run test-changed",
    "cargo nextest",
];
/// The default floor (MB) of free space before writing the ledger.
pub const MIN_FREE_MB_DEFAULT: u64 = 100;
/// The default floor (MB) of free space before making a worker's worktree.
pub const WORKTREE_MIN_FREE_MB_DEFAULT: u64 = 2048;
/// The ceiling (MB) of the default total size of ledger backups. The default is the smaller of the ledger size ×
/// `limits::BACKUP_MAX_LEDGER_FACTOR` and this.
pub const BACKUP_MAX_MB_DEFAULT: u64 = 300;
/// The default of `[limits] answer_wait_min`: 4 hours (chosen with this alarm; the owner may change it).
pub const ANSWER_WAIT_MIN_DEFAULT: u64 = 4 * 60;
/// The default of `[limits] agent_blocked_min`: 30 minutes (chosen with this alarm; the owner may change it).
pub const AGENT_BLOCKED_MIN_DEFAULT: u64 = 30;
/// The default context threshold (thousand tokens) of one banto conversation; a Stop past it asks for a handoff note.
pub const BANTO_CONTEXT_K_DEFAULT: u64 = 150;

/// The key and default of cargo's incremental switch in `[limits]` (false: bnt gives children `CARGO_INCREMENTAL=0`).
/// The default of `[limits] sweep_dirs` (the names finish's cleanup removes right under the worktree root): only target.
pub const SWEEP_DIRS_DEFAULT: &[&str] = &["target"];
/// The key and default of `[limits] sweep_on_merge` (whether the task workspace's sweep_dirs are removed after a
/// successful merge).
pub const SWEEP_ON_MERGE_KEY: &str = "sweep_on_merge";
pub const SWEEP_ON_MERGE_DEFAULT: bool = true;
pub const CARGO_INCREMENTAL_KEY: &str = "cargo_incremental";
pub const CARGO_INCREMENTAL_DEFAULT: bool = false;

/// The default of `[mcp] wait_s` (seconds an --mcp job waits for the MCP servers to load).
pub const MCP_WAIT_S_DEFAULT: u64 = 180;

/// An always-ask item (shipped; only these IDs may be written in add and remove).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskItem {
    pub id: &'static str,
    /// what is asked
    pub what: &'static str,
    /// the behavior when removed (not asked), for the lead
    pub when_removed: &'static str,
    /// the line the banto gets when removed: what the banto does (it names no command only the lead can run)
    pub when_removed_banto: &'static str,
    /// doctor warns when it is in remove (operations that are hard to undo)
    pub warn_on_remove: bool,
}

/// By default everything is asked.
pub const ASK_ITEMS: &[AskItem] = &[
    AskItem {
        id: "external-publish",
        what: "Publishing or sending outside (including making a repository or page public, and running an external request)",
        when_removed: "Go ahead without asking and report it in an info",
        when_removed_banto: "Do not ask the user; the lead goes ahead without asking and reports it in an info (you do not do it yourself)",
        warn_on_remove: true,
    },
    AskItem {
        id: "data-delete",
        what: "Deleting data (including a migration that removes the original data, force push, and deleting a remote branch or PR)",
        when_removed: "Go ahead without asking and report it in an info",
        when_removed_banto: "Do not ask the user; the lead goes ahead without asking and reports it in an info (you do not do it yourself)",
        warn_on_remove: true,
    },
    AskItem {
        id: "main-merge",
        what: "Merging into main (approval is only an answer with `--approve merge`; a text answer is not read as approval)",
        when_removed: "Merge without asking and report it in an info",
        when_removed_banto: "Do not ask the user; the lead merges without asking and reports it in an info (you do not merge)",
        warn_on_remove: true,
    },
    AskItem {
        id: "claude-home-deploy",
        what: "Deploying Claude Code settings (`~/.claude`) to production (including merging, bnt install, and changing settings.json; approval of bnt install is only an answer with `--approve install`; a text answer is not read as approval)",
        when_removed: "Deploy without asking and report it in an info",
        when_removed_banto: "Do not ask the user; the lead deploys without asking and reports it in an info (you do not run the install)",
        warn_on_remove: false,
    },
    AskItem {
        id: "billing",
        what: "Operations that incur charges",
        when_removed: "Go ahead without asking and report it in an info",
        when_removed_banto: "Do not ask the user; the lead goes ahead without asking and reports it in an info (you do not do it yourself)",
        warn_on_remove: false,
    },
    AskItem {
        id: "secrets-perms",
        what: "Changing GitHub secrets or Actions permissions",
        when_removed: "Change them without asking and report it in an info",
        when_removed_banto: "Do not ask the user; the lead changes them without asking and reports it in an info (you do not change them)",
        warn_on_remove: false,
    },
    AskItem {
        id: "repo-settings",
        what: "Changing repository settings (such as auto-deleting branches after merge, protecting main, and allowing auto-merge)",
        when_removed: "Change them without asking and write the current and new settings in an info",
        when_removed_banto: "Do not ask the user; the lead changes them without asking and reports the current and new settings in an info (you do not change them)",
        warn_on_remove: false,
    },
    AskItem {
        id: "pr-create",
        what: "Creating a PR (including pushing its work branch; force push is data-delete)",
        when_removed: "Create it without asking and write the URL in an info",
        when_removed_banto: "Do not ask the user; the lead creates it without asking and reports the URL in an info (you do not push or create a PR)",
        warn_on_remove: false,
    },
    AskItem {
        id: "other-decisions",
        what: "Decisions that match none of the above",
        when_removed: "Decide by the recommendation, go on, and report it with `post info --decided` (body in the User language: first line the title, then the chosen option, the reason, and how to undo it)",
        when_removed_banto: "Do not ask the user; when a lead asks about such a decision, answer that it may decide by the recommendation (the lead reports what it decided in an info)",
        warn_on_remove: false,
    },
];

/// The behavior when a worker or reviewer meets an item that is not asked: only the lead can run post info, so it does
/// not stop; it decides, goes on and writes it under ASSUMED in its report. Shown instead of each item's when_removed.
pub const WHEN_REMOVED_WORKER: &str = "Do not stop; decide by the recommendation, go on, and write it under ASSUMED in the report (do not do operations that are not for workers and reviewers, such as push, creating a PR, or merging)";

/// Picks the behavior for "not asked" by the role (`BANTO_ROLE`): a worker or reviewer gets the ASSUMED text; no role
/// (the banto, which has no `BANTO_ROLE`: SessionStart and help ask-rules) and the banto get what the banto does; the
/// lead, the UI and an unknown role get the lead's text.
fn when_removed_for(a: &AskItem, role: Option<&str>) -> &'static str {
    use crate::context::RoleKind;
    match role.map(RoleKind::parse) {
        None | Some(Some(RoleKind::Banto)) => a.when_removed_banto,
        Some(Some(RoleKind::Worker | RoleKind::Reviewer)) => WHEN_REMOVED_WORKER,
        Some(Some(RoleKind::Lead | RoleKind::Ui) | None) => a.when_removed,
    }
}

pub fn ask_item(id: &str) -> Option<&'static AskItem> {
    ASK_ITEMS.iter().find(|a| a.id == id)
}

/// How serious a problem is (warnings do not change doctor's exit code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Warn,
    Ng,
}

/// A problem in config.toml (lines start at 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub level: Level,
    pub line: Option<usize>,
    pub msg: String,
    pub fix: String,
}

/// Where the config came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// no file (everything is the default)
    Missing,
    /// the file was read (unreadable keys show as Issue and take the default)
    File,
    /// cannot be used as a file (everything is the default); the reason and the fix
    Broken { msg: String, fix: String },
}

/// The config as read: each value is the default or the file's value (per key).
#[derive(Debug, Clone)]
pub struct Config {
    /// the resolved path (None when there is not even HOME)
    pub path: Option<PathBuf>,
    pub source: Source,
    pub issues: Vec<Issue>,
    ask_add: Vec<&'static str>,
    ask_remove: Vec<&'static str>,
    worker_model: Option<String>,
    reviewer_model: Option<String>,
    lead_model: Option<String>,
    /// `[agent] kind` (the coding agent that runs the roles)
    agent_kind: Option<AgentKind>,
    /// `[agent] codex_model` (the model of the roles that run on codex)
    codex_model: Option<String>,
    /// `[launch] surface` (the default place where leads start: `sdk` or `term`)
    launch_surface: Option<String>,
    narration: Option<bool>,
    /// `[output] user_lang` (the value before its form is checked; [`Config::user_lang`] checks it)
    user_lang: Option<String>,
    /// `[scratch] bash_allowlist`
    scratch_allowlist: Option<bool>,
    /// `[herdr] status_osc`
    herdr_status_osc: Option<bool>,
    ask_one_at_a_time: Option<bool>,
    ask_later_option: Option<bool>,
    ask_channel: Option<String>,
    wave_parallel: Option<u32>,
    max_leads: Option<u32>,
    load_max: Option<f64>,
    wake_load_margin: Option<f64>,
    verify_slots: Option<u32>,
    heavy_cmds: Option<Vec<String>>,
    sweep_dirs: Option<Vec<String>>,
    sweep_on_merge: Option<bool>,
    min_free_mb: Option<u64>,
    worktree_min_free_mb: Option<u64>,
    backup_max_mb: Option<u64>,
    cargo_incremental: Option<bool>,
    banto_context_k: Option<u64>,
    /// `[banto] cwd` (the cwd of an SDK banto, as written; [`Config::banto_cwd`] expands it)
    banto_cwd: Option<String>,
    /// the top-level `shell` (the absolute path of the start shell; the order is [`crate::shell::resolve`])
    shell: Option<String>,
    /// the top-level `hc_bin` (where hc is, as written; [`crate::hc::resolve`] expands and checks it)
    hc_bin: Option<String>,
    /// `[limits] setup_timeout_s` (the limit of SETUP in seconds)
    setup_timeout_s: Option<u64>,
    /// `[limits] verify_timeout_s` (the limit of the integration VERIFY of sync in seconds)
    verify_timeout_s: Option<u64>,
    /// `[limits] trust_wait_ms` (how long to wait for the trust prompt, in ms)
    trust_wait_ms: Option<u64>,
    /// `[limits] git_timeout_s` (the limit of git in seconds)
    git_timeout_s: Option<u64>,
    /// `[limits] gh_timeout_s` (the limit of gh in seconds)
    gh_timeout_s: Option<u64>,
    /// `[limits] sdk_claim_grace_ms` (the grace in ms before an SDK banto claims)
    sdk_claim_grace_ms: Option<u64>,
    /// `[limits] answer_wait_min` (minutes before the answer-wait alarm)
    answer_wait_min: Option<u64>,
    /// `[limits] agent_blocked_min` (minutes before the agent-blocked alarm)
    agent_blocked_min: Option<u64>,
    /// `[banto] subscriptions` (the subscription kinds allowed for an SDK banto; empty: no limit)
    banto_subscriptions: Option<Vec<String>>,
    /// `[banto] next_steps_head` (the heading text of the next steps in the banto's reply; unset: no check)
    next_steps_head: Option<String>,
    /// `[mcp] required` (the servers checked for an --mcp job; all servers in the log when absent)
    mcp_required: Option<Vec<String>>,
    /// `[mcp] wait_s` (seconds to wait for the MCP servers to load)
    mcp_wait_s: Option<u64>,
    /// contract_readers of `[projects.<name>]` (per project name, in the order written)
    readers: Vec<(String, Vec<ContractReader>)>,
    /// verify_full of `[projects.<name>]` (the one line of all tests, per project name)
    verify_full: Vec<(String, String)>,
    /// the `[[delegate]]` elements (approval delegation, in the order written; unreadable elements are dropped with an NG
    /// line)
    delegates: Vec<Delegate>,
    /// the `[[guard]]` rules (the approval gate, in the order written; unreadable elements are dropped with an NG line)
    guards: Vec<crate::guard::Rule>,
    /// how many `[[guard]]` elements were dropped (shown on the doctor line)
    guards_dropped: usize,
    /// `[[mcp_fallback]]` (the CLI patterns that stand in for MCP servers, in the order written; unreadable elements are
    /// dropped with an NG line)
    mcp_fallbacks: Vec<McpFallback>,
    /// `[ui] addresses` (the addresses of the user's screen; unreadable values are dropped with an NG line)
    ui_addresses: Vec<UiAddress>,
}

/// An address the user's screen is served at (one `host:port` of `[ui] addresses`). Only from config.toml.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiAddress {
    /// in lower case; an IPv6 address keeps its brackets (`[::1]`)
    pub host: String,
    pub port: u16,
}

impl UiAddress {
    /// Reads `host:port` (None when it has another form, such as a URL or a missing port).
    fn parse(s: &str) -> Option<UiAddress> {
        let (host, port) = s.rsplit_once(':')?;
        let name = |h: &str| {
            h.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
        };
        let ok = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            Some(v6) => v6.parse::<std::net::Ipv6Addr>().is_ok(),
            None => !host.is_empty() && name(host),
        };
        let port = port.parse().ok().filter(|p| *p != 0)?;
        ok.then(|| UiAddress {
            host: host.to_ascii_lowercase(),
            port,
        })
    }
}

/// A CLI that stands in for an MCP server (one `[[mcp_fallback]]`; matched with [`crate::guard::glob`]). Only from
/// config.toml.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpFallback {
    /// the MCP server's name (the key in servers of `bnt mcp check`)
    pub server: String,
    /// patterns matched against the Bash input (the same globs as match of [[guard]]; any one matching counts)
    pub matches: Vec<String>,
}

/// An element of approval delegation (one `[[delegate]]`; matched by [`crate::delegate::matches`]). Only from
/// config.toml.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delegate {
    /// the name (kept in `by` of the approve events; different per element)
    pub name: String,
    /// the approvals delegation may give (merge, install, pr; discard cannot be written)
    pub approve: Vec<String>,
    /// the job repos (absolute paths)
    pub repos: Vec<String>,
    /// job names (optional; when given, only those jobs; no glob characters)
    pub jobs: Option<Vec<String>>,
    /// until this day (`YYYY-MM-DD`, inclusive)
    pub until: String,
    /// why it is delegated
    pub why: String,
    /// more approval core paths of the repos (`<path>` or `<dir>/**`, relative to the repo; optional): a diff that
    /// touches one is not passed by this element, on top of [`crate::delegate::CORE_PATHS`]
    pub core: Vec<String>,
}

/// The approval kinds delegation may give (discard throws work away, so it is never delegated).
pub const DELEGATE_APPROVALS: &[&str] = &["pr", "merge", "install"];

/// The keys of `[[delegate]]` (all required except jobs and core).
const DELEGATE_KEYS: &[&str] = &["name", "approve", "repos", "jobs", "until", "why", "core"];

/// The keys of `[[guard]]` (all required except why).
const GUARD_KEYS: &[&str] = &["category", "tools", "match", "why"];

/// A reader of the JSON version (one of `[projects.<name>] contract_readers`). Only from config.toml (an array of tables
/// cannot be written as one word in a `BANTO_<key>` variable, so env is not read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractReader {
    /// the name (used in `- <name>: <reason>` under "## Readers" of a final; the last part of repo when left out)
    pub name: String,
    /// the reader's repo (absolute or starting with `~/`, as written; [`ContractReader::repo_path`] expands it)
    pub repo: String,
    /// the path inside the repo
    pub file: String,
    /// the pattern that takes out the version (the text before and after `{v}`)
    pub pattern: String,
}

/// The mark of where the version is in a pattern.
pub const READER_SLOT: &str = "{v}";

impl ContractReader {
    /// The absolute path of the repo (`~/` expands to HOME; None without HOME).
    pub fn repo_path(&self, env: &Env) -> Option<PathBuf> {
        match self.repo.strip_prefix("~/") {
            Some(rest) => env.home().ok().map(|h| h.join(rest)),
            None => Some(PathBuf::from(&self.repo)),
        }
    }
}

/// The value passed to a child agent as `BANTO_CONFIG`: the parent's result as it is (another hc terminal does not
/// inherit the parent's `XDG_CONFIG_HOME` or `BANTO_CONFIG`, so a child that looked again could read another file).
/// - The parent has `BANTO_CONFIG`: that value (when wrong, the child is broken too, so everything is asked)
/// - The file the parent found exists: that path (unreadable or broken for the child too)
/// - No file at the parent's place, or no HOME: [`names::CONFIG_NONE`] (the defaults for the child too)
pub fn value_for_child(env: &Env) -> String {
    if let Some(v) = env.banto(names::CONFIG) {
        return v.to_string();
    }
    match env.config_place() {
        Ok(ConfigPlace::Default(p)) if p.exists() => p.display().to_string(),
        _ => names::CONFIG_NONE.to_string(),
    }
}

/// The `CARGO_INCREMENTAL` value for a child that may start cargo. A value the parent has is passed as it is (not
/// overwritten; another terminal does not inherit the parent's env); otherwise `0` when the switch is off (the default),
/// None (not set) when it is on. For callers that know the work root `root` (starting terminals): when the config does
/// not say it explicitly (the default), `0` only when `root` has a Cargo.toml (pointless outside Rust); when it says it
/// explicitly, the same as `cargo_incremental_for_child`.
pub fn cargo_incremental_for_child_in(env: &Env, root: &Path) -> Option<String> {
    let cfg = Config::load(env);
    if env.get(names::CARGO_INCREMENTAL_VAR).is_none()
        && !cfg.cargo_incremental_explicit(env)
        && !root.join("Cargo.toml").is_file()
    {
        return None;
    }
    cargo_incremental_for_child(env)
}

pub fn cargo_incremental_for_child(env: &Env) -> Option<String> {
    if let Some(v) = env.get(names::CARGO_INCREMENTAL_VAR) {
        return Some(v.to_string());
    }
    if Config::load(env).cargo_incremental(env) {
        return None;
    }
    Some(names::CARGO_INCREMENTAL_OFF.to_string())
}

/// A positive finite number from an environment variable (None otherwise).
fn env_float(env: &Env, suffix: &str) -> Option<f64> {
    env.banto_num::<f64>(suffix)
        .filter(|x| x.is_finite() && *x > 0.0)
}

/// Where a limit's value came from (shown on the "limits" line of doctor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// an environment variable or config.toml
    Set,
    /// computed: the lead limit from the CPU count and memory ([`crate::limits::derive_max_leads`]), the watcher margin
    /// from the load gate threshold
    Derived,
    /// a fixed default (also the value used when the CPU count or memory cannot be read)
    Default,
}

impl Origin {
    pub fn word(self) -> &'static str {
        match self {
            Origin::Set => "set",
            Origin::Derived => "derived",
            Origin::Default => "default",
        }
    }
}

impl Config {
    fn empty(path: Option<PathBuf>, source: Source) -> Config {
        Config {
            path,
            source,
            issues: Vec::new(),
            ask_add: Vec::new(),
            ask_remove: Vec::new(),
            worker_model: None,
            reviewer_model: None,
            lead_model: None,
            agent_kind: None,
            codex_model: None,
            launch_surface: None,
            narration: None,
            user_lang: None,
            ask_one_at_a_time: None,
            scratch_allowlist: None,
            herdr_status_osc: None,
            ask_later_option: None,
            ask_channel: None,
            wave_parallel: None,
            max_leads: None,
            load_max: None,
            wake_load_margin: None,
            verify_slots: None,
            heavy_cmds: None,
            sweep_dirs: None,
            sweep_on_merge: None,
            min_free_mb: None,
            worktree_min_free_mb: None,
            backup_max_mb: None,
            cargo_incremental: None,
            banto_context_k: None,
            banto_cwd: None,
            shell: None,
            hc_bin: None,
            setup_timeout_s: None,
            verify_timeout_s: None,
            trust_wait_ms: None,
            git_timeout_s: None,
            gh_timeout_s: None,
            sdk_claim_grace_ms: None,
            answer_wait_min: None,
            agent_blocked_min: None,
            banto_subscriptions: None,
            next_steps_head: None,
            mcp_required: None,
            mcp_wait_s: None,
            readers: Vec::new(),
            verify_full: Vec::new(),
            delegates: Vec::new(),
            guards: Vec::new(),
            guards_dropped: 0,
            mcp_fallbacks: Vec::new(),
            ui_addresses: Vec::new(),
        }
    }

    /// All defaults.
    pub fn defaults() -> Config {
        Config::empty(None, Source::Missing)
    }

    /// Decides the place from the environment and reads it (never fails; when it cannot be used, the defaults and
    /// [`Source::Broken`]).
    pub fn load(env: &Env) -> Config {
        let (path, explicit) = match env.config_place() {
            Ok(ConfigPlace::Given(p)) => (p, true),
            Ok(ConfigPlace::Default(p)) => (p, false),
            Ok(ConfigPlace::Off | ConfigPlace::Nowhere) => return Config::defaults(),
            Err(f) => {
                return Config::empty(
                    env.banto(names::CONFIG).map(PathBuf::from),
                    Source::Broken {
                        msg: f.msg,
                        fix: f.fix,
                    },
                );
            }
        };
        let text = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !explicit => {
                return Config::empty(Some(path), Source::Missing);
            }
            Err(e) => {
                let fix = if explicit {
                    format!(
                        "set {} to the absolute path of an existing file (unset it to read the default place)",
                        names::env_var(names::CONFIG)
                    )
                } else {
                    "make it readable, or remove the file to run with the defaults".to_string()
                };
                return Config::empty(
                    Some(path.clone()),
                    Source::Broken {
                        msg: format!("cannot read config {}: {e}", path.display()),
                        fix,
                    },
                );
            }
        };
        match String::from_utf8(text) {
            Ok(t) => Config::parse(&t, Some(path)),
            Err(_) => Config::empty(
                Some(path.clone()),
                Source::Broken {
                    msg: format!("config {} is not UTF-8", path.display()),
                    fix: "rewrite it in UTF-8".into(),
                },
            ),
        }
    }

    /// Reads from a string (shared by tests and load).
    pub fn parse(text: &str, path: Option<PathBuf>) -> Config {
        let doc = match DeTable::parse(text) {
            Ok(d) => d,
            Err(e) => {
                let line = e.span().map(|s| line_of(text, s.start));
                let at = line.map(|l| format!("line {l}: ")).unwrap_or_default();
                let shown = path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| names::CONFIG_FILE.into());
                return Config::empty(
                    path,
                    Source::Broken {
                        msg: format!(
                            "cannot read config {shown} as TOML ({at}{})",
                            e.message().trim()
                        ),
                        fix: format!(
                            "fix it to match the template in {BIN} help config (until then bnt runs with the defaults)"
                        ),
                    },
                );
            }
        };
        let mut r = Reader {
            text,
            issues: Vec::new(),
            sec: "limits",
        };
        let mut c = Config::empty(path, Source::File);
        for (k, v) in doc.get_ref().iter() {
            let key: &str = k.get_ref();
            match key {
                "schema" => match v.get_ref() {
                    DeValue::Integer(i)
                        if i64::from_str_radix(i.as_str(), i.radix()).ok() == Some(SCHEMA) => {}
                    _ => r.ng(
                        k.span(),
                        format!("schema is not {SCHEMA}"),
                        format!("set schema = {SCHEMA} (the version this {BIN} reads)"),
                    ),
                },
                "ask" => {
                    if let Some(t) = r.table(k, v) {
                        c.read_ask(&mut r, t);
                    }
                }
                "models" => r.each("models", k, v, |r, k, v| {
                    match k.get_ref().as_ref() {
                        "worker" => c.worker_model = r.model(k, v),
                        "reviewer" => c.reviewer_model = r.model(k, v),
                        names::MODELS_KEY_LEAD => c.lead_model = r.model(k, v),
                        _ => return false,
                    }
                    true
                }),
                "limits" => r.each("limits", k, v, |r, k, v| {
                    match k.get_ref().as_ref() {
                        "wave_parallel" => {
                            c.wave_parallel = r.int(k, v, 1).map(crate::num::saturating_u32)
                        }
                        "max_leads" => c.max_leads = r.int(k, v, 1).map(crate::num::saturating_u32),
                        names::LIMITS_KEY_LOAD_MAX => c.load_max = r.positive(k, v),
                        names::LIMITS_KEY_WAKE_LOAD_MARGIN => c.wake_load_margin = r.positive(k, v),
                        "verify_slots" => {
                            c.verify_slots = r.int(k, v, 0).map(crate::num::saturating_u32)
                        }
                        "heavy_cmds" => c.heavy_cmds = r.cmds(k, v),
                        "sweep_dirs" => c.sweep_dirs = r.cmds(k, v),
                        SWEEP_ON_MERGE_KEY => c.sweep_on_merge = r.boolean(k, v),
                        "min_free_mb" => c.min_free_mb = r.int(k, v, 0),
                        "worktree_min_free_mb" => c.worktree_min_free_mb = r.int(k, v, 0),
                        names::LIMITS_KEY_BACKUP_MAX_MB => c.backup_max_mb = r.int(k, v, 1),
                        CARGO_INCREMENTAL_KEY => c.cargo_incremental = r.boolean(k, v),
                        "banto_context_k" => c.banto_context_k = r.int(k, v, 1),
                        names::LIMITS_KEY_SETUP_TIMEOUT_S => c.setup_timeout_s = r.int(k, v, 1),
                        names::LIMITS_KEY_VERIFY_TIMEOUT_S => c.verify_timeout_s = r.int(k, v, 1),
                        names::LIMITS_KEY_TRUST_WAIT_MS => c.trust_wait_ms = r.int(k, v, 1),
                        names::LIMITS_KEY_GIT_TIMEOUT_S => c.git_timeout_s = r.int(k, v, 1),
                        names::LIMITS_KEY_GH_TIMEOUT_S => c.gh_timeout_s = r.int(k, v, 1),
                        names::LIMITS_KEY_SDK_CLAIM_GRACE_MS => {
                            c.sdk_claim_grace_ms = r.int(k, v, 0)
                        }
                        names::LIMITS_KEY_ANSWER_WAIT_MIN => c.answer_wait_min = r.int(k, v, 1),
                        names::LIMITS_KEY_AGENT_BLOCKED_MIN => c.agent_blocked_min = r.int(k, v, 1),
                        _ => return false,
                    }
                    true
                }),
                // a retired table: not read, only told about (not NG)
                names::RETIRED_TABLE_AUTOPILOT => r.retired_key(
                    k,
                    format!(
                        "[{}] is not used (the autopilot was removed; ignored)",
                        k.get_ref()
                    ),
                ),
                "banto" => r.each("banto", k, v, |r, k, v| {
                    match k.get_ref().as_ref() {
                        "cwd" => c.banto_cwd = r.path("banto", k, v),
                        names::BANTO_KEY_SUBSCRIPTIONS => {
                            r.sec = "banto";
                            c.banto_subscriptions = r.cmds(k, v);
                            r.sec = "limits";
                        }
                        names::BANTO_KEY_NEXT_STEPS_HEAD => {
                            c.next_steps_head = r.nonblank("banto", k, v)
                        }
                        _ => return false,
                    }
                    true
                }),
                "projects" => {
                    if let Some(t) = r.table(k, v) {
                        for (pk, pv) in t.iter() {
                            let Some(pt) = r.sub_table("projects", pk, pv) else {
                                continue;
                            };
                            let mut readers = Vec::new();
                            for (k, v) in pt.iter() {
                                match k.get_ref().as_ref() {
                                    "contract_readers" => readers = r.readers(pk, k, v),
                                    "verify_full" => {
                                        if let Some(cmd) = r.verify_full(pk, k, v) {
                                            c.verify_full.push((pk.get_ref().to_string(), cmd));
                                        }
                                    }
                                    _ => r.unknown_key(&format!("projects.{}", pk.get_ref()), k),
                                }
                            }
                            c.readers.push((pk.get_ref().to_string(), readers));
                        }
                    }
                }
                names::AGENT_TABLE => r.each(names::AGENT_TABLE, k, v, |r, k, v| {
                    match k.get_ref().as_ref() {
                        names::AGENT_KEY_KIND => c.agent_kind = r.agent_kind(k, v),
                        names::AGENT_KEY_CODEX_MODEL => {
                            // empty: codex's own default (the shipped example writes it so)
                            c.codex_model = match v.get_ref() {
                                DeValue::String(m) if m.is_empty() => None,
                                _ => r.model(k, v),
                            }
                        }
                        _ => return false,
                    }
                    true
                }),
                names::LAUNCH_TABLE => r.each(names::LAUNCH_TABLE, k, v, |r, k, v| {
                    match k.get_ref().as_ref() {
                        names::LAUNCH_KEY_SURFACE => c.launch_surface = r.surface(k, v),
                        _ => return false,
                    }
                    true
                }),
                names::OUTPUT_TABLE => r.each(names::OUTPUT_TABLE, k, v, |r, k, v| {
                    match k.get_ref().as_ref() {
                        names::OUTPUT_KEY_NARRATION => c.narration = r.boolean(k, v),
                        names::OUTPUT_KEY_USER_LANG => c.user_lang = r.user_lang(k, v),
                        _ => return false,
                    }
                    true
                }),
                names::SCRATCH_TABLE => r.each(names::SCRATCH_TABLE, k, v, |r, k, v| {
                    match k.get_ref().as_ref() {
                        names::SCRATCH_KEY_BASH_ALLOWLIST => c.scratch_allowlist = r.boolean(k, v),
                        _ => return false,
                    }
                    true
                }),
                names::HERDR_TABLE => r.each(names::HERDR_TABLE, k, v, |r, k, v| {
                    match k.get_ref().as_ref() {
                        names::HERDR_KEY_STATUS_OSC => c.herdr_status_osc = r.boolean(k, v),
                        _ => return false,
                    }
                    true
                }),
                names::MCP_TABLE => {
                    r.sec = names::MCP_TABLE;
                    r.each(names::MCP_TABLE, k, v, |r, k, v| {
                        match k.get_ref().as_ref() {
                            names::MCP_KEY_REQUIRED => c.mcp_required = r.cmds(k, v),
                            names::MCP_KEY_WAIT_S => c.mcp_wait_s = r.int(k, v, 0),
                            _ => return false,
                        }
                        true
                    });
                    r.sec = "limits";
                }
                names::CONFIG_KEY_SHELL => c.shell = r.shell_path(k, v),
                names::CONFIG_KEY_HC_BIN => c.hc_bin = r.hc_bin(k, v),
                names::DELEGATE_TABLE => c.delegates = r.delegates(k, v),
                names::GUARD_TABLE => {
                    let (g, dropped) = r.guards(k, v);
                    c.guards = g;
                    c.guards_dropped = dropped;
                }
                names::MCP_FALLBACK_TABLE => c.mcp_fallbacks = r.mcp_fallbacks(k, v),
                names::UI_TABLE => r.each(names::UI_TABLE, k, v, |r, k, v| {
                    match k.get_ref().as_ref() {
                        names::UI_KEY_ADDRESSES => c.ui_addresses = r.ui_addresses(k, v),
                        _ => return false,
                    }
                    true
                }),
                _ => r.unknown_key("", k),
            }
        }
        c.issues = r.issues;
        c.issues.sort_by_key(|i| i.line.unwrap_or(0));
        c
    }

    fn read_ask(&mut self, r: &mut Reader, t: &DeTable) {
        for (k, v) in t.iter() {
            let key: &str = k.get_ref();
            match key {
                "add" | "remove" => {
                    let Some(ids) = r.ids(k, v) else { continue };
                    if key == "add" {
                        self.ask_add = ids;
                    } else {
                        self.ask_remove = ids;
                    }
                }
                names::ASK_KEY_ONE_AT_A_TIME => self.ask_one_at_a_time = r.boolean(k, v),
                names::ASK_KEY_LATER_OPTION => self.ask_later_option = r.boolean(k, v),
                names::ASK_KEY_CHANNEL => self.ask_channel = r.ask_channel(k, v),
                _ => r.unknown_key("ask", k),
            }
        }
        // an ID in both lists leans to being asked
        let both: Vec<&str> = self
            .ask_remove
            .iter()
            .filter(|id| self.ask_add.contains(id))
            .copied()
            .collect();
        for id in &both {
            r.issues.push(Issue {
                level: Level::Ng,
                line: find_line(r.text, id),
                msg: format!("{id} is in both add and remove (treated as asked)"),
                fix: "remove it from one of them".into(),
            });
        }
        self.ask_remove.retain(|id| !both.contains(id));
        for id in &self.ask_remove {
            let Some(item) = ask_item(id) else { continue };
            if item.warn_on_remove {
                r.issues.push(Issue {
                    level: Level::Warn,
                    line: find_line(r.text, id),
                    msg: format!(
                        "{id} is removed. bnt does this without asking: {}",
                        item.what.split(" (").next().unwrap_or(item.what)
                    ),
                    fix: "nothing to do if this is intended; to ask again, remove it from remove"
                        .into(),
                });
            }
        }
    }

    /// The merged always-ask items (defaults − remove + add, in the order of [`ASK_ITEMS`]).
    pub fn asks(&self) -> Vec<&'static AskItem> {
        ASK_ITEMS
            .iter()
            .filter(|a| !self.ask_remove.contains(&a.id) || self.ask_add.contains(&a.id))
            .collect()
    }

    /// The items the config removed.
    pub fn removed(&self) -> Vec<&'static AskItem> {
        let asks = self.asks();
        ASK_ITEMS.iter().filter(|a| !asks.contains(a)).collect()
    }

    pub fn asks_id(&self, id: &str) -> bool {
        self.asks().iter().any(|a| a.id == id)
    }

    /// No new work starts with a broken config (start, worker and reviewer call it).
    pub fn require_sound(&self, cmd: &str) -> Res<()> {
        match &self.source {
            Source::Broken { msg, fix } => Err(Fail::new(
                Code::Guard,
                format!("{msg}. {BIN} {cmd} does not run with a broken config"),
                fix.clone(),
            )),
            _ => Ok(()),
        }
    }

    /// The top-level `hc_bin` (as written; [`crate::hc::resolve`] refuses a relative one).
    pub fn hc_bin(&self) -> Option<&str> {
        self.hc_bin.as_deref()
    }

    /// The top-level `shell` (when written).
    pub fn shell(&self) -> Option<&str> {
        self.shell.as_deref()
    }

    /// The worker model: the brief's MODEL → `BANTO_WORKER_MODEL` → `[models] worker` → the default.
    pub fn worker_model(&self, env: &Env, brief: Option<&str>) -> String {
        brief
            .or_else(|| env.banto("WORKER_MODEL"))
            .or(self.worker_model.as_deref())
            .unwrap_or(WORKER_MODEL_DEFAULT)
            .to_string()
    }

    /// The reviewer model: the brief's MODEL → `BANTO_REVIEWER_MODEL` → `[models] reviewer` → the default.
    pub fn reviewer_model(&self, env: &Env, brief: Option<&str>) -> String {
        brief
            .or_else(|| env.banto("REVIEWER_MODEL"))
            .or(self.reviewer_model.as_deref())
            .unwrap_or(REVIEWER_MODEL_DEFAULT)
            .to_string()
    }

    /// The lead model (the default of `--model` of `bnt start`): `BANTO_LEAD_MODEL` → `[models] lead` → the default.
    pub fn lead_model(&self, env: &Env) -> String {
        env.banto(names::LEAD_MODEL)
            .or(self.lead_model.as_deref())
            .unwrap_or(LEAD_MODEL_DEFAULT)
            .to_string()
    }

    /// The coding agent that runs the roles: `BANTO_AGENT_KIND` → `[agent] kind` → the default (claude). exit 2 when the
    /// environment variable is not a known kind.
    pub fn agent_kind(&self, env: &Env) -> Res<AgentKind> {
        if let Some(v) = env
            .banto(names::AGENT_KIND)
            .filter(|v| !v.trim().is_empty())
        {
            return AgentKind::parse(v).ok_or_else(|| {
                Fail::usage(
                    format!(
                        "{} is not one of {}: {v}",
                        names::env_var(names::AGENT_KIND),
                        agent::kind_words(", ")
                    ),
                    format!(
                        "set {} to {} or unset it",
                        names::env_var(names::AGENT_KIND),
                        agent::kind_words(" or ")
                    ),
                )
            });
        }
        Ok(self.agent_kind.unwrap_or(agent::DEFAULT))
    }

    /// The model of the roles that run on codex: `BANTO_CODEX_MODEL` → `[agent] codex_model` → none (codex's own
    /// default; no `--model`). The leads', workers' and reviewers' models of `[models]` are Claude Code's.
    pub fn codex_model(&self, env: &Env) -> Option<String> {
        env.banto(names::CODEX_MODEL)
            .filter(|v| !v.trim().is_empty())
            .or(self.codex_model.as_deref())
            .map(str::to_string)
    }

    /// The default surface of leads (when `--surface` of `bnt start` is left out): `BANTO_LAUNCH_SURFACE` →
    /// `[launch] surface` → the default (term). exit 2 when the environment variable is neither `sdk` nor `term`.
    pub fn launch_surface(&self, env: &Env) -> Res<String> {
        if let Some(v) = env
            .banto(names::LAUNCH_SURFACE)
            .filter(|v| !v.trim().is_empty())
        {
            if SURFACES.contains(&v) {
                return Ok(v.to_string());
            }
            return Err(Fail::usage(
                format!(
                    "{} is not one of {}: {v}",
                    names::env_var(names::LAUNCH_SURFACE),
                    SURFACES.join(", ")
                ),
                format!(
                    "set {} to {} or unset it",
                    names::env_var(names::LAUNCH_SURFACE),
                    SURFACES.join(" or ")
                ),
            ));
        }
        Ok(self
            .launch_surface
            .clone()
            .unwrap_or_else(|| LAUNCH_SURFACE_DEFAULT.to_string()))
    }

    /// Whether narration may be written for the screen: `BANTO_NARRATION` (true/false, 1/0) → `[output] narration` → the
    /// default (false).
    pub fn narration(&self, env: &Env) -> bool {
        env.banto_flag(names::NARRATION)
            .or(self.narration)
            .unwrap_or(NARRATION_DEFAULT)
    }

    /// Whether the Bash of workers and reviewers of scratch jobs is limited to the allowlist: `BANTO_SCRATCH_ALLOWLIST`
    /// (true/false, 1/0) → `[scratch] bash_allowlist` → the default (true).
    pub fn scratch_allowlist(&self, env: &Env) -> bool {
        env.banto_flag(names::SCRATCH_ALLOWLIST)
            .or(self.scratch_allowlist)
            .unwrap_or(SCRATCH_ALLOWLIST_DEFAULT)
    }

    /// Whether bnt's hooks write the status OSC 7501 for a lead's, worker's or reviewer's agent that does not report its
    /// status to hc: `BANTO_HERDR_STATUS_OSC` (true/false, 1/0) → `[herdr] status_osc` → default (true).
    pub fn herdr_status_osc(&self, env: &Env) -> bool {
        env.banto_flag(names::HERDR_STATUS_OSC)
            .or(self.herdr_status_osc)
            .unwrap_or(HERDR_STATUS_OSC_DEFAULT)
    }

    /// The output rule given to leads, workers and reviewers (`[output]`). None when narration is true (no rule).
    pub fn output_rule(&self, env: &Env) -> Option<String> {
        (!self.narration(env)).then(|| {
            format!(
                "Do not write progress or reasoning for the screen. No prose before or after tool calls. Reports and questions go only by message ({BIN} post, {BIN} report) and files in reports/."
            )
        })
    }

    /// The language of user-facing text: `BANTO_USER_LANG` → `[output] user_lang` → the default (`ja`). A level with a value
    /// hides the ones below. A value of the wrong form ([`is_lang_tag`]) gives the default and keeps the original in
    /// [`UserLang::bad`]. LANG and LC_* are not read.
    pub fn user_lang(&self, env: &Env) -> UserLang {
        let (raw, from) = match (env.banto(names::USER_LANG), &self.user_lang) {
            (Some(v), _) => (v.to_string(), LangFrom::Env),
            (None, Some(v)) => (v.clone(), LangFrom::Config),
            (None, None) => {
                return UserLang {
                    lang: USER_LANG_DEFAULT.into(),
                    from: LangFrom::Default,
                    bad: None,
                };
            }
        };
        if is_lang_tag(&raw) {
            UserLang {
                lang: raw,
                from,
                bad: None,
            }
        } else {
            UserLang {
                lang: USER_LANG_DEFAULT.into(),
                from: LangFrom::Default,
                bad: Some((raw, from)),
            }
        }
    }

    /// The one line on the language given to agents ([`USER_LANG_RULE`]; always, whatever `[output] narration` is).
    pub fn user_lang_rule(&self, env: &Env) -> String {
        USER_LANG_RULE.replace("{lang}", &self.user_lang(env).lang)
    }

    /// The warning line when the language value has the wrong form (the same form as [`Config::broken_warning`], with a
    /// newline; empty otherwise).
    pub fn user_lang_warning(&self, env: &Env) -> String {
        match self.user_lang(env).bad {
            Some((raw, from)) => {
                let (msg, fix) = lang_bad_text(&raw, from);
                format!("Warning: {msg}. Fix: {fix}\n")
            }
            None => String::new(),
        }
    }

    /// Whether decisions are asked one at a time: `BANTO_ASK_ONE_AT_A_TIME` → `[ask] one_at_a_time` → the default (true).
    pub fn ask_one_at_a_time(&self, env: &Env) -> bool {
        env.banto_flag(names::ASK_ONE_AT_A_TIME)
            .or(self.ask_one_at_a_time)
            .unwrap_or(ASK_ONE_AT_A_TIME_DEFAULT)
    }

    /// Whether a "later" option ends the questions: `BANTO_ASK_LATER_OPTION` → `[ask] later_option` → the default (true).
    pub fn ask_later_option(&self, env: &Env) -> bool {
        env.banto_flag(names::ASK_LATER_OPTION)
            .or(self.ask_later_option)
            .unwrap_or(ASK_LATER_OPTION_DEFAULT)
    }

    /// The banto's way of asking: `BANTO_ASK_CHANNEL` → `[ask] channel` → the default (dialog). An environment value that is
    /// not one of [`ASK_CHANNELS`] is not read. Only with ledger can an SDK banto put asks in the ledger with `bnt ask`.
    pub fn ask_channel(&self, env: &Env) -> &'static str {
        let pick = |v: &str| ASK_CHANNELS.iter().copied().find(|c| *c == v.trim());
        env.banto(names::ASK_CHANNEL)
            .and_then(pick)
            .or_else(|| self.ask_channel.as_deref().and_then(pick))
            .unwrap_or(ASK_CHANNEL_DEFAULT)
    }

    /// The fix of a refusal that tells the banto how to ask the user (`id` is the message being answered). It follows
    /// `[ask] channel`: ledger gives `bnt ask --ref <id>`, dialog gives the ask tool with buttons.
    pub fn ask_user_fix(&self, env: &Env, id: i64) -> String {
        if self.ask_channel(env) == names::ASK_CHANNEL_LEDGER {
            format!(
                "put an ask in the ledger with {BIN} {} --ref {id} and end the turn; when the user answers, run the {BIN} post answer line inbox shows, without --via",
                names::ASK_CMD
            )
        } else {
            format!(
                "ask the user with buttons ({}; put the job name or #PR in the question); when they press approve, answer with {BIN} post answer {id} --approve X, without --via (for a final, add --{} or --{})",
                crate::agent::profile(crate::agent::BANTO).ask_tool,
                names::WAIT_OK_FLAG,
                names::NO_WAIT_FLAG
            )
        }
    }

    /// How the banto asks about a question or final (the banto's inbox shows it): the `How to ask (config [ask]):` line and
    /// under it the steps of only that way, so the banto's guide does not carry both. `sdk_banto` says whether the
    /// registered banto in the ledger is an SDK conversation (`ask::banto_is_sdk`). An SDK banto with
    /// `[ask] channel = ledger` gets ledger asks (`bnt ask --ref`); others (a terminal banto, dialog) get the AskUserQuestion
    /// form (`[ask] one_at_a_time`, `later_option`). bnt decides the way, not the banto. No trailing newline.
    pub fn ask_style_line(&self, env: &Env, sdk_banto: bool) -> String {
        let tool = crate::agent::profile(crate::agent::BANTO).ask_tool;
        let ask = names::ASK_CMD;
        let conv = names::ASK_CONV_FLAG;
        if sdk_banto && self.ask_channel(env) == names::ASK_CHANNEL_LEDGER {
            return format!(
                "How to ask (config [ask]): for a question or final, put an ask in the ledger with {BIN} {ask} --ref <ID> and end the turn \
                 (do not use {tool}; do not stop the conversation. bnt builds the job name and #PR at the head of the question, the options, \
                 the recommendation and the last \"{later}\" option from the decisions)\n\
                 \x20 When the user answers on the card, bnt wakes you and the head of {BIN} inbox shows the answer and a one-line {BIN} post answer; \
                 run that line (bnt adds --approve; do not add --via)\n\
                 \x20 To show the answer field under the question in the conversation, write the question text first, then run {BIN} {ask} … --{conv} \
                 in the same turn (a bare --{conv} marks the last text of the turn; on exit 5, follow its Fix line or run the ask without --{conv})\n\
                 \x20 An ask no longer needed: {BIN} {ask} withdraw a<N> --reason '<reason>' (when the message closes, bnt withdraws it). \
                 If {BIN} {ask} refuses with exit 5, ask with {tool} as its Fix line says",
                later = names::ASK_LATER_LABEL
            );
        }
        let how = if self.ask_one_at_a_time(env) {
            format!("ask with {tool}, one question per decision")
        } else {
            format!("ask all decisions in one {tool}")
        };
        let later = if self.ask_later_option(env) {
            format!(
                ". Recommendation first, \"{}\" last",
                names::ASK_LATER_LABEL
            )
        } else {
            format!(". Recommendation first (no \"{}\")", names::ASK_LATER_LABEL)
        };
        format!(
            "How to ask (config [ask]): for a question or final, {how}{later}\n\
             \x20 To answer, run {BIN} show <ID> --answer-line 1=2,2=1 (the chosen numbers) and run the line it prints with \
             printf '%s' '<answer text>' | in front (bnt adds --approve from the options' --approve X and the - Approval: of decisions \
             where the recommendation was chosen; do not add --via)\n\
             \x20 If the --approve X of a chosen option is missing, bnt refuses and shows the fix; a type that is only in - Approval: gets a warning"
        )
    }

    /// The parallel count of one wave: `BANTO_WAVE_PARALLEL` → `[limits] wave_parallel` → the default.
    pub fn wave_parallel(&self, env: &Env) -> u32 {
        env.banto_num::<u32>("WAVE_PARALLEL")
            .filter(|n| *n > 0)
            .or(self.wave_parallel)
            .unwrap_or(WAVE_PARALLEL_DEFAULT)
    }

    /// The banto's context threshold (thousand tokens): `BANTO_CONTEXT_K` → `[limits] banto_context_k` → the default.
    pub fn banto_context_k(&self, env: &Env) -> u64 {
        env.banto_num::<u64>(names::BANTO_CONTEXT_K)
            .filter(|n| *n > 0)
            .or(self.banto_context_k)
            .unwrap_or(BANTO_CONTEXT_K_DEFAULT)
    }

    /// The limit of leads running at once: `BANTO_MAX_LEADS` → `[limits] max_leads` → computed from the CPU count and memory.
    pub fn max_leads(&self, env: &Env) -> u32 {
        self.max_leads_from(env).0
    }

    /// [`Config::max_leads`] and where it came from.
    pub fn max_leads_from(&self, env: &Env) -> (u32, Origin) {
        if let Some(n) = env
            .banto_num::<u32>("MAX_LEADS")
            .filter(|n| *n > 0)
            .or(self.max_leads)
        {
            return (n, Origin::Set);
        }
        let (ncpu, ram) = (limits::machine_ncpu(), limits::machine_ram_bytes());
        let origin = if ncpu.is_some() && ram.is_some() {
            Origin::Derived
        } else {
            Origin::Default
        };
        (limits::derive_max_leads(ncpu, ram), origin)
    }

    /// The load gate threshold (1-minute load average): `BANTO_LOAD_MAX` → `[limits] load_max`. None when neither is
    /// set: there is no load gate (a default from the CPU count does not fit every machine).
    pub fn load_max(&self, env: &Env) -> Option<f64> {
        env_float(env, names::LOAD_MAX).or(self.load_max)
    }

    /// The margin below which the watcher wakes for "a slot is free": `BANTO_WAKE_LOAD_MARGIN` → `[limits] wake_load_margin`
    /// → the threshold ([`Config::load_max`]) × [`limits::WAKE_LOAD_MARGIN_RATIO`]. None when there is no load gate.
    pub fn wake_load_margin(&self, env: &Env) -> Option<(f64, Origin)> {
        let max = self.load_max(env)?;
        Some(
            match env_float(env, names::WAKE_LOAD_MARGIN).or(self.wake_load_margin) {
                Some(x) => (x, Origin::Set),
                None => (limits::wake_margin_for(max), Origin::Derived),
            },
        )
    }

    /// The number of heavy checks at once (VERIFY slots): `BANTO_VERIFY_SLOTS` → `[limits] verify_slots` → the default. 0
    /// means no limit.
    pub fn verify_slots(&self, env: &Env) -> u32 {
        env.banto_num::<u32>(names::VERIFY_SLOTS)
            .or(self.verify_slots)
            .unwrap_or(VERIFY_SLOTS_DEFAULT)
    }

    /// The list of heavy check commands: `BANTO_HEAVY_CMDS` (comma-separated; an empty value counts as unset) →
    /// `[limits] heavy_cmds` (`[]` stops nothing) → the default. Empty entries are dropped.
    pub fn heavy_cmds(&self, env: &Env) -> Vec<String> {
        let clean = |v: Vec<String>| -> Vec<String> {
            v.into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };
        if let Some(v) = env.banto(names::HEAVY_CMDS) {
            return clean(v.split(',').map(str::to_string).collect());
        }
        match &self.heavy_cmds {
            Some(v) => clean(v.clone()),
            None => HEAVY_CMDS_DEFAULT.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// The floor (MB) of free space before writing the ledger: `BANTO_MIN_FREE_MB` → `[limits] min_free_mb` → the default.
    pub fn min_free_mb(&self, env: &Env) -> u64 {
        env.banto_num::<u64>("MIN_FREE_MB")
            .or(self.min_free_mb)
            .unwrap_or(MIN_FREE_MB_DEFAULT)
    }

    /// The floor (MB) of free space before making a worker's worktree: `BANTO_WORKTREE_MIN_FREE_MB` →
    /// `[limits] worktree_min_free_mb` → the default.
    pub fn worktree_min_free_mb(&self, env: &Env) -> u64 {
        env.banto_num::<u64>("WORKTREE_MIN_FREE_MB")
            .or(self.worktree_min_free_mb)
            .unwrap_or(WORKTREE_MIN_FREE_MB_DEFAULT)
    }

    /// The set limit (MB) of the total size of ledger backups: `BANTO_BACKUP_MAX_MB` → `[limits] backup_max_mb`. None when
    /// neither (then [`crate::ledger::backup_cap_bytes`] gives the default from the ledger size). 0 or less is ignored.
    pub fn backup_max_mb(&self, env: &Env) -> Option<u64> {
        env.banto_num::<u64>(names::BACKUP_MAX_MB)
            .filter(|n| *n > 0)
            .or(self.backup_max_mb)
    }

    /// The limit of SETUP (seconds): `BANTO_SETUP_TIMEOUT_S` → `[limits] setup_timeout_s` → [`crate::limits::SETUP_TIMEOUT`].
    pub fn setup_timeout_s(&self, env: &Env) -> u64 {
        env.banto_num::<u64>(names::SETUP_TIMEOUT_S)
            .filter(|n| *n > 0)
            .or(self.setup_timeout_s)
            .unwrap_or(crate::limits::SETUP_TIMEOUT.as_secs())
    }

    /// The limit of the integration VERIFY that sync runs (seconds): `BANTO_VERIFY_TIMEOUT_S` → `[limits]
    /// verify_timeout_s` → [`crate::verify::TIMEOUT_S`].
    pub fn verify_timeout_s(&self, env: &Env) -> u64 {
        env.banto_num::<u64>(names::VERIFY_TIMEOUT_S)
            .filter(|n| *n > 0)
            .or(self.verify_timeout_s)
            .unwrap_or(crate::verify::TIMEOUT_S)
    }

    /// How long to wait for the trust prompt (ms): `BANTO_TRUST_WAIT_MS` → `[limits] trust_wait_ms` →
    /// [`crate::limits::TRUST_WAIT_MS`].
    pub fn trust_wait_ms(&self, env: &Env) -> u64 {
        env.banto_num::<u64>(names::TRUST_WAIT_MS)
            .or(self.trust_wait_ms)
            .unwrap_or(crate::limits::TRUST_WAIT_MS)
    }

    /// The limit of git (seconds): `BANTO_GIT_TIMEOUT_S` → `[limits] git_timeout_s` → [`crate::limits::GIT_TIMEOUT`].
    pub fn git_timeout_s(&self, env: &Env) -> u64 {
        env.banto_num::<u64>(names::GIT_TIMEOUT_S)
            .filter(|n| *n > 0)
            .or(self.git_timeout_s)
            .unwrap_or(crate::limits::GIT_TIMEOUT.as_secs())
    }

    /// The limit of gh (seconds): `BANTO_GH_TIMEOUT_S` → `[limits] gh_timeout_s` → [`crate::limits::GH_TIMEOUT`].
    pub fn gh_timeout_s(&self, env: &Env) -> u64 {
        env.banto_num::<u64>(names::GH_TIMEOUT_S)
            .filter(|n| *n > 0)
            .or(self.gh_timeout_s)
            .unwrap_or(crate::limits::GH_TIMEOUT.as_secs())
    }

    /// The grace before an SDK banto claims (ms, 0 or more): `BANTO_SDK_CLAIM_GRACE_MS` → `[limits] sdk_claim_grace_ms` →
    /// [`crate::limits::CLAIM_GRACE_MS`].
    pub fn sdk_claim_grace_ms(&self, env: &Env) -> i64 {
        env.banto_num::<i64>(names::SDK_CLAIM_GRACE_MS)
            .filter(|n| *n >= 0)
            .or(self.sdk_claim_grace_ms.and_then(|n| i64::try_from(n).ok()))
            .unwrap_or(crate::limits::CLAIM_GRACE_MS)
    }

    /// How long (minutes, 1 or more) a question or final to the banto waits before the answer-wait alarm:
    /// `BANTO_ANSWER_WAIT_MIN` → `[limits] answer_wait_min` → [`ANSWER_WAIT_MIN_DEFAULT`].
    pub fn answer_wait_min(&self, env: &Env) -> u64 {
        env.banto_num::<u64>(names::ANSWER_WAIT_MIN)
            .filter(|n| *n > 0)
            .or(self.answer_wait_min)
            .unwrap_or(ANSWER_WAIT_MIN_DEFAULT)
    }

    /// How long (minutes, 1 or more) a lead, worker or reviewer stays blocked before the agent-blocked alarm:
    /// `BANTO_AGENT_BLOCKED_MIN` → `[limits] agent_blocked_min` → [`AGENT_BLOCKED_MIN_DEFAULT`].
    pub fn agent_blocked_min(&self, env: &Env) -> u64 {
        env.banto_num::<u64>(names::AGENT_BLOCKED_MIN)
            .filter(|n| *n > 0)
            .or(self.agent_blocked_min)
            .unwrap_or(AGENT_BLOCKED_MIN_DEFAULT)
    }

    /// The subscription kinds allowed for an SDK banto: `BANTO_SUBSCRIPTIONS` (comma-separated) → `[banto] subscriptions` →
    /// empty. Empty means no limit (the host only checks that subscriptionType is not empty).
    pub fn banto_subscriptions(&self, env: &Env) -> Vec<String> {
        let clean = |v: Vec<String>| -> Vec<String> {
            v.into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };
        if let Some(v) = env.banto(names::BANTO_SUBSCRIPTIONS) {
            return clean(v.split(',').map(str::to_string).collect());
        }
        clean(self.banto_subscriptions.clone().unwrap_or_default())
    }

    /// The heading text of the next steps in the banto's reply: `BANTO_NEXT_STEPS_HEAD` → `[banto] next_steps_head` →
    /// None (no check). Blank counts as unset.
    pub fn next_steps_head(&self, env: &Env) -> Option<String> {
        env.banto(names::NEXT_STEPS_HEAD)
            .map(str::to_string)
            .or_else(|| self.next_steps_head.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    /// The MCP servers checked for an --mcp job: `BANTO_MCP_REQUIRED` (comma-separated) → `[mcp] required` → empty (all
    /// servers in the log).
    pub fn mcp_required(&self, env: &Env) -> Vec<String> {
        let raw: Vec<String> = match env.banto(names::MCP_REQUIRED) {
            Some(v) => v.split(',').map(str::to_string).collect(),
            None => self.mcp_required.clone().unwrap_or_default(),
        };
        raw.into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// How long to wait for the MCP servers to load (seconds; 0 reads once): `BANTO_MCP_WAIT_S` → `[mcp] wait_s` →
    /// [`MCP_WAIT_S_DEFAULT`].
    pub fn mcp_wait_s(&self, env: &Env) -> u64 {
        env.banto_num::<u64>(names::MCP_WAIT_S)
            .or(self.mcp_wait_s)
            .unwrap_or(MCP_WAIT_S_DEFAULT)
    }

    /// Whether cargo may use incremental builds: `BANTO_CARGO_INCREMENTAL` (true/false, 1/0) → `[limits] cargo_incremental`
    /// → the default.
    pub fn cargo_incremental(&self, env: &Env) -> bool {
        env.banto_flag(names::CARGO_INCREMENTAL)
            .or(self.cargo_incremental)
            .unwrap_or(CARGO_INCREMENTAL_DEFAULT)
    }

    /// Whether cargo_incremental was set explicitly by an environment variable or config.toml.
    pub fn cargo_incremental_explicit(&self, env: &Env) -> bool {
        env.banto_flag(names::CARGO_INCREMENTAL).is_some() || self.cargo_incremental.is_some()
    }

    /// The folders removed from the worktree root by finish's cleanup and after merge (relative paths, for example
    /// `sdk-host/node_modules`): `BANTO_SWEEP_DIRS` (comma-separated) → `[limits] sweep_dirs` → the default (only target).
    /// Empty entries, `.`, absolute paths and ones with `..` are dropped (the remover checks links,
    /// [`crate::flow::sweep_target`]).
    pub fn sweep_dirs(&self, env: &Env) -> Vec<String> {
        let raw: Vec<String> = if let Some(v) = env.banto(names::SWEEP_DIRS) {
            v.split(',').map(str::to_string).collect()
        } else {
            match &self.sweep_dirs {
                Some(v) => v.clone(),
                None => SWEEP_DIRS_DEFAULT.iter().map(|s| s.to_string()).collect(),
            }
        };
        raw.into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| {
                let p = std::path::Path::new(s);
                !s.is_empty()
                    && p.components()
                        .all(|c| matches!(c, std::path::Component::Normal(_)))
            })
            .collect()
    }

    /// Whether the task workspace's sweep_dirs are removed after a successful merge: `BANTO_SWEEP_ON_MERGE` (true/false,
    /// 1/0) → `[limits] sweep_on_merge` → the default (true).
    pub fn sweep_on_merge(&self, env: &Env) -> bool {
        env.banto_flag(names::SWEEP_ON_MERGE)
            .or(self.sweep_on_merge)
            .unwrap_or(SWEEP_ON_MERGE_DEFAULT)
    }

    /// The cwd of an SDK banto (`bnt banto start --sdk`): `BANTO_CWD` → `[banto] cwd` → None (the caller uses the banto
    /// home). `~/` expands to HOME.
    pub fn banto_cwd(&self, env: &Env) -> Option<PathBuf> {
        let v = env
            .banto("CWD")
            .filter(|v| !v.trim().is_empty())
            .map(str::to_string)
            .or_else(|| self.banto_cwd.clone())?;
        match v.strip_prefix("~/") {
            Some(rest) => env.home().ok().map(|h| h.join(rest)),
            None => Some(PathBuf::from(v)),
        }
    }

    /// The readers of the project's JSON version (`[projects.<project>] contract_readers`; empty when absent).
    pub fn contract_readers(&self, project: &str) -> &[ContractReader] {
        self.readers
            .iter()
            .find(|(p, _)| p == project)
            .map(|(_, v)| v.as_slice())
            .unwrap_or(&[])
    }

    /// The one line of all tests of the project (`[projects.<project>] verify_full`). None when absent; then the integration
    /// verify is only the task VERIFYs joined.
    pub fn verify_full(&self, project: &str) -> Option<&str> {
        self.verify_full
            .iter()
            .find(|(p, _)| p == project)
            .map(|(_, v)| v.as_str())
    }

    /// Whether there is at least one element of approval delegation (a predicate of the features table `reach`).
    pub fn has_proxy(&self) -> bool {
        !self.delegates.is_empty()
    }

    /// The `[[delegate]]` elements (only the readable ones, in the order written).
    pub fn delegates(&self) -> &[Delegate] {
        &self.delegates
    }

    /// The `[[guard]]` rules (only the readable ones, in the order written; none by default).
    pub fn guards(&self) -> &[crate::guard::Rule] {
        &self.guards
    }

    /// How many `[[guard]]` elements were dropped.
    pub fn guards_dropped(&self) -> usize {
        self.guards_dropped
    }

    /// `[[mcp_fallback]]` (only the readable ones, in the order written; none by default).
    pub fn mcp_fallbacks(&self) -> &[McpFallback] {
        &self.mcp_fallbacks
    }

    /// `[ui] addresses` (only the readable ones; none by default).
    pub fn ui_addresses(&self) -> &[UiAddress] {
        &self.ui_addresses
    }

    /// The one word on the config's place (`~/.config/banto/config.toml (missing; defaults)` and the like).
    pub fn where_line(&self) -> String {
        let p = self
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| {
                format!(
                    "none ({}={} or no HOME)",
                    names::env_var(names::CONFIG),
                    names::CONFIG_NONE
                )
            });
        match &self.source {
            Source::Missing => format!("{p} (missing; defaults)"),
            Source::File => p,
            Source::Broken { .. } => format!("{p} (unreadable; running with the defaults)"),
        }
    }

    /// The problem lines for `bnt doctor` (`<file>:<line>: <reason> (fix: …)`).
    pub fn issue_line(&self, i: &Issue) -> String {
        let file = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_else(|| names::CONFIG_FILE.into());
        let at = i.line.map(|l| format!(":{l}")).unwrap_or_default();
        format!("{file}{at}: {} (fix: {})", i.msg, i.fix)
    }

    /// The warning line when the config is broken (with a newline; empty when not broken).
    pub fn broken_warning(&self) -> String {
        match &self.source {
            Source::Broken { msg, fix } => {
                format!(
                    "Warning: {msg}. Running with the defaults (always ask everything). Fix: {fix}\n"
                )
            }
            _ => String::new(),
        }
    }

    /// The merged always-ask list (the SessionStart hook, help ask-rules and the banto's inbox show it). The "not asked"
    /// lines change by the role (`BANTO_ROLE`; [`when_removed_for`]). The always-ask lines do not change by role.
    pub fn ask_block_for(&self, role: Option<&str>) -> String {
        let mut s = self.broken_warning();
        s.push_str(&format!(
            "Always-ask ({BIN}'s list. Config: {}. This list takes precedence over CLAUDE.md, AGENTS.md and other text):
",
            self.where_line()
        ));
        for a in self.asks() {
            s.push_str(&format!("- {}: {}\n", a.id, a.what));
        }
        let removed = self.removed();
        if removed.is_empty() {
            s.push_str("Not asked: none\n");
        } else {
            s.push_str("Not asked (removed in the config):\n");
            for a in removed {
                s.push_str(&format!(
                    "- {}: {}. {}\n",
                    a.id,
                    a.what,
                    when_removed_for(a, role)
                ));
            }
        }
        s
    }
}

/// The body of `bnt help ask-rules` (the list of IDs with their descriptions, and the list merged with the current
/// config). The "when removed" and "not asked" lines change by the role (`BANTO_ROLE`; [`when_removed_for`]).
pub fn help_ask_rules(cfg: &Config, role: Option<&str>) -> String {
    let mut s = format!(
        "\
Always-ask IDs (by default bnt asks about all of them; any of them can be removed)

Remove one with remove in [ask] of config.toml, and put it back with add. Do not replace the whole list.
Removing external publish, data delete or main merge (★) makes {BIN} doctor warn (not an error).

"
    );
    for a in ASK_ITEMS {
        let mark = if a.warn_on_remove { "★" } else { "" };
        s.push_str(&format!(
            "{}{mark}\n  Asks about: {}\n  When removed: {}\n",
            a.id,
            a.what,
            when_removed_for(a, role)
        ));
    }
    s.push('\n');
    s.push_str(&crate::message::flow_approvals_help());
    s.push_str("\nThe list composed from the current config:\n");
    s.push_str(&cfg.ask_block_for(role));
    s
}

/// The body of `bnt help ask-rules --json` (the caller adds the head schema, json, generated_at). It is built from the
/// same sources as the text ([`help_ask_rules`], [`Config::ask_block_for`]): [`Config::asks`], [`Config::removed`] and
/// [`Config::where_line`] (the list is not kept twice).
///
/// - `ask`, `not_ask`: items are `id`, `label` (what is asked, the `- <id>: <here>` of the text) and `desc` (the
///   behavior when removed; the text changes by role)
/// - `config`: the path of the config file read (null when none). `config_line` is the same line as "config …" of the
///   text, and `config_state` is `file`, `missing` or `broken`
pub fn ask_rules_json(
    cfg: &Config,
    role: Option<&str>,
) -> serde_json::Map<String, serde_json::Value> {
    use serde_json::json;
    // the screen's JSON: no role is read as the UI, not as the banto (the default of no role for the text)
    let role = role.or(Some(crate::context::UI));
    let item = |a: &AskItem| {
        json!({
            "id": a.id,
            "label": a.what,
            "desc": when_removed_for(a, role),
        })
    };
    let mut m = serde_json::Map::new();
    m.insert("ask".into(), cfg.asks().into_iter().map(item).collect());
    m.insert(
        "not_ask".into(),
        cfg.removed().into_iter().map(item).collect(),
    );
    m.insert(
        "config".into(),
        json!(cfg.path.as_ref().map(|p| p.display().to_string())),
    );
    m.insert("config_line".into(), json!(cfg.where_line()));
    let state = match &cfg.source {
        Source::Missing => "missing",
        Source::File => "file",
        Source::Broken { .. } => "broken",
    };
    m.insert("config_state".into(), json!(state));
    m
}

/// The body of `bnt help config --json` (the caller adds the head schema, json, generated_at).
///
/// - `config`, `config_state`: the same as [`ask_rules_json`] (the path of the config file read or null, and `file`,
///   `missing`, `broken`)
/// - `user_lang`: the user-facing language in effect (the default when the form is wrong). `user_lang_from` is `env`,
///   `config` or `default`
pub fn config_json(cfg: &Config, env: &Env) -> serde_json::Map<String, serde_json::Value> {
    use serde_json::json;
    let mut m = serde_json::Map::new();
    let full = ask_rules_json(cfg, None);
    for k in ["config", "config_state"] {
        if let Some(v) = full.get(k) {
            m.insert(k.into(), v.clone());
        }
    }
    let lang = cfg.user_lang(env);
    m.insert("user_lang".into(), json!(lang.lang));
    m.insert("user_lang_from".into(), json!(lang.from.word()));
    m
}

/// The "limits" line of doctor (the values in effect and where they came from: set, computed, default).
/// [`crate::configview::limits_line`] adds the "shell" line after it.
pub fn limits_head(cfg: &Config, env: &Env) -> String {
    let set_or = |set: bool| if set { Origin::Set } else { Origin::Default }.word();
    let wave = cfg.wave_parallel(env);
    let (leads, ho) = cfg.max_leads_from(env);
    let load = match (cfg.load_max(env), cfg.wake_load_margin(env)) {
        (Some(max), Some((margin, mo))) => format!(
            "load gate {} ({}), watcher margin {} ({})",
            fmt_load(max),
            Origin::Set.word(),
            fmt_load(margin),
            mo.word()
        ),
        _ => "load gate off".to_string(),
    };
    let free = cfg.min_free_mb(env);
    let wt = cfg.worktree_min_free_mb(env);
    format!(
        "Limits: wave {wave} ({}), leads {leads} ({}), {load}, free space {free} MB ({}), worktree free space {wt} MB ({})",
        set_or(
            env.banto_num::<u32>("WAVE_PARALLEL").is_some_and(|n| n > 0)
                || cfg.wave_parallel.is_some()
        ),
        ho.word(),
        set_or(env.banto_num::<u64>("MIN_FREE_MB").is_some() || cfg.min_free_mb.is_some()),
        set_or(
            env.banto_num::<u64>("WORKTREE_MIN_FREE_MB").is_some()
                || cfg.worktree_min_free_mb.is_some()
        ),
    )
}

/// A load number (up to 2 decimals; trailing zeros dropped).
fn fmt_load(x: f64) -> String {
    let s = format!("{x:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The head of the tie lines in the template (after `# `; the lines come from [`crate::reach::ties`]; not a key that can
/// be written).
const TIE_HEAD: &str = "Tie: ";

/// The body of the `bnt help config` template (only shown; no file is made). `tie_lines` are the tie lines (the text
/// after [`TIE_HEAD`]; [`crate::configview::template`] builds them).
pub fn template_with(tie_lines: &[String]) -> String {
    let ids: Vec<&str> = ASK_ITEMS.iter().map(|a| a.id).collect();
    format!(
        "\
# {BIN} personal config (without this file everything is default. Check it with {BIN} doctor)
# Place: {cfg_var} → $XDG_CONFIG_HOME/{dir}/{file} (when absolute) → ~/{xdg}/{dir}/{file}
# Precedence: environment variable ({env}<KEY>) > this file > default. For models the brief's MODEL comes first
schema = {SCHEMA}
# {k_hc} = \"~/{hc_rel}\"   # where hc (herdr-core) is ({env}{hc_var}. Absolute or ~/). Default ~/{hc_rel}, else hc on PATH
# shell = \"/bin/bash\"         # launch shell (terminals, SETUP, VERIFY, {BIN} slot. {env}SHELL. Absolute). Default $SHELL (when sh, bash, zsh, dash or ksh), else /bin/sh

[ask]
# Add to or remove from the always-ask items. By default bnt asks about all of them (IDs are explained in {BIN} help ask-rules)
# ID: {ids}
# remove = [\"pr-create\"]
# add = []
# {k_one} = {one_def}       # the banto asks the decisions of a question or final one at a time. false asks them all at once ({env}{one_var})
# {k_later} = {later_def}        # the banto puts \"{later_label}\" last in its asks ({env}{later_var})
# {k_channel} = \"{ASK_CHANNEL_DEFAULT}\"      # how the banto asks. dialog is AskUserQuestion; ledger is the SDK banto putting an ask in the ledger with {BIN} ask ({env}{channel_var})

[{t_agent}]
# {k_kind} = \"{kind_def}\"         # the coding agent that runs leads, workers and reviewers. Supported: {kinds} (claude is Claude Code, codex is the Codex CLI: hc terminals only). The banto runs on Claude Code ({env}{kind_var})
# {k_codex_model} = \"\"       # the model of the roles on codex (passed as --model). Empty: codex's own default ({env}{codex_model_var})

[models]
# worker = \"{WORKER_MODEL_DEFAULT}\"     # worker ({env}WORKER_MODEL)
# reviewer = \"{REVIEWER_MODEL_DEFAULT}\"     # reviewer ({env}REVIEWER_MODEL)
# {k_lead} = \"{LEAD_MODEL_DEFAULT}\"         # lead (default of --model of {BIN} start. {env}{lead_var})

[{t_launch}]
# {k_surface} = \"{LAUNCH_SURFACE_DEFAULT}\"        # where the lead is launched (default of --surface of {BIN} start. term is the agent in a terminal, sdk is the agent's SDK host (Claude Code: the Agent SDK host). Workers and reviewers stay in terminals. {env}{surface_var})

[{t_output}]
# {k_narr} = {narr_def}         # whether leads, workers and reviewers may write prose on the screen. false adds a rule not to ({env}{narr_var})
# {k_lang} = \"{USER_LANG_DEFAULT}\"        # language of user-facing text (questions, decisions, final, the QUESTION of a report). A tag like ja, en, pt-BR. Type words stay English ({env}{lang_var})

[{t_scratch}]
# {k_allow} = {allow_def}      # limit the Bash of workers and reviewers of kind scratch jobs to the read-only allowlist ({env}{allow_var})

[{t_herdr}]
# {k_osc} = {osc_def}         # for a lead's, worker's or reviewer's agent that does not report its status to hc, bnt's hooks write working/idle to its terminal ({env}{osc_var})

[limits]
# wave_parallel = {WAVE_PARALLEL_DEFAULT}          # workers run in parallel in one wave ({env}WAVE_PARALLEL)
# max_leads = 4              # leads running at once. Default max(1, min(CPU count, memory GiB / {lead_gib})) ({env}MAX_LEADS)
# {k_load} = 20               # load gate: start and worker refuse while the 1-minute load average is at or above this. Default none: no load gate ({env}{load_var})
# {k_margin} = 2.0     # with a load gate, the watcher wakes \"free slot\" below gate − this. Default gate × {ratio} ({env}{margin_var})
# The default max_leads comes from the CPU count and memory (values and origins are on the Limits line of {BIN} doctor)
# By default VERIFY slots are not limited (verify_slots=0) and heavy_cmds is empty. On a small machine (such as 8GiB) add verify_slots=1 and heavy_cmds
# verify_slots = 1           # heavy checks (VERIFY, {BIN} slot) run at once on the whole machine. 0 means no limit ({env}VERIFY_SLOTS)
# heavy_cmds = [{heavy}] # heavy checks. Stopped when a worker or reviewer runs them without wrapping in {BIN} slot -- ({env}{heavy_var}. Comma-separated)
# min_free_mb = {MIN_FREE_MB_DEFAULT}          # minimum free space in MB before writing the ledger ({env}MIN_FREE_MB)
# worktree_min_free_mb = {WORKTREE_MIN_FREE_MB_DEFAULT} # minimum free space in MB before making a worker's worktree ({env}WORKTREE_MIN_FREE_MB)
# {k_bmax} = {BACKUP_MAX_MB_DEFAULT}        # total limit in MB of ledger backups. Over it, the oldest are removed (the newest one stays). Default the smaller of ledger size × {bfactor} and {BACKUP_MAX_MB_DEFAULT} ({env}{bmax_var})
# {CARGO_INCREMENTAL_KEY} = {CARGO_INCREMENTAL_DEFAULT} # false sets {inc_var}={inc_off} for the children of terminals, VERIFY and {BIN} slot (the parent's value wins. {env}{inc_key}). If unset, terminals set it only when the work root has Cargo.toml
# sweep_dirs = [\"target\"] # folders removed from the worktree root at finish cleanup and after merge (relative paths. {env}{sweep_var}. Comma-separated. Absolute paths, paths with .., and paths through or to a link are not removed). Example: [\"target\", \"sdk-host/node_modules\", \".venv\"]. Anything but target is removed without a mark
# {SWEEP_ON_MERGE_KEY} = {SWEEP_ON_MERGE_DEFAULT} # after a successful merge, remove sweep_dirs from that task's worktree (target holding a cargo lock stays. {env}{som_var})
# {k_setup} = {setup_default}      # limit of a worker's SETUP (seconds). Raise it on a slow machine ({env}{setup_var})
# {k_vto} = {vto_default}     # limit of the integration VERIFY that {BIN} sync runs (seconds) ({env}{vto_var})
# {k_trust} = {trust_default}        # limit of waiting for the trust screen when launching a worker or reviewer (milliseconds) ({env}{trust_var})
# {k_git} = {git_default}         # limit of one git run (seconds, push included) ({env}{git_var})
# {k_gh} = {gh_default}           # limit of one gh run (seconds) ({env}{gh_var})
# {k_grace} = {grace_default}  # grace until the SDK banto claims (milliseconds). After it, lost ({env}{grace_var})
# {k_aw} = {aw_default}      # a question or final to the banto with no answer for this many minutes shows the alarm answer-wait in status ({env}{aw_var})
# {k_ab} = {ab_default}      # a lead, worker or reviewer blocked (permission prompt, or a worker's BLOCKED report with no answer) this many minutes shows the alarm agent-blocked ({env}{ab_var})
# banto_context_k = {BANTO_CONTEXT_K_DEFAULT}       # context threshold of one banto conversation (thousand tokens). A Stop over it asks for a handoff note ({env}CONTEXT_K)
{ties}
[banto]
# SDK banto ({BIN} banto start --sdk). Its agent starts in the banto home ({BIN} banto home prints it); leave cwd unset
# (a cwd elsewhere loads that folder's instructions and not the guide, and doctor warns)
# cwd = \"~/work\"               # only to override the home ({env}CWD. Absolute or ~/)
# {k_subs} = [\"Claude Max\"]  # subscription kinds allowed ({env}{subs_var}. Comma-separated). By default any; bnt only checks that the login is a subscription
# {k_next} = \"## Next steps\"  # the heading of the next steps in the banto's reply ({env}{next_var}). Its Stop blocks a reply whose items under it have no q<N>, B<N> or job name. Unset: no check

[{mcp_t}]
# For an --mcp job, after the lead starts, {BIN} mcp check checks from the conversation log whether the MCP tools work
# {mcp_req} = [\"example-mcp\"]   # names of the servers to check ({env}{mcp_req_var}. Comma-separated). Default all servers in the log. Example: [\"aws-mcp\"] on this machine
# {mcp_wait} = {mcp_wait_def}            # limit of waiting for loading (seconds). Still loading after it counts as unavailable (timed out) ({env}{mcp_wait_var})

[{ui_t}]
# The addresses (host:port) the user's screen is served at. {BIN} hook pre-tool denies requests to them from the Bash of the agents {BIN} runs
# (the answers on the screen are the user's). Default none: no check. Not settable by environment variables
# {ui_addr} = [\"127.0.0.1:8080\", \"host.example:8443\"]

# A section per project (the name in {BIN} start --project). Not settable by environment variables (an array of tables)
# When {contract}'s JSON_VERSION changes on the job branch, post final and verify --integration compare it with the readers' versions
# verify_full is one line that runs all tests. If set, the integration verify runs it once and passes {env}VERIFY_FULL_DONE=1 to the following task VERIFYs.
# After the integration verify passes, sync runs only the task VERIFYs ({env}VERIFY_SCOPE=sync. The PR's CI runs everything)
# [projects.example]
# verify_full = \"make test\"
# contract_readers = [{{ name = \"screen\", repo = \"~/work/example/screen\", file = \"internal/version.go\", pattern = \"const JSONVersion = {slot}\" }}]

# Approval delegation (what {BIN} post answer <ID> --approve X --via delegated lets through. One [[{dg}]] per item). Not settable by environment variables
# Delegation is refused when the integration diff touches the approval core (bnt's approval files) or after a conflict (except for re-ask message). After head changes, it carries over under the same conditions as the button
# [[{dg}]]
# name = \"docs\"                      # name kept as by of approve in events
# approve = [\"merge\"]                # merge, install, pr (not discard)
# repos = [\"/absolute/path/example\"]  # job repos (absolute paths)
# jobs = [\"20260101-example\"]        # optional. Job names as they are (no glob)
# until = 2026-12-31                  # until this day (inclusive)
# why = \"docs-only jobs\"              # reason for the delegation

# Approval gate ({BIN} hook pre-tool. One [[{gd}]] per item). Default none, which stops nothing. Not settable by environment variables (an array of tables).
# If the job has no approval for the category of the first rule that matches from the top ({BIN} post answer <ID> --approve <category>),
# workers, reviewers and leads are stopped; for the banto, the user is asked to confirm every call (delegation does not let it through). Patterns are globs with * and ?, matched
# case-insensitively against the whole tool input text (Bash: command; others: the string values joined). Put * before and after; \" * \" also matches one space
# [[{gd}]]
# category = \"billing\"                  # name of an always-ask category ({ids})
# tools = [\"Bash\"]                      # tool names (exact match. A trailing * matches the prefix. Example \"mcp__example__*\")
# match = [\"*example-cli * charge *\"]   # matches if any one matches
# why = \"charged per call\"              # optional. One line shown as the reason for stopping

# CLI that replaces an MCP server ({BIN} hook pre-tool. One [[{mf}]] per item). Default none. Not settable by environment variables (an array of tables).
# For an --mcp job, after {BIN} mcp check records the server as unavailable, when a Bash input of a lead, worker or reviewer matches match,
# bnt leaves a \"fell back to CLI\" mark in events and, on the first mark, posts an info to the banto (the tool is not stopped). The final of a job
# with the mark needs a `{mfl} …` line. Patterns are the same globs as match of [[{gd}]]
# [[{mf}]]
# server = \"example-mcp\"                # MCP server name. Example: \"aws-mcp\" on this machine
# match = [\"example-cli *\"]             # matches if any one matches. Example: [\"aws *\"] on this machine
",
        cfg_var = names::env_var(names::CONFIG),
        gd = names::GUARD_TABLE,
        mf = names::MCP_FALLBACK_TABLE,
        mfl = names::MCP_FINAL_LINE,
        dir = names::CONFIG_DIR,
        file = names::CONFIG_FILE,
        xdg = names::XDG_CONFIG_DEFAULT_REL,
        env = names::ENV_PREFIX,
        ids = ids.join(", "),
        contract = names::JSON_CONTRACT_FILE,
        slot = READER_SLOT,
        heavy = HEAVY_CMDS_EXAMPLE
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(", "),
        heavy_var = names::HEAVY_CMDS,
        lead_gib = limits::LEAD_RAM_GIB,
        k_load = names::LIMITS_KEY_LOAD_MAX,
        k_bmax = names::LIMITS_KEY_BACKUP_MAX_MB,
        bmax_var = names::BACKUP_MAX_MB,
        bfactor = crate::limits::BACKUP_MAX_LEDGER_FACTOR,
        load_var = names::LOAD_MAX,
        k_margin = names::LIMITS_KEY_WAKE_LOAD_MARGIN,
        ratio = fmt_load(limits::WAKE_LOAD_MARGIN_RATIO),
        margin_var = names::WAKE_LOAD_MARGIN,
        sweep_var = names::SWEEP_DIRS,
        som_var = names::SWEEP_ON_MERGE,
        k_hc = names::CONFIG_KEY_HC_BIN,
        hc_rel = names::HC_BIN_REL,
        hc_var = names::HC_BIN,
        k_setup = names::LIMITS_KEY_SETUP_TIMEOUT_S,
        setup_default = crate::limits::SETUP_TIMEOUT.as_secs(),
        setup_var = names::SETUP_TIMEOUT_S,
        k_vto = names::LIMITS_KEY_VERIFY_TIMEOUT_S,
        vto_default = crate::verify::TIMEOUT_S,
        vto_var = names::VERIFY_TIMEOUT_S,
        k_trust = names::LIMITS_KEY_TRUST_WAIT_MS,
        trust_default = crate::limits::TRUST_WAIT_MS,
        trust_var = names::TRUST_WAIT_MS,
        k_git = names::LIMITS_KEY_GIT_TIMEOUT_S,
        git_default = crate::limits::GIT_TIMEOUT.as_secs(),
        git_var = names::GIT_TIMEOUT_S,
        k_gh = names::LIMITS_KEY_GH_TIMEOUT_S,
        gh_default = crate::limits::GH_TIMEOUT.as_secs(),
        gh_var = names::GH_TIMEOUT_S,
        k_aw = names::LIMITS_KEY_ANSWER_WAIT_MIN,
        aw_default = ANSWER_WAIT_MIN_DEFAULT,
        aw_var = names::ANSWER_WAIT_MIN,
        k_ab = names::LIMITS_KEY_AGENT_BLOCKED_MIN,
        ab_default = AGENT_BLOCKED_MIN_DEFAULT,
        ab_var = names::AGENT_BLOCKED_MIN,
        k_grace = names::LIMITS_KEY_SDK_CLAIM_GRACE_MS,
        grace_default = crate::limits::CLAIM_GRACE_MS,
        grace_var = names::SDK_CLAIM_GRACE_MS,
        k_subs = names::BANTO_KEY_SUBSCRIPTIONS,
        k_next = names::BANTO_KEY_NEXT_STEPS_HEAD,
        next_var = names::NEXT_STEPS_HEAD,
        ui_t = names::UI_TABLE,
        ui_addr = names::UI_KEY_ADDRESSES,
        mcp_t = names::MCP_TABLE,
        mcp_req = names::MCP_KEY_REQUIRED,
        mcp_req_var = names::MCP_REQUIRED,
        mcp_wait = names::MCP_KEY_WAIT_S,
        mcp_wait_def = MCP_WAIT_S_DEFAULT,
        mcp_wait_var = names::MCP_WAIT_S,
        subs_var = names::BANTO_SUBSCRIPTIONS,
        inc_var = names::CARGO_INCREMENTAL_VAR,
        inc_off = names::CARGO_INCREMENTAL_OFF,
        inc_key = names::CARGO_INCREMENTAL,
        dg = names::DELEGATE_TABLE,
        ties = tie_lines
            .iter()
            .map(|t| format!("# {TIE_HEAD}{t}\n"))
            .collect::<String>(),
        k_one = names::ASK_KEY_ONE_AT_A_TIME,
        one_def = ASK_ONE_AT_A_TIME_DEFAULT,
        one_var = names::ASK_ONE_AT_A_TIME,
        k_later = names::ASK_KEY_LATER_OPTION,
        later_def = ASK_LATER_OPTION_DEFAULT,
        later_label = names::ASK_LATER_LABEL,
        later_var = names::ASK_LATER_OPTION,
        k_channel = names::ASK_KEY_CHANNEL,
        channel_var = names::ASK_CHANNEL,
        k_lead = names::MODELS_KEY_LEAD,
        lead_var = names::LEAD_MODEL,
        t_agent = names::AGENT_TABLE,
        k_kind = names::AGENT_KEY_KIND,
        kind_def = agent::DEFAULT,
        kinds = agent::kind_words(", "),
        kind_var = names::AGENT_KIND,
        k_codex_model = names::AGENT_KEY_CODEX_MODEL,
        codex_model_var = names::CODEX_MODEL,
        t_launch = names::LAUNCH_TABLE,
        k_surface = names::LAUNCH_KEY_SURFACE,
        surface_var = names::LAUNCH_SURFACE,
        t_output = names::OUTPUT_TABLE,
        k_narr = names::OUTPUT_KEY_NARRATION,
        narr_def = NARRATION_DEFAULT,
        narr_var = names::NARRATION,
        k_lang = names::OUTPUT_KEY_USER_LANG,
        lang_var = names::USER_LANG,
        t_scratch = names::SCRATCH_TABLE,
        k_allow = names::SCRATCH_KEY_BASH_ALLOWLIST,
        allow_def = SCRATCH_ALLOWLIST_DEFAULT,
        allow_var = names::SCRATCH_ALLOWLIST,
        t_herdr = names::HERDR_TABLE,
        k_osc = names::HERDR_KEY_STATUS_OSC,
        osc_def = HERDR_STATUS_OSC_DEFAULT,
        osc_var = names::HERDR_STATUS_OSC,
    )
}

/// The value of the user-facing language and where it came from ([`Config::user_lang`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserLang {
    pub lang: String,
    pub from: LangFrom,
    /// the value dropped for its wrong form and where it came from (then `lang` is the default)
    pub bad: Option<(String, LangFrom)>,
}

/// Where the language value came from (the doctor line and `user_lang_from` of `help config --json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LangFrom {
    Env,
    Config,
    Default,
}

impl LangFrom {
    pub fn word(self) -> &'static str {
        match self {
            LangFrom::Env => "env",
            LangFrom::Config => "config",
            LangFrom::Default => "default",
        }
    }
}

/// The short form of BCP 47, `^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$` (not checked against a registry).
pub fn is_lang_tag(s: &str) -> bool {
    let mut parts = s.split('-');
    let head = parts.next().unwrap_or_default();
    (2..=3).contains(&head.len())
        && head.bytes().all(|b| b.is_ascii_lowercase())
        && parts.all(|p| (2..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// The reason and the fix when the language value has the wrong form.
fn lang_bad_text(raw: &str, from: LangFrom) -> (String, String) {
    let at = match from {
        LangFrom::Env => names::env_var(names::USER_LANG),
        _ => format!("[{}] {}", names::OUTPUT_TABLE, names::OUTPUT_KEY_USER_LANG),
    };
    (
        format!(
            "{at} is not a language tag like ja, en or pt-BR: {raw}. Using {USER_LANG_DEFAULT}"
        ),
        format!("set {at} to a tag like \"en\" or unset it"),
    )
}

/// `YYYY-MM-DD` (month 1 to 12, day 1 to 31).
fn is_ymd(s: &str) -> bool {
    let num = |r: Range<usize>| {
        s.get(r)
            .filter(|x| x.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|x| x.parse::<u32>().ok())
    };
    s.len() == 10
        && s.as_bytes()[4] == b'-'
        && s.as_bytes()[7] == b'-'
        && matches!(
            (num(0..4), num(5..7), num(8..10)),
            (Some(_), Some(1..=12), Some(1..=31))
        )
}

fn line_of(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count() + 1
}

/// The first line where `"<id>"` appears (a hint for the warning line; None when not found).
fn find_line(text: &str, id: &str) -> Option<usize> {
    let q = format!("\"{id}\"");
    let q2 = format!("'{id}'");
    text.lines()
        .position(|l| {
            let code = l.split('#').next().unwrap_or("");
            code.contains(&q) || code.contains(&q2)
        })
        .map(|i| i + 1)
}

/// Reading per key and recording the problems.
struct Reader<'t> {
    text: &'t str,
    issues: Vec<Issue>,
    /// the section being read (shown in the refusal texts for bools and integers)
    sec: &'static str,
}

type Key<'i> = Spanned<std::borrow::Cow<'i, str>>;

impl Reader<'_> {
    fn ng(&mut self, span: Range<usize>, msg: String, fix: String) {
        self.issues.push(Issue {
            level: Level::Ng,
            line: Some(line_of(self.text, span.start)),
            msg,
            fix,
        });
    }

    fn unknown_key(&mut self, table: &str, k: &Key) {
        let name = if table.is_empty() {
            k.get_ref().to_string()
        } else {
            format!("[{table}] {}", k.get_ref())
        };
        self.ng(
            k.span(),
            format!("unknown key {name} (ignored)"),
            format!("change it to a key in the template of {BIN} help config, or remove it"),
        );
    }

    /// Reads the table `k` (`[name]`) key by key: `read` returns false for a key it does not know, which is told as an
    /// unknown key of `[name]`. A value that is not a table is NG ([`Reader::table`]).
    fn each(
        &mut self,
        name: &str,
        k: &Key,
        v: &Spanned<DeValue>,
        mut read: impl FnMut(&mut Self, &Key, &Spanned<DeValue>) -> bool,
    ) {
        if let Some(t) = self.table(k, v) {
            for (k, v) in t.iter() {
                if !read(self, k, v) {
                    self.unknown_key(name, k);
                }
            }
        }
    }

    fn table<'a, 'i>(&mut self, k: &Key, v: &'a Spanned<DeValue<'i>>) -> Option<&'a DeTable<'i>> {
        match v.get_ref() {
            DeValue::Table(t) => Some(t),
            other => {
                self.ng(
                    k.span(),
                    format!(
                        "{} is not a table ({}). Used the defaults for this section",
                        k.get_ref(),
                        other.type_str()
                    ),
                    format!("make it a [{}] section ({BIN} help config)", k.get_ref()),
                );
                None
            }
        }
    }

    /// An array of IDs. A wrong type sets the whole key to the default (None); an unknown ID drops only that one.
    fn ids(&mut self, k: &Key, v: &Spanned<DeValue>) -> Option<Vec<&'static str>> {
        let DeValue::Array(a) = v.get_ref() else {
            self.ng(
                k.span(),
                format!(
                    "[ask] {} is not an array of strings. Used the default",
                    k.get_ref()
                ),
                format!("write it as {} = [\"pr-create\"]", k.get_ref()),
            );
            return None;
        };
        let mut out = Vec::new();
        for e in a.iter() {
            match e.get_ref() {
                DeValue::String(s) => match ask_item(s) {
                    Some(item) => {
                        if !out.contains(&item.id) {
                            out.push(item.id);
                        }
                    }
                    None => self.ng(
                        e.span(),
                        format!("unknown ID {s} (ignored)"),
                        format!("pick an ID from {BIN} help ask-rules"),
                    ),
                },
                other => {
                    self.ng(
                        e.span(),
                        format!(
                            "[ask] {} has a value that is not a string ({}). Used the default",
                            k.get_ref(),
                            other.type_str()
                        ),
                        "write each ID as a string in \"…\"".into(),
                    );
                    return None;
                }
            }
        }
        Some(out)
    }

    /// A `[<table>.<name>]` table (on a mismatch, that name's section is skipped).
    fn sub_table<'a, 'i>(
        &mut self,
        table: &str,
        k: &Key,
        v: &'a Spanned<DeValue<'i>>,
    ) -> Option<&'a DeTable<'i>> {
        match v.get_ref() {
            DeValue::Table(t) => Some(t),
            other => {
                self.ng(
                    k.span(),
                    format!(
                        "[{table}] {} is not a table ({}). Ignored this section",
                        k.get_ref(),
                        other.type_str()
                    ),
                    format!(
                        "make it a [{table}.{}] section ({BIN} help config)",
                        k.get_ref()
                    ),
                );
                None
            }
        }
    }

    /// `verify_full = "<command>"` (a non-empty string; otherwise ignored with an NG line).
    fn verify_full(&mut self, project: &Key, k: &Key, v: &Spanned<DeValue>) -> Option<String> {
        if let DeValue::String(s) = v.get_ref()
            && !s.trim().is_empty()
        {
            return Some(s.to_string());
        }
        self.ng(
            v.span(),
            format!(
                "[projects.{}] {} is not a non-empty string. Ignored (the integration verify runs only the task VERIFYs)",
                project.get_ref(),
                k.get_ref()
            ),
            format!("write it as {} = \"mise run ci\"", k.get_ref()),
        );
        None
    }

    /// `contract_readers = [{ name, repo, file, pattern }, …]` (the same for `[[projects.<p>.contract_readers]]`). A wrong
    /// type empties the whole key; an error in one reader drops only that reader.
    fn readers(&mut self, project: &Key, k: &Key, v: &Spanned<DeValue>) -> Vec<ContractReader> {
        let at = format!("[projects.{}] contract_readers", project.get_ref());
        let DeValue::Array(a) = v.get_ref() else {
            self.ng(
                k.span(),
                format!("{at} is not an array of tables. Ignored"),
                format!("write it in the contract_readers form of {BIN} help config"),
            );
            return Vec::new();
        };
        let mut out: Vec<ContractReader> = Vec::new();
        for e in a.iter() {
            let DeValue::Table(t) = e.get_ref() else {
                self.ng(
                    e.span(),
                    format!(
                        "{at} has a value that is not a table ({}). Ignored that value",
                        e.get_ref().type_str()
                    ),
                    "write it as { name = \"…\", repo = \"…\", file = \"…\", pattern = \"…\" }"
                        .into(),
                );
                continue;
            };
            let mut f: [Option<String>; 4] = Default::default();
            let mut bad = false;
            for (ek, ev) in t.iter() {
                let i = match ek.get_ref().as_ref() {
                    "name" => 0,
                    "repo" => 1,
                    "file" => 2,
                    "pattern" => 3,
                    _ => {
                        self.unknown_key(
                            &format!("projects.{}.contract_readers", project.get_ref()),
                            ek,
                        );
                        continue;
                    }
                };
                match ev.get_ref() {
                    DeValue::String(s) if !s.trim().is_empty() => f[i] = Some(s.to_string()),
                    _ => {
                        self.ng(
                            ev.span(),
                            format!(
                                "{} in {at} is not a non-empty string. Ignored this reader",
                                ek.get_ref()
                            ),
                            format!("write it as {} = \"…\"", ek.get_ref()),
                        );
                        bad = true;
                    }
                }
            }
            if bad {
                continue;
            }
            let [name, repo, file, pattern] = f;
            let line = e.span();
            let (Some(repo), Some(file), Some(pattern)) = (repo, file, pattern) else {
                self.ng(
                    line,
                    format!("a reader in {at} lacks repo, file or pattern. Ignored this reader"),
                    "write repo (absolute or ~/), file (relative path in the repo) and pattern (the text around {v})".into(),
                );
                continue;
            };
            let why = if !(repo.starts_with('/') || repo.starts_with("~/")) {
                Some(format!(
                    "repo {repo} is not absolute and does not start with ~/"
                ))
            } else if file.starts_with('/') || file.split('/').any(|c| c == "..") {
                Some(format!("file {file} is not a relative path in the repo"))
            } else if !pattern.contains(READER_SLOT)
                || pattern
                    .split(READER_SLOT)
                    .next()
                    .is_none_or(|p| p.trim().is_empty())
            {
                Some(format!(
                    "pattern {pattern} has no {READER_SLOT}, or nothing before {READER_SLOT}"
                ))
            } else {
                None
            };
            if let Some(why) = why {
                self.ng(
                    line,
                    format!("{at}: {why}. Ignored this reader"),
                    format!("write it in the contract_readers form of {BIN} help config"),
                );
                continue;
            }
            let name = name.unwrap_or_else(|| {
                repo.trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or(&repo)
                    .to_string()
            });
            if out.iter().any(|r| r.name == name) {
                self.ng(
                    line,
                    format!("{at}: name {name} appears twice. Ignored the later reader"),
                    "give each reader a different name".into(),
                );
                continue;
            }
            out.push(ContractReader {
                name,
                repo,
                file,
                pattern,
            });
        }
        out
    }

    /// `[[delegate]]` (an array of tables). An error in one element drops only that element (the NG line says which key of
    /// which element).
    fn delegates(&mut self, k: &Key, v: &Spanned<DeValue>) -> Vec<Delegate> {
        let t = names::DELEGATE_TABLE;
        let DeValue::Array(a) = v.get_ref() else {
            self.ng(
                k.span(),
                format!("{t} is not an array of tables. Ignored"),
                format!("make it [[{t}]] sections ({BIN} help config)"),
            );
            return Vec::new();
        };
        let mut out: Vec<Delegate> = Vec::new();
        for (i, e) in a.iter().enumerate() {
            let n = i + 1;
            let DeValue::Table(tb) = e.get_ref() else {
                self.ng(
                    e.span(),
                    format!("item {n} of [[{t}]] is not a table. Ignored"),
                    format!("make it [[{t}]] sections"),
                );
                continue;
            };
            let name = tb
                .iter()
                .find_map(|(ek, ev)| match (ek.get_ref().as_ref(), ev.get_ref()) {
                    ("name", DeValue::String(s)) if !s.trim().is_empty() => Some(s.to_string()),
                    _ => None,
                });
            let at = match &name {
                Some(nm) => format!("[[{t}]] {nm} (item {n})"),
                None => format!("item {n} of [[{t}]]"),
            };
            let strs = |ev: &Spanned<DeValue>| -> Option<Vec<String>> {
                let DeValue::Array(a) = ev.get_ref() else {
                    return None;
                };
                a.iter()
                    .map(|x| match x.get_ref() {
                        DeValue::String(s) if !s.trim().is_empty() => Some(s.to_string()),
                        _ => None,
                    })
                    .collect()
            };
            let mut bad: Vec<(Range<usize>, String, String)> = Vec::new();
            let (mut approve, mut repos, mut jobs, mut until, mut why, mut core) =
                (None, None, None, None, None, Vec::new());
            for (ek, ev) in tb.iter() {
                let key: &str = ek.get_ref();
                let span = ev.span();
                match key {
                    "name" => {
                        if name.is_none() {
                            bad.push((
                                span,
                                "name is not a non-empty string".into(),
                                "write it as name = \"…\"".into(),
                            ));
                        }
                    }
                    "approve" => match strs(ev) {
                        Some(v) if !v.is_empty() => {
                            match v.iter().find(|x| !DELEGATE_APPROVALS.contains(&x.as_str())) {
                                Some(x) => bad.push((
                                    span,
                                    format!("{x} in approve cannot be delegated (one of {}; not discard)", DELEGATE_APPROVALS.join(", ")),
                                    "write it as approve = [\"merge\"]".into(),
                                )),
                                None => approve = Some(v),
                            }
                        }
                        _ => bad.push((
                            span,
                            "approve is not a non-empty array of strings".into(),
                            "write it as approve = [\"merge\"]".into(),
                        )),
                    },
                    "repos" => match strs(ev) {
                        Some(v) if !v.is_empty() => match v.iter().find(|x| !x.starts_with('/')) {
                            Some(x) => bad.push((
                                span,
                                format!("{x} in repos is not an absolute path"),
                                "write it as repos = [\"/absolute/path\"]".into(),
                            )),
                            None => repos = Some(v),
                        },
                        _ => bad.push((
                            span,
                            "repos is not a non-empty array of strings".into(),
                            "write it as repos = [\"/absolute/path\"]".into(),
                        )),
                    },
                    "jobs" => match strs(ev) {
                        Some(v) => match v.iter().find(|x| x.contains(['*', '?', '['])) {
                            Some(x) => bad.push((
                                span,
                                format!("{x} in jobs has glob characters (*?[)"),
                                "write the job name as it is".into(),
                            )),
                            None => jobs = Some(v),
                        },
                        None => bad.push((
                            span,
                            "jobs is not an array of strings".into(),
                            "write it as jobs = [\"<job name>\"]".into(),
                        )),
                    },
                    "until" => {
                        let raw = match ev.get_ref() {
                            DeValue::Datetime(d) if d.time.is_none() && d.offset.is_none() => {
                                Some(d.to_string())
                            }
                            DeValue::String(s) => Some(s.to_string()),
                            _ => None,
                        };
                        match raw.filter(|s| is_ymd(s)) {
                            Some(s) => until = Some(s),
                            None => bad.push((
                                span,
                                "until is not a date (YYYY-MM-DD)".into(),
                                "write it as until = 2026-12-31".into(),
                            )),
                        }
                    }
                    "core" => match strs(ev) {
                        Some(v) => match v.iter().find(|x| x.starts_with('/')) {
                            Some(x) => bad.push((
                                span,
                                format!("{x} in core is not a path relative to the repo"),
                                "write it as core = [\"src/approval.go\", \"internal/answer/**\"]"
                                    .into(),
                            )),
                            None => core = v,
                        },
                        None => bad.push((
                            span,
                            "core is not an array of strings".into(),
                            "write it as core = [\"src/approval.go\", \"internal/answer/**\"]"
                                .into(),
                        )),
                    },
                    "why" => match ev.get_ref() {
                        DeValue::String(s) if !s.trim().is_empty() => why = Some(s.to_string()),
                        _ => bad.push((
                            span,
                            "why is not a non-empty string".into(),
                            "write it as why = \"<reason for the delegation>\"".into(),
                        )),
                    },
                    _ => bad.push((
                        ek.span(),
                        format!("unknown key {key}"),
                        format!("use one of {}", DELEGATE_KEYS.join(", ")),
                    )),
                }
            }
            let missing: Vec<&str> = DELEGATE_KEYS
                .iter()
                .copied()
                .filter(|key| {
                    !["jobs", "core"].contains(key) && !tb.iter().any(|(ek, _)| ek.get_ref() == key)
                })
                .collect();
            if !missing.is_empty() {
                bad.push((
                    e.span(),
                    format!("missing required keys: {}", missing.join(", ")),
                    "write name, approve, repos, until and why".into(),
                ));
            }
            if let Some(nm) = &name
                && out.iter().any(|d| d.name == *nm)
            {
                bad.push((
                    e.span(),
                    format!("name {nm} appears twice"),
                    "give each item a different name".into(),
                ));
            }
            let (Some(name), Some(approve), Some(repos), Some(until), Some(why), true) =
                (name, approve, repos, until, why, bad.is_empty())
            else {
                for (span, msg, fix) in bad {
                    self.ng(span, format!("{at}: {msg}. Ignored this item"), fix);
                }
                continue;
            };
            out.push(Delegate {
                name,
                approve,
                repos,
                jobs,
                until,
                why,
                core,
            });
        }
        out
    }

    /// `[[guard]]` (an array of tables). An error in one element drops only that element (the NG line says which key of
    /// which element). Returns the readable rules and how many were dropped.
    fn guards(&mut self, k: &Key, v: &Spanned<DeValue>) -> (Vec<crate::guard::Rule>, usize) {
        let t = names::GUARD_TABLE;
        let DeValue::Array(a) = v.get_ref() else {
            self.ng(
                k.span(),
                format!("{t} is not an array of tables. Ignored"),
                format!("make it [[{t}]] sections ({BIN} help config)"),
            );
            return (Vec::new(), 1);
        };
        let mut out = Vec::new();
        let mut dropped = 0;
        for (i, e) in a.iter().enumerate() {
            let at = format!("item {} of [[{t}]]", i + 1);
            let DeValue::Table(tb) = e.get_ref() else {
                self.ng(
                    e.span(),
                    format!("{at} is not a table. Ignored"),
                    format!("make it [[{t}]] sections"),
                );
                dropped += 1;
                continue;
            };
            let strs = |ev: &Spanned<DeValue>| -> Option<Vec<String>> {
                let DeValue::Array(a) = ev.get_ref() else {
                    return None;
                };
                let v: Option<Vec<String>> = a
                    .iter()
                    .map(|x| match x.get_ref() {
                        DeValue::String(s) if !s.trim().is_empty() => Some(s.to_string()),
                        _ => None,
                    })
                    .collect();
                v.filter(|v| !v.is_empty())
            };
            let mut bad: Vec<(Range<usize>, String, String)> = Vec::new();
            let (mut category, mut tools, mut matches, mut why) = (None, None, None, None);
            for (ek, ev) in tb.iter() {
                let key: &str = ek.get_ref();
                let span = ev.span();
                match key {
                    "category" => match ev.get_ref() {
                        DeValue::String(s) if ASK_ITEMS.iter().any(|a| a.id == s.as_ref()) => {
                            category = Some(s.to_string())
                        }
                        _ => bad.push((
                            span,
                            "category is not the name of an always-ask category".into(),
                            format!(
                                "use one of {}",
                                ASK_ITEMS.iter().map(|a| a.id).collect::<Vec<_>>().join(", ")
                            ),
                        )),
                    },
                    "tools" => match strs(ev) {
                        Some(v) => tools = Some(v),
                        None => bad.push((
                            span,
                            "tools is not a non-empty array of strings".into(),
                            "write it as tools = [\"Bash\"] (a trailing * matches the prefix)".into(),
                        )),
                    },
                    "match" => match strs(ev) {
                        Some(v) => matches = Some(v),
                        None => bad.push((
                            span,
                            "match is not a non-empty array of strings".into(),
                            "write it as match = [\"*aws * ce *\"] (globs with * and ?, matched against the whole text)".into(),
                        )),
                    },
                    "why" => match ev.get_ref() {
                        DeValue::String(s) if !s.trim().is_empty() => why = Some(s.to_string()),
                        _ => bad.push((
                            span,
                            "why is not a non-empty string".into(),
                            "write it as why = \"<one-line reason>\"".into(),
                        )),
                    },
                    _ => bad.push((
                        ek.span(),
                        format!("unknown key {key}"),
                        format!("use one of {}", GUARD_KEYS.join(", ")),
                    )),
                }
            }
            let missing: Vec<&str> = GUARD_KEYS
                .iter()
                .copied()
                .filter(|key| *key != "why" && !tb.iter().any(|(ek, _)| ek.get_ref() == key))
                .collect();
            if !missing.is_empty() {
                bad.push((
                    e.span(),
                    format!("missing required keys: {}", missing.join(", ")),
                    "write category, tools and match".into(),
                ));
            }
            let (Some(category), Some(tools), Some(matches), true) =
                (category, tools, matches, bad.is_empty())
            else {
                for (span, msg, fix) in bad {
                    self.ng(span, format!("{at}: {msg}. Dropped this rule"), fix);
                }
                dropped += 1;
                continue;
            };
            out.push(crate::guard::Rule {
                category,
                tools,
                matches,
                why,
            });
        }
        (out, dropped)
    }

    /// `[[mcp_fallback]]` (an array of tables). An error in one element drops only that element.
    fn mcp_fallbacks(&mut self, k: &Key, v: &Spanned<DeValue>) -> Vec<McpFallback> {
        let t = names::MCP_FALLBACK_TABLE;
        let (ks, km) = (
            names::MCP_FALLBACK_KEY_SERVER,
            names::MCP_FALLBACK_KEY_MATCH,
        );
        let fix =
            format!("write {ks} = \"<server>\" and {km} = [\"<CLI> *\"] in a [[{t}]] section");
        let DeValue::Array(a) = v.get_ref() else {
            self.ng(
                k.span(),
                format!("{t} is not an array of tables. Ignored"),
                fix,
            );
            return Vec::new();
        };
        let mut out = Vec::new();
        for (i, e) in a.iter().enumerate() {
            let at = format!("item {} of [[{t}]]", i + 1);
            let DeValue::Table(tb) = e.get_ref() else {
                self.ng(
                    e.span(),
                    format!("{at} is not a table. Ignored"),
                    fix.clone(),
                );
                continue;
            };
            let (mut server, mut matches, mut bad) = (None, None, false);
            for (ek, ev) in tb.iter() {
                let key: &str = ek.get_ref();
                match (key, ev.get_ref()) {
                    (x, DeValue::String(s)) if x == ks && !s.trim().is_empty() => {
                        server = Some(s.to_string())
                    }
                    (x, DeValue::Array(a)) if x == km => {
                        let v: Option<Vec<String>> = a
                            .iter()
                            .map(|x| match x.get_ref() {
                                DeValue::String(s) if !s.trim().is_empty() => Some(s.to_string()),
                                _ => None,
                            })
                            .collect();
                        matches = v.filter(|v| !v.is_empty());
                        bad |= matches.is_none();
                    }
                    _ => bad = true,
                }
            }
            match (server, matches, bad) {
                (Some(server), Some(matches), false) => out.push(McpFallback { server, matches }),
                _ => self.ng(
                    e.span(),
                    format!("cannot read {at}. Dropped this item"),
                    fix.clone(),
                ),
            }
        }
        out
    }

    /// `[ui] addresses` (an array of `host:port`). An error in one value drops only that value.
    fn ui_addresses(&mut self, k: &Key, v: &Spanned<DeValue>) -> Vec<UiAddress> {
        let at = format!("[{}] {}", names::UI_TABLE, k.get_ref());
        let fix = format!("write it as {} = [\"127.0.0.1:8080\"]", k.get_ref());
        let DeValue::Array(a) = v.get_ref() else {
            self.ng(
                v.span(),
                format!("{at} is not an array of strings. Ignored"),
                fix,
            );
            return Vec::new();
        };
        let mut out = Vec::new();
        for e in a.iter() {
            let address = match e.get_ref() {
                DeValue::String(s) => UiAddress::parse(s),
                _ => None,
            };
            match address {
                Some(x) => out.push(x),
                None => self.ng(
                    e.span(),
                    format!("{at} has a value that is not \"host:port\". Ignored that value"),
                    fix.clone(),
                ),
            }
        }
        out
    }

    /// An array of command strings (`[limits] heavy_cmds` and the like). A wrong type sets the whole key to the default
    /// (None).
    fn cmds(&mut self, k: &Key, v: &Spanned<DeValue>) -> Option<Vec<String>> {
        let bad = |r: &mut Self, span| {
            r.ng(
                span,
                format!(
                    "[{}] {} is not an array of strings. Used the default",
                    r.sec,
                    k.get_ref()
                ),
                format!("write it as {} = [\"mise run ci\"]", k.get_ref()),
            );
            None
        };
        let DeValue::Array(a) = v.get_ref() else {
            return bad(self, v.span());
        };
        let mut out = Vec::new();
        for e in a.iter() {
            match e.get_ref() {
                DeValue::String(s) => out.push(s.to_string()),
                _ => return bad(self, e.span()),
            }
        }
        Some(out)
    }

    fn model(&mut self, k: &Key, v: &Spanned<DeValue>) -> Option<String> {
        if let DeValue::String(s) = v.get_ref()
            && !s.is_empty()
            && s.len() <= 32
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
        {
            return Some(s.to_string());
        }
        self.ng(
            v.span(),
            format!(
                "[models] {} is not a model name (up to 32 of lowercase letters, digits, - and .). Used the default",
                k.get_ref()
            ),
            format!("write it as {} = \"sonnet\"", k.get_ref()),
        );
        None
    }

    /// A string that is an absolute path or starts with `~/` (expanded when used).
    fn path(&mut self, sec: &str, k: &Key, v: &Spanned<DeValue>) -> Option<String> {
        if let DeValue::String(s) = v.get_ref()
            && (s.starts_with('/') || s.starts_with("~/"))
        {
            return Some(s.to_string());
        }
        self.ng(
            v.span(),
            format!(
                "[{sec}] {} is not a string that is absolute or starts with ~/. Used the default",
                k.get_ref()
            ),
            format!("write it as {} = \"~/src\"", k.get_ref()),
        );
        None
    }

    /// A string that is not blank (`[banto] next_steps_head`).
    fn nonblank(&mut self, sec: &str, k: &Key, v: &Spanned<DeValue>) -> Option<String> {
        if let DeValue::String(s) = v.get_ref()
            && !s.trim().is_empty()
        {
            return Some(s.to_string());
        }
        self.ng(
            v.span(),
            format!(
                "[{sec}] {} is not a string with text. Used the default (unset)",
                k.get_ref()
            ),
            format!("write it as {} = \"## Next steps\"", k.get_ref()),
        );
        None
    }

    /// The string of the top-level `hc_bin` (its form is checked when used; a relative one is refused then, with the fix).
    fn hc_bin(&mut self, k: &Key, v: &Spanned<DeValue>) -> Option<String> {
        if let DeValue::String(s) = v.get_ref()
            && !s.trim().is_empty()
        {
            return Some(s.to_string());
        }
        self.ng(
            v.span(),
            format!(
                "{} is not a non-empty string. Used the default",
                k.get_ref()
            ),
            format!("write it as {} = \"~/{}\"", k.get_ref(), names::HC_BIN_REL),
        );
        None
    }

    /// The start shell (the top-level `shell`): a string with an absolute path.
    fn shell_path(&mut self, k: &Key, v: &Spanned<DeValue>) -> Option<String> {
        if let DeValue::String(s) = v.get_ref()
            && s.starts_with('/')
        {
            return Some(s.to_string());
        }
        self.ng(
            v.span(),
            format!(
                "{} is not an absolute path string. Used the default",
                k.get_ref()
            ),
            format!("write it as {} = \"/bin/bash\"", k.get_ref()),
        );
        None
    }

    /// The banto's way of asking (`[ask] channel`, one of [`ASK_CHANNELS`]).
    fn ask_channel(&mut self, k: &Key, v: &Spanned<DeValue>) -> Option<String> {
        if let DeValue::String(s) = v.get_ref()
            && ASK_CHANNELS.contains(&s.as_ref())
        {
            return Some(s.to_string());
        }
        self.ng(
            v.span(),
            format!(
                "[ask] {} is not one of {}. Used the default ({ASK_CHANNEL_DEFAULT})",
                k.get_ref(),
                ASK_CHANNELS.join(", ")
            ),
            format!("write it as {} = \"{ASK_CHANNEL_DEFAULT}\"", k.get_ref()),
        );
        None
    }

    /// The agent kind (`[agent] kind`, one of [`agent::kind_words`]).
    fn agent_kind(&mut self, k: &Key, v: &Spanned<DeValue>) -> Option<AgentKind> {
        if let DeValue::String(s) = v.get_ref()
            && let Some(kind) = AgentKind::parse(s)
        {
            return Some(kind);
        }
        let def = agent::DEFAULT;
        self.ng(
            v.span(),
            format!(
                "[{}] {} is not one of {}. Used the default ({def})",
                names::AGENT_TABLE,
                k.get_ref(),
                agent::kind_words(", ")
            ),
            format!("write it as {} = \"{def}\"", k.get_ref()),
        );
        None
    }

    /// The lead surface (`[launch] surface`, one of [`SURFACES`]).
    fn surface(&mut self, k: &Key, v: &Spanned<DeValue>) -> Option<String> {
        if let DeValue::String(s) = v.get_ref()
            && SURFACES.contains(&s.as_ref())
        {
            return Some(s.to_string());
        }
        self.ng(
            v.span(),
            format!(
                "[{}] {} is not one of {}. Used the default ({LAUNCH_SURFACE_DEFAULT})",
                names::LAUNCH_TABLE,
                k.get_ref(),
                SURFACES.join(", ")
            ),
            format!("write it as {} = \"{LAUNCH_SURFACE_DEFAULT}\"", k.get_ref()),
        );
        None
    }

    /// A retired key (not read): only a warning; doctor does not stop with NG.
    fn retired_key(&mut self, k: &Key, msg: String) {
        self.issues.push(Issue {
            level: Level::Warn,
            line: Some(line_of(self.text, k.span().start)),
            msg,
            fix: "you can remove it".into(),
        });
    }

    /// A bool (`[limits] cargo_incremental`). A wrong type sets the whole key to the default (None).
    fn boolean(&mut self, k: &Key, v: &Spanned<DeValue>) -> Option<bool> {
        if let DeValue::Boolean(b) = v.get_ref() {
            return Some(*b);
        }
        self.ng(
            v.span(),
            format!(
                "[{}] {} is not true or false. Used the default",
                self.sec,
                k.get_ref()
            ),
            format!("write it as {} = false", k.get_ref()),
        );
        None
    }

    /// The string of `[output] user_lang` (its form is checked when read; not a string is NG and the default).
    fn user_lang(&mut self, k: &Key, v: &Spanned<DeValue>) -> Option<String> {
        if let DeValue::String(s) = v.get_ref() {
            if !is_lang_tag(s) {
                let (msg, fix) = lang_bad_text(s, LangFrom::Config);
                self.ng(v.span(), msg, fix);
            }
            return Some(s.to_string());
        }
        self.ng(
            v.span(),
            format!(
                "[{}] {} is not a string. Used the default ({USER_LANG_DEFAULT})",
                names::OUTPUT_TABLE,
                k.get_ref()
            ),
            format!("write it as {} = \"en\"", k.get_ref()),
        );
        None
    }

    /// A positive number (integer or decimal; `[limits] load_max` and the like). Otherwise the whole key is the default
    /// (None).
    fn positive(&mut self, k: &Key, v: &Spanned<DeValue>) -> Option<f64> {
        let x = match v.get_ref() {
            DeValue::Integer(i) => i64::from_str_radix(i.as_str(), i.radix())
                .ok()
                .map(|n| n as f64),
            DeValue::Float(f) => f.as_str().parse::<f64>().ok(),
            _ => None,
        };
        if let Some(x) = x.filter(|x| x.is_finite() && *x > 0.0) {
            return Some(x);
        }
        self.ng(
            v.span(),
            format!(
                "[{}] {} is not a positive number. Used the default",
                self.sec,
                k.get_ref()
            ),
            format!("write it as {} = <positive number>", k.get_ref()),
        );
        None
    }

    fn int(&mut self, k: &Key, v: &Spanned<DeValue>, min: u64) -> Option<u64> {
        if let DeValue::Integer(i) = v.get_ref()
            && let Ok(n) = u64::from_str_radix(i.as_str(), i.radix())
            && n >= min
            && n <= u32::MAX as u64
        {
            return Some(n);
        }
        self.ng(
            v.span(),
            format!(
                "[{}] {} is not an integer of {min} or more. Used the default",
                self.sec,
                k.get_ref()
            ),
            format!("write it as {} = <integer of {min} or more>", k.get_ref()),
        );
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(t: &str) -> Config {
        Config::parse(t, Some(PathBuf::from("/x/config.toml")))
    }

    fn ids(v: Vec<&AskItem>) -> Vec<&str> {
        v.into_iter().map(|a| a.id).collect()
    }

    #[test]
    fn empty_is_all_defaults() {
        let c = p("");
        assert!(c.issues.is_empty());
        assert_eq!(c.asks().len(), ASK_ITEMS.len());
        let e = Env::default();
        assert_eq!(c.wave_parallel(&e), WAVE_PARALLEL_DEFAULT);
        assert_eq!(c.worker_model(&e, None), WORKER_MODEL_DEFAULT);
    }

    #[test]
    fn template_is_clean_with_and_without_comments() {
        assert!(p(&crate::configview::template()).issues.is_empty());
        let uncommented: String = crate::configview::template()
            .lines()
            .map(|l| {
                l.strip_prefix("# ")
                    .filter(|r| {
                        !r.starts_with(TIE_HEAD)
                            && (r.contains(" = ")
                                || r.starts_with("[projects.")
                                || r.starts_with("[["))
                    })
                    .unwrap_or(l)
            })
            .collect::<Vec<_>>()
            .join("\n");
        let c = p(&uncommented);
        assert!(c.issues.is_empty(), "{:?}\n{uncommented}", c.issues);
        assert_eq!(ids(c.removed()), vec!["pr-create"]);
        let r = c.contract_readers("example");
        assert_eq!(r.len(), 1, "{uncommented}");
        assert_eq!(r[0].pattern, format!("const JSONVersion = {READER_SLOT}"));
        assert!(c.contract_readers("other").is_empty());
        assert_eq!(c.delegates().len(), 1, "{uncommented}");
    }

    #[test]
    fn contract_readers_bad_entries_are_dropped_one_by_one() {
        let c = p(concat!(
            "[projects.a]\n",
            "contract_readers = [\n",
            "  { repo = \"/r/screen\", file = \"v.go\", pattern = \"V = {v}\" },\n",
            "  { name = \"rel\", repo = \"r\", file = \"v.go\", pattern = \"V = {v}\" },\n",
            "  { name = \"up\", repo = \"/r\", file = \"../v.go\", pattern = \"V = {v}\" },\n",
            "  { name = \"slot\", repo = \"/r\", file = \"v.go\", pattern = \"V = 1\" },\n",
            "  { name = \"miss\", repo = \"/r\", pattern = \"V = {v}\" },\n",
            "  { name = \"home\", repo = \"~/src/x\", file = \"v.go\", pattern = \"V = {v}\", typo = 1 },\n",
            "]\n",
            "[[projects.b.contract_readers]]\n",
            "repo = \"/r/b\"\nfile = \"x\"\npattern = \"x={v};\"\n",
        ));
        let names: Vec<&str> = c
            .contract_readers("a")
            .iter()
            .map(|r| r.name.as_str())
            .collect();
        assert_eq!(names, vec!["screen", "home"]);
        assert_eq!(c.issues.len(), 5, "{:?}", c.issues);
        assert_eq!(c.contract_readers("b").len(), 1);
        let e = Env::from_pairs([("HOME", "/h")]);
        assert_eq!(
            c.contract_readers("a")[1].repo_path(&e),
            Some(PathBuf::from("/h/src/x"))
        );
    }

    #[test]
    fn unknown_id_is_ng_with_line_and_others_apply() {
        let c = p("schema = 1\n[ask]\nremove = [\"pr-craete\", \"billing\"]\n");
        assert_eq!(ids(c.removed()), vec!["billing"]);
        assert_eq!(c.issues.len(), 1);
        assert_eq!(c.issues[0].level, Level::Ng);
        assert_eq!(c.issues[0].line, Some(3));
        assert!(
            c.issue_line(&c.issues[0])
                .starts_with("config.toml:3: unknown ID pr-craete")
        );
    }

    #[test]
    fn ui_address_that_is_not_host_port_is_ng_and_others_apply() {
        let c = p(concat!(
            "[ui]\naddresses = [\n\"Host.example:8443\",\n\"http://a.example:80\",\n\"a.example\",\n",
            "\"a.example:0\",\n\":80\",\n\"::1:80\",\n80,\n\"[::1]:8080\"]\n"
        ));
        let address = |host: &str, port| UiAddress {
            host: host.into(),
            port,
        };
        assert_eq!(
            c.ui_addresses(),
            [address("host.example", 8443), address("[::1]", 8080)]
        );
        let lines: Vec<_> = c.issues.iter().map(|i| i.line.unwrap()).collect();
        assert_eq!(lines, vec![4, 5, 6, 7, 8, 9]);
        assert!(c.issues.iter().all(|i| i.level == Level::Ng));
        // not an array
        let c = p("[ui]\naddresses = \"a.example:80\"\n");
        assert_eq!((c.ui_addresses().len(), c.issues.len()), (0, 1));
    }

    #[test]
    fn add_wins_over_remove() {
        let c = p("[ask]\nremove = [\"billing\"]\nadd = [\"billing\"]\n");
        assert!(c.asks_id("billing"));
        assert_eq!(c.issues[0].level, Level::Ng);
    }

    #[test]
    fn broken_remove_type_keeps_add_and_asks() {
        let c = p("[ask]\nremove = \"pr-create\"\n[limits]\nwave_parallel = 3\n");
        assert_eq!(c.asks().len(), ASK_ITEMS.len());
        assert_eq!(c.wave_parallel(&Env::default()), 3);
    }

    #[test]
    fn env_beats_file_beats_default() {
        let c = p("[limits]\nmax_leads = 2\nmin_free_mb = 50\nverify_slots = 3\n");
        let e = Env::from_pairs([(names::env_var("MAX_LEADS"), "7")]);
        assert_eq!(c.max_leads(&e), 7);
        assert_eq!(c.verify_slots(&Env::default()), 3);
        let e2 = Env::from_pairs([(names::env_var(names::VERIFY_SLOTS), "2")]);
        assert_eq!(c.verify_slots(&e2), 2);
        assert_eq!(
            Config::defaults().verify_slots(&Env::default()),
            VERIFY_SLOTS_DEFAULT
        );
        // 0 means no limit (a value that may be written)
        let z = p("[limits]\nverify_slots = 0\n");
        assert!(z.issues.is_empty(), "{:?}", z.issues);
        assert_eq!(z.verify_slots(&Env::default()), 0);
        assert_eq!(c.max_leads(&Env::default()), 2);
        assert_eq!(c.min_free_mb(&Env::default()), 50);
        assert_eq!(
            c.worktree_min_free_mb(&Env::default()),
            WORKTREE_MIN_FREE_MB_DEFAULT
        );
        let e = Env::from_pairs([(names::env_var("WORKER_MODEL"), "haiku")]);
        assert_eq!(c.worker_model(&e, None), "haiku");
        assert_eq!(c.worker_model(&e, Some("opus")), "opus");
        {
            let e = Env::default();
            let d: Vec<String> = HEAVY_CMDS_DEFAULT.iter().map(|s| s.to_string()).collect();
            assert_eq!(Config::defaults().heavy_cmds(&e), d);
            let c = p("[limits]\nheavy_cmds = [\"make check\", \" \"]\n");
            assert!(c.issues.is_empty(), "{:?}", c.issues);
            assert_eq!(c.heavy_cmds(&e), vec!["make check"]);
            let e2 = Env::from_pairs([(names::env_var(names::HEAVY_CMDS), "a b, c")]);
            assert_eq!(c.heavy_cmds(&e2), vec!["a b", "c"]);
            let e3 = Env::from_pairs([(names::env_var(names::HEAVY_CMDS), "")]);
            assert_eq!(c.heavy_cmds(&e3), vec!["make check"]);
            assert!(p("[limits]\nheavy_cmds = []\n").heavy_cmds(&e).is_empty());
            let bad = p("[limits]\nheavy_cmds = \"mise run ci\"\n");
            assert_eq!(bad.issues.len(), 1);
            assert_eq!(bad.heavy_cmds(&e), d);
        }
    }

    #[test]
    fn load_gate_is_off_unless_set() {
        let e = Env::default();
        // without a setting there is no load gate and no watcher margin, even when a margin is written
        assert_eq!(Config::defaults().load_max(&e), None);
        let c = p("[limits]\nwake_load_margin = 0.5\n");
        assert_eq!(c.wake_load_margin(&e), None);
        // config.toml sets the gate, and the margin comes from it
        let c = p("[limits]\nload_max = 20\n");
        assert!(c.issues.is_empty(), "{:?}", c.issues);
        assert_eq!(c.load_max(&e), Some(20.0));
        assert_eq!(c.wake_load_margin(&e), Some((2.0, Origin::Derived)));
        // the environment variable beats config.toml; the margin can be set too
        let c = p("[limits]\nload_max = 20\nwake_load_margin = 0.5\n");
        let e2 = Env::from_pairs([(names::env_var(names::LOAD_MAX), "12.5")]);
        assert_eq!(c.load_max(&e2), Some(12.5));
        assert_eq!(c.wake_load_margin(&e2), Some((0.5, Origin::Set)));
        // a value that is not a positive number leaves the gate off
        let bad = p("[limits]\nload_max = 0\n");
        assert_eq!(bad.issues.len(), 1);
        assert_eq!(bad.load_max(&e), None);
    }

    #[test]
    fn bad_values_fall_back_per_key() {
        let c = p(
            "schema = 2\n[limits]\nwave_parallel = 0\nmax_leads = 3\n[models]\nworker = \"Big Model\"\nreviewer = \"opus\"\n",
        );
        let e = Env::default();
        assert_eq!(c.wave_parallel(&e), WAVE_PARALLEL_DEFAULT);
        assert_eq!(c.max_leads(&e), 3);
        assert_eq!(c.worker_model(&e, None), WORKER_MODEL_DEFAULT);
        assert_eq!(c.reviewer_model(&e, None), "opus");
        let lines: Vec<_> = c.issues.iter().map(|i| i.line.unwrap()).collect();
        assert_eq!(lines, vec![1, 3, 6]);
    }

    #[test]
    fn whole_toml_broken_is_broken_source_with_line() {
        let c = p("schema = 1\n[ask\n");
        assert_eq!(c.asks().len(), ASK_ITEMS.len());
        let Source::Broken { msg, .. } = &c.source else {
            unreachable!()
        };
        assert!(msg.contains("line 2"), "{msg}");
        assert_eq!(c.require_sound("start").unwrap_err().code, Code::Guard);
    }

    #[test]
    fn removing_warned_ids_is_a_warning_not_ng() {
        let c = p("[ask]\nremove = [\"main-merge\", \"pr-create\"]\n");
        assert_eq!(c.issues.len(), 1);
        assert_eq!(c.issues[0].level, Level::Warn);
        assert!(!c.asks_id("main-merge"));
    }
}
