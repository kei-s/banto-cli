//! The ledger (SQLite, WAL), the only source of truth.
//!
//! - Every write is `BEGIN IMMEDIATE` ([`Ledger::write`])
//! - A read transaction closes after each query ([`Ledger::read`]; never left open)
//! - After the commit of a write that changes state, status.txt is written and a backup is taken, at most once every 10
//!   minutes
//! - Before a write and before a new ledger is made, the free space is checked ([`crate::space`]; below the threshold,
//!   exit 11)

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::error::{Fail, Res};
use crate::names;
use crate::space;
use crate::timefmt;

pub const SCHEMA_MAJOR: u32 = 1;
pub const SCHEMA_MINOR: u32 = 13;

/// How long to wait for the write lock (busy_timeout of [`Ledger::open`]).
pub const BUSY_TIMEOUT: Duration = Duration::from_millis(10_000);
/// How long a write that does not wait ([`Ledger::try_write`]) waits for the lock: the lost write inside `bnt status`.
pub const TRY_WRITE_WAIT: Duration = Duration::from_millis(100);
/// The backup interval (after a state change, no backup more often than this).
pub const BACKUP_INTERVAL_MS: i64 = 10 * 60 * 1000;
/// The longest sleep between two tries of a short lock wait ([`Ledger::wait_until`]).
pub const SHORT_WAIT_STEP: Duration = Duration::from_millis(5);
/// How many recent backups are kept (at most one every 10 minutes, so 2 hours).
pub const BACKUP_KEEP_RECENT: usize = 12;
/// How many days keep one backup each.
pub const BACKUP_KEEP_DAYS: usize = 7;
/// The meta key that holds the file name of the backup taken before a step that rewrites values ([`MinorStep::backup`];
/// bnt-rollback reads it).
pub const META_PRE_MIGRATE_BACKUP: &str = "pre_migrate_backup";

pub fn schema_version() -> String {
    format!("{SCHEMA_MAJOR}.{SCHEMA_MINOR}")
}

/// The table of the permission prompts and its index, for [`SCHEMA`] and the step 1.13.
macro_rules! perms_sql {
    () => {
        "CREATE TABLE perms(id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, expires_at INTEGER NOT NULL,
  job TEXT NOT NULL, role TEXT NOT NULL, term TEXT NOT NULL, cwd TEXT NOT NULL, session_id TEXT NOT NULL, agent_id TEXT,
  agent_pid INTEGER, hook_pid INTEGER NOT NULL, hook_started INTEGER NOT NULL,
  tool TEXT NOT NULL, summary TEXT NOT NULL, hash TEXT NOT NULL, bytes INTEGER NOT NULL, rule_key TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('open','allowed','denied','closed')),
  scope TEXT, rule_id INTEGER, answered_at INTEGER, answered_from TEXT, delivered_at INTEGER, ran_at INTEGER,
  closed_at INTEGER, closed_why TEXT, deadline_at INTEGER, told_at INTEGER);
CREATE INDEX perms_unsettled ON perms(id) WHERE delivered_at IS NULL AND closed_at IS NULL;
"
    };
}

/// The form of a new ledger. Three parts of it are neither written nor read by bnt now: the table ops (the steps of an
/// earlier finish), the table judges (the judges of the retired autopilot) and the column terms.resident. They stay,
/// because dropping a table or a column changes the form of every ledger (a migration with a backup), and the JSON of
/// show and status keeps the keys that came from them with fixed values (`ops: []`, `ops_pending: 0`,
/// `resident: false`) until its next version bump. New code does not write or read them.
const SCHEMA: &str = concat!(
    r#"
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE jobs(
  name TEXT PRIMARY KEY, short TEXT NOT NULL, theme TEXT NOT NULL, project TEXT NOT NULL,
  kind TEXT NOT NULL CHECK(kind IN ('repo','machine','scratch','external')),
  repo TEXT, branch TEXT, base TEXT, model TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('starting','active','awaiting_final','waiting','closing','held','done')),
  note TEXT NOT NULL DEFAULT '', epoch INTEGER NOT NULL DEFAULT 0, wait_ok INTEGER NOT NULL DEFAULT 0,
  result TEXT, pr_url TEXT, pr_head TEXT, created_at INTEGER NOT NULL, closed_at INTEGER, surface TEXT);
CREATE UNIQUE INDEX jobs_live_short ON jobs(short) WHERE state NOT IN ('done');
CREATE TABLE events(
  seq INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, job TEXT, actor TEXT NOT NULL,
  ev TEXT NOT NULL, data TEXT NOT NULL DEFAULT '{}');
CREATE TABLE messages(
  id INTEGER PRIMARY KEY AUTOINCREMENT, job TEXT NOT NULL REFERENCES jobs(name),
  kind TEXT NOT NULL CHECK(kind IN ('question','info','final','answer','request','stop','report','rework')),
  sender TEXT NOT NULL, recipient TEXT NOT NULL,
  ref INTEGER REFERENCES messages(id), body TEXT NOT NULL, decisions TEXT,
  approve TEXT,
  wait_ok INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, read_at INTEGER, done_at INTEGER,
  superseded INTEGER NOT NULL DEFAULT 0);
CREATE INDEX messages_unread ON messages(recipient, job) WHERE read_at IS NULL;
CREATE TABLE deliveries(message INTEGER NOT NULL REFERENCES messages(id), at INTEGER NOT NULL, peer_status TEXT, result TEXT NOT NULL);
CREATE TABLE tasks(job TEXT NOT NULL, task TEXT NOT NULL, wave INTEGER, verify TEXT NOT NULL, setup TEXT, review INTEGER NOT NULL,
  allow TEXT, worker TEXT, wt TEXT, branch TEXT, report_sha TEXT, verify_rc INTEGER, verify_head TEXT,
  rework INTEGER NOT NULL DEFAULT 0, merged_at INTEGER, removed_at INTEGER, PRIMARY KEY(job, task));
CREATE TABLE terms(name TEXT PRIMARY KEY, job TEXT, role TEXT NOT NULL, bind TEXT, session_id TEXT,
  status TEXT, status_at INTEGER, resident INTEGER NOT NULL DEFAULT 0);
CREATE UNIQUE INDEX terms_bind ON terms(bind) WHERE bind IS NOT NULL;
CREATE TABLE term_sessions(term TEXT NOT NULL, session_id TEXT NOT NULL, role TEXT NOT NULL, job TEXT, at INTEGER NOT NULL,
  PRIMARY KEY(term, session_id));
CREATE TABLE declares(job TEXT PRIMARY KEY, repo TEXT, paths TEXT NOT NULL, shared TEXT NOT NULL, base_branch TEXT,
  exclusive INTEGER NOT NULL DEFAULT 0);
CREATE TABLE ops(job TEXT NOT NULL, key TEXT NOT NULL, state TEXT NOT NULL, detail TEXT, at INTEGER, PRIMARY KEY(job, key));
CREATE TABLE queue(id INTEGER PRIMARY KEY, at INTEGER, args TEXT NOT NULL, body TEXT NOT NULL, reason TEXT, started TEXT);
CREATE TABLE pause(id INTEGER PRIMARY KEY CHECK(id = 1), since INTEGER NOT NULL, reason TEXT, actor TEXT NOT NULL);
CREATE TABLE convs(session_id TEXT PRIMARY KEY, term TEXT NOT NULL, job TEXT, role TEXT NOT NULL,
  surface TEXT NOT NULL CHECK(surface IN ('sdk','term')), epoch INTEGER NOT NULL, cwd TEXT NOT NULL, owner_pid INTEGER,
  sock TEXT, state TEXT, state_at INTEGER, pending INTEGER NOT NULL DEFAULT 0, cc_version TEXT);
CREATE TABLE steps(id INTEGER PRIMARY KEY, job TEXT NOT NULL, task TEXT NOT NULL, kind TEXT NOT NULL, key TEXT NOT NULL UNIQUE,
  state TEXT NOT NULL, owner_pid INTEGER, attempt INTEGER NOT NULL DEFAULT 0, started_at INTEGER, ended_at INTEGER,
  exit INTEGER, out_path TEXT);
CREATE TABLE judges(id INTEGER PRIMARY KEY, job TEXT NOT NULL, task TEXT, kind TEXT NOT NULL, attempt INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL, term TEXT, opened_at INTEGER, closed_at INTEGER, out_path TEXT);
CREATE TABLE backlog(id INTEGER PRIMARY KEY, at INTEGER NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('cand','check')),
  state TEXT NOT NULL CHECK(state IN ('new','kept','closed','dropped')), title TEXT NOT NULL, reason TEXT, body TEXT,
  source_job TEXT, when_job TEXT, closes_q INTEGER, closed_at INTEGER, closed_by TEXT, note TEXT);
CREATE TABLE asks(id INTEGER PRIMARY KEY, at INTEGER NOT NULL, job TEXT, ref INTEGER, asker TEXT NOT NULL, session TEXT,
  questions TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('open','answered','withdrawn')),
  answers TEXT, answered_at INTEGER, answered_by TEXT, withdrawn_why TEXT,
  woke_at INTEGER, woke_session TEXT, seen_at INTEGER, wakes INTEGER NOT NULL DEFAULT 0, conv TEXT);
CREATE INDEX events_job_ev ON events(job, ev);
CREATE INDEX messages_job_kind ON messages(job, kind);
"#,
    perms_sql!()
);

/// The minor steps within the same major, one per version; an old ledger runs them in order to reach the current form.
/// A change that only adds puts a new step at the end. `done` says whether the step is already done (the column or
/// table exists); `sql` runs when it is not. [`SCHEMA`] has the same form too.
struct MinorStep {
    /// the minor this step reaches
    to: u32,
    done: fn(&Connection) -> rusqlite::Result<bool>,
    sql: &'static str,
    /// whether the step rewrites existing values. Such a step takes one backup that is not pruned right before it runs (it
    /// does not run without it) and puts its file name in the meta [`META_PRE_MIGRATE_BACKUP`]
    backup: bool,
}

/// The Japanese values of jobs.result that 1.9 moved to English (the values before the migration; new writes use
/// `lifecycle::Outcome::word`).
macro_rules! result_ja_words {
    () => {
        "('成功','失敗','中止')"
    };
}

const MINOR_STEPS: &[MinorStep] = &[
    // 1.1: the exclusive mark of declarations (existing declarations are not exclusive)
    MinorStep {
        to: 1,
        done: |c| has_column(c, "declares", "exclusive"),
        sql: "ALTER TABLE declares ADD COLUMN exclusive INTEGER NOT NULL DEFAULT 0",
        backup: false,
    },
    // 1.2: pausing new starts (one row means paused)
    MinorStep {
        to: 2,
        done: |c| has_table(c, "pause"),
        sql: "CREATE TABLE pause(id INTEGER PRIMARY KEY CHECK(id = 1), since INTEGER NOT NULL, reason TEXT, actor TEXT NOT NULL)",
        backup: false,
    },
    // 1.3: who owns a conversation (a terminal or an Agent SDK host, the generation, the socket, the state)
    MinorStep {
        to: 3,
        done: |c| has_table(c, "convs"),
        sql: "CREATE TABLE convs(session_id TEXT PRIMARY KEY, term TEXT NOT NULL, job TEXT, role TEXT NOT NULL,
  surface TEXT NOT NULL CHECK(surface IN ('sdk','term')), epoch INTEGER NOT NULL, cwd TEXT NOT NULL, owner_pid INTEGER,
  sock TEXT, state TEXT, state_at INTEGER, pending INTEGER NOT NULL DEFAULT 0, cc_version TEXT)",
        backup: false,
    },
    // 1.4: the steps of the retired autopilot (steps, taken uniquely by key) and its judges (judges), both in one step
    MinorStep {
        to: 4,
        done: |c| Ok(has_table(c, "steps")? && has_table(c, "judges")?),
        sql: "CREATE TABLE IF NOT EXISTS steps(id INTEGER PRIMARY KEY, job TEXT NOT NULL, task TEXT NOT NULL, kind TEXT NOT NULL, key TEXT NOT NULL UNIQUE,
  state TEXT NOT NULL, owner_pid INTEGER, attempt INTEGER NOT NULL DEFAULT 0, started_at INTEGER, ended_at INTEGER,
  exit INTEGER, out_path TEXT);
CREATE TABLE IF NOT EXISTS judges(id INTEGER PRIMARY KEY, job TEXT NOT NULL, task TEXT, kind TEXT NOT NULL, attempt INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL, term TEXT, opened_at INTEGER, closed_at INTEGER, out_path TEXT);",
        backup: false,
    },
    // 1.5: the banto's backlog table (candidates and checks)
    MinorStep {
        to: 5,
        done: |c| has_table(c, "backlog"),
        sql: "CREATE TABLE backlog(id INTEGER PRIMARY KEY, at INTEGER NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('cand','check')),
  state TEXT NOT NULL CHECK(state IN ('new','kept','closed','dropped')), title TEXT NOT NULL, reason TEXT, body TEXT,
  source_job TEXT, when_job TEXT, closes_q INTEGER, closed_at INTEGER, closed_by TEXT, note TEXT)",
        backup: false,
    },
    // 1.6: where the job's lead started (`start --surface sdk|term`; NULL reads as term)
    MinorStep {
        to: 6,
        done: |c| has_column(c, "jobs", "surface"),
        sql: "ALTER TABLE jobs ADD COLUMN surface TEXT",
        backup: false,
    },
    // 1.7: the asks the banto puts in the ledger (only an SDK banto; ui answers them)
    MinorStep {
        to: 7,
        done: |c| has_table(c, names::ASK_TABLE),
        sql: "CREATE TABLE asks(id INTEGER PRIMARY KEY, at INTEGER NOT NULL, job TEXT, ref INTEGER, asker TEXT NOT NULL, session TEXT,
  questions TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('open','answered','withdrawn')),
  answers TEXT, answered_at INTEGER, answered_by TEXT, withdrawn_why TEXT,
  woke_at INTEGER, woke_session TEXT, seen_at INTEGER)",
        backup: false,
    },
    // 1.8: indexes of events and messages per job (status does not read every row for each job)
    MinorStep {
        to: 8,
        done: |c| Ok(has_index(c, "events_job_ev")? && has_index(c, "messages_job_kind")?),
        sql: "CREATE INDEX IF NOT EXISTS events_job_ev ON events(job, ev);
CREATE INDEX IF NOT EXISTS messages_job_kind ON messages(job, kind);",
        backup: false,
    },
    // 1.9: the job result jobs.result from Japanese values to English ones (成功→success, 失敗→failure, 中止→abort). An
    // older bnt reads the English values too (Outcome::parse takes both); if an older bnt adds Japanese values again, this
    // step runs once more on the next open
    MinorStep {
        to: 9,
        done: |c| {
            Ok(c.query_row(
                concat!("SELECT count(*) FROM jobs WHERE result IN ", result_ja_words!()),
                [],
                |r| r.get::<_, i64>(0),
            )? == 0)
        },
        sql: concat!(
            "UPDATE jobs SET result = CASE result
  WHEN '成功' THEN 'success' WHEN '失敗' THEN 'failure' WHEN '中止' THEN 'abort' ELSE result END
WHERE result IN ",
            result_ja_words!()
        ),
        backup: true,
    },
    // 1.10: every session a terminal has had (terms.session_id keeps only the current one); the current sessions are
    // copied in, with the terminal's last status time as the time first seen. An older bnt sets terms.session_id without
    // a row here; then this step runs once more on the next open and copies the current session in. A banto session that
    // an older bnt overwrote is copied in from the events that hold it: the user-prompt and ask-answer events are written
    // only in the banto's session (apprledger) with its session_id, and the banto's terminal at that point is the term
    // of the last banto-register before it (only register_banto names the banto's terminal). The time first seen is
    // the first such event. The event and op names are the values 1.9 wrote, kept here as they are
    MinorStep {
        to: 10,
        done: |c| {
            Ok(has_table(c, "term_sessions")?
                && c.query_row(
                    "SELECT count(*) FROM terms t WHERE t.session_id IS NOT NULL AND NOT EXISTS
  (SELECT 1 FROM term_sessions s WHERE s.term = t.name AND s.session_id = t.session_id)",
                    [],
                    |r| r.get::<_, i64>(0),
                )? == 0)
        },
        sql: "CREATE TABLE IF NOT EXISTS term_sessions(term TEXT NOT NULL, session_id TEXT NOT NULL, role TEXT NOT NULL, job TEXT, at INTEGER NOT NULL,
  PRIMARY KEY(term, session_id));
INSERT OR IGNORE INTO term_sessions(term, session_id, role, job, at)
  SELECT name, session_id, role, job, coalesce(status_at, 0) FROM terms WHERE session_id IS NOT NULL;
INSERT OR IGNORE INTO term_sessions(term, session_id, role, job, at)
  SELECT term, sid, 'banto', NULL, at FROM (
    SELECT sid, at,
      (SELECT json_extract(r.data, '$.term') FROM events r WHERE r.actor = 'banto' AND r.ev = 'term'
         AND json_valid(r.data) AND json_extract(r.data, '$.op') = 'banto-register' AND r.seq < first
       ORDER BY r.seq DESC LIMIT 1) AS term
    FROM (SELECT json_extract(data, '$.session') AS sid, min(seq) AS first, min(at) AS at FROM events
          WHERE job IS NULL AND ev IN ('user-prompt', 'ask-answer') AND json_valid(data)
            AND json_extract(data, '$.session') IS NOT NULL
          GROUP BY sid))
  WHERE term IS NOT NULL;",
        backup: false,
    },
    // 1.11: how many conversations an answered ask has woken (`ask::to_wake` stops at `limits::ASK_WAKES_MAX`); an ask
    // already woken before counts from 0
    MinorStep {
        to: 11,
        done: |c| has_column(c, names::ASK_TABLE, "wakes"),
        sql: "ALTER TABLE asks ADD COLUMN wakes INTEGER NOT NULL DEFAULT 0",
        backup: false,
    },
    // 1.12: the conversation bubble an ask came from (`bnt ask --conv`; the JSON of `ask::ConvMark`); an older ask has none
    MinorStep {
        to: 12,
        done: |c| has_column(c, names::ASK_TABLE, "conv"),
        sql: "ALTER TABLE asks ADD COLUMN conv TEXT",
        backup: false,
    },
    // 1.13: the permission prompts of the agents (src/perm.rs)
    MinorStep {
        to: 13,
        done: |c| has_table(c, names::PERM_TABLE),
        sql: perms_sql!(),
        backup: false,
    },
];

fn has_column(c: &Connection, table: &str, col: &str) -> rusqlite::Result<bool> {
    Ok(c.query_row(
        "SELECT count(*) FROM pragma_table_info(?1) WHERE name=?2",
        params![table, col],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

/// The steps not done yet, in version order.
fn pending_steps(c: &Connection) -> Res<Vec<&'static MinorStep>> {
    let mut out = Vec::new();
    for st in MINOR_STEPS {
        debug_assert!(st.to <= SCHEMA_MINOR);
        if !(st.done)(c)? {
            out.push(st);
        }
    }
    Ok(out)
}

fn has_table(c: &Connection, table: &str) -> rusqlite::Result<bool> {
    Ok(c.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
        params![table],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

fn has_index(c: &Connection, index: &str) -> rusqlite::Result<bool> {
    Ok(c.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='index' AND name=?1",
        params![index],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

/// The table names (doctor and tests use them).
pub const TABLES: &[&str] = &[
    "meta",
    "jobs",
    "events",
    "messages",
    "deliveries",
    "tasks",
    "terms",
    "term_sessions",
    "declares",
    "ops",
    "queue",
    "pause",
    "convs",
    "steps",
    "judges",
    "backlog",
    names::ASK_TABLE,
    names::PERM_TABLE,
];

pub struct Ledger {
    pub conn: Connection,
    pub root: PathBuf,
    /// whether the free space is checked before a write ([`Ledger::open`] checks; [`Ledger::open_existing`] for hooks does
    /// not)
    pub space_guard: bool,
}

/// The backup time for tests (`BANTO_DEV_BACKUP_NOW_MS` works only with `BANTO_DEV=1`), so that integration tests can
/// move the clock to check the backup interval and the per-day keeping. The times of messages and events do not change.
pub fn backup_now() -> i64 {
    let dev = std::env::var(names::env_var(names::DEV)).is_ok_and(|v| v == "1");
    if dev
        && let Some(ms) = std::env::var(names::env_var("DEV_BACKUP_NOW_MS"))
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
    {
        return ms;
    }
    timefmt::now_ms()
}

/// Reads `major.minor`.
pub fn parse_version(v: &str) -> Option<(u32, u32)> {
    let (a, b) = v.trim().split_once('.')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn new_major_fail(v: &str) -> Fail {
    Fail::context(
        format!(
            "ledger schema {v} is newer than this {} ({})",
            names::BIN,
            schema_version()
        ),
        format!(
            "use a newer {} (check the version with {} version)",
            names::BIN,
            names::BIN
        ),
    )
}

impl Ledger {
    pub fn db_path(root: &Path) -> PathBuf {
        root.join(names::DB_FILE)
    }

    /// Opens the ledger only when it exists (for hooks; no ledger is made at a root without one). The free space is not
    /// checked: hook writes (wake counts, delivery records, incidents) are small, and stopping them would leave the banto
    /// unwoken. A really full disk still fails with SQLITE_FULL.
    pub fn open_existing(root: &Path) -> Res<Option<Ledger>> {
        if !Self::db_path(root).is_file() {
            return Ok(None);
        }
        let mut l = Self::open(root)?;
        l.space_guard = false;
        Ok(Some(l))
    }

    /// Opens the ledger (makes it when missing). A ledger with a newer major is not opened (exit 3). Making it checks the
    /// free space first (below the threshold, exit 11 and nothing is made).
    pub fn open(root: &Path) -> Res<Ledger> {
        if !Self::db_path(root).is_file() {
            space::check(root)?;
        }
        fs::create_dir_all(root)?;
        let conn = Connection::open(Self::db_path(root))?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;

        // WAL persists (it stays in the file header); switch only when it is not WAL yet (right after it was made)
        let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            let mut tries = 0;
            loop {
                match conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get::<_, String>(0)) {
                    Ok(_) => break,
                    Err(e) if tries < 100 && is_busy(&e) => {
                        tries += 1;
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }

        let mut l = Ledger {
            conn,
            root: root.to_path_buf(),
            space_guard: true,
        };
        l.ensure_schema()?;
        Ok(l)
    }

    fn ensure_schema(&mut self) -> Res<()> {
        let existing = self.read_schema_version()?;
        match existing {
            Some(v) => {
                check_version(&v)?;
                self.migrate_minor()
            }
            None => {
                let tx = self
                    .conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)?;
                // count again after taking the lock (another process may have made it at the same time)
                let has_meta: bool = tx.query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='meta'",
                    [],
                    |r| r.get::<_, i64>(0),
                )? > 0;
                if !has_meta {
                    tx.execute_batch(SCHEMA)?;
                    tx.execute(
                        "INSERT INTO meta(key, value) VALUES ('schema_version', ?1), ('created_at', ?2)",
                        params![schema_version(), timefmt::now_ms().to_string()],
                    )?;
                }
                let v = meta_require(&tx, META_SCHEMA_VERSION)?;
                tx.commit()?;
                check_version(&v)
            }
        }
    }

    /// Brings a ledger with an older minor of the same major to the current form (runs the steps of [`MINOR_STEPS`] that are
    /// not done, in order; added columns read with their defaults). The recorded version goes up only when it is older (a
    /// ledger with a newer minor is not lowered).
    ///
    /// Before a step that rewrites values ([`MinorStep::backup`]) one backup that is not pruned is taken; without it the step
    /// does not run and the version does not go up (it is tried again on the next open).
    fn migrate_minor(&mut self) -> Res<()> {
        let pending = pending_steps(&self.conn)?;
        if pending.is_empty() {
            return Ok(());
        }
        let pre = if pending.iter().any(|st| st.backup) {
            self.pre_migrate_backup(backup_now())
        } else {
            None
        };
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // look again after taking the lock (another process may have opened it at the same time)
        let pending = pending_steps(&tx)?;
        if !pending.is_empty() {
            let mut all = true;
            for st in &pending {
                if st.backup && pre.is_none() {
                    all = false;
                    continue;
                }
                tx.execute_batch(st.sql)?;
            }
            if let Some(name) = &pre
                && pending.iter().any(|st| st.backup)
            {
                meta_put(&tx, META_PRE_MIGRATE_BACKUP, name)?;
            }
            let v = meta_require(&tx, META_SCHEMA_VERSION)?;
            if all
                && parse_version(&v).is_some_and(|(ma, mi)| ma == SCHEMA_MAJOR && mi < SCHEMA_MINOR)
            {
                tx.execute(
                    "UPDATE meta SET value=?1 WHERE key='schema_version'",
                    params![schema_version()],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn read_schema_version(&self) -> Res<Option<String>> {
        let has_meta: i64 = self.conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='meta'",
            [],
            |r| r.get(0),
        )?;
        if has_meta == 0 {
            return Ok(None);
        }
        meta_get(&self.conn, META_SCHEMA_VERSION)
    }

    /// A write (`BEGIN IMMEDIATE`), then status.txt and a backup after the commit.
    pub fn write<T>(&mut self, f: impl FnOnce(&Transaction) -> Res<T>) -> Res<T> {
        let out = self.write_quiet(f)?;
        self.after_change();
        Ok(out)
    }

    /// A write (`BEGIN IMMEDIATE`) without status.txt or backup. The free space is checked first (with `space_guard`; below
    /// the threshold, exit 11 and nothing is written).
    pub fn write_quiet<T>(&mut self, f: impl FnOnce(&Transaction) -> Res<T>) -> Res<T> {
        if self.space_guard {
            space::check(&self.root)?;
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = f(&tx)?;
        // withdraw the open asks whose ref message closed (answered, withdrawn, done) in the same transaction as the write
        // that closed it (so each way of closing a message need not call it)
        crate::ask::withdraw_closed_refs(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    /// A write that does not wait (`BEGIN IMMEDIATE`). When the write lock cannot be taken within `wait`, nothing is written
    /// and it returns None (the next call writes it; the lost write of `bnt status`). After the lock is taken,
    /// [`BUSY_TIMEOUT`] is restored. After the commit, status.txt and a backup as in [`Ledger::write`].
    pub fn try_write<T>(
        &mut self,
        wait: Duration,
        f: impl FnOnce(&Transaction) -> Res<T>,
    ) -> Res<Option<T>> {
        if self.space_guard {
            space::check(&self.root)?;
        }
        self.conn.busy_timeout(wait)?;
        let r = try_tx(&mut self.conn, f);
        self.conn.busy_timeout(BUSY_TIMEOUT)?;
        let out = r?;
        if out.is_some() {
            self.after_change();
        }
        Ok(out)
    }

    /// Waits for the ledger lock only until `deadline`, then gives up (SQLITE_BUSY). Every lock attempt of this
    /// connection ends by the same deadline, so a hook that passes one deadline to all its connections waits at most
    /// that long in all. `busy_timeout` adds up the sleeps it planned, not the time that passed: on a busy machine each
    /// sleep wakes late, and a 50 ms wait added 100 to 150 ms to the Stop hook on a CI runner. This one reads the clock
    /// before each sleep ([`short_wait_sleep`]).
    pub fn wait_until(&mut self, deadline: Instant) -> rusqlite::Result<()> {
        self.conn.busy_handler(Some(move |_count: i32| {
            match short_wait_sleep(Instant::now(), deadline) {
                Some(d) => {
                    std::thread::sleep(d);
                    true
                }
                None => false,
            }
        }))
    }

    /// A read. The transaction is closed before it returns.
    pub fn read<T>(&mut self, f: impl FnOnce(&Transaction) -> Res<T>) -> Res<T> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Deferred)?;
        let out = f(&tx);
        tx.finish()?;
        out
    }

    /// The output after a state change. A failure here leaves the ledger write a success (it is only for display and
    /// safety copies).
    pub fn after_change(&mut self) {
        let _ = crate::report::write_status_file(self);
        let _ = self.maybe_backup(backup_now());
    }

    /// The backup before a step that rewrites values ([`Ledger::migrate_minor`]); not pruned by the once-every-10-minutes
    /// rule. Returns the file name when it took one or one with the same time exists; None when there is not enough space or
    /// it cannot write.
    fn pre_migrate_backup(&mut self, now: i64) -> Option<String> {
        if space::check(&self.root).is_err() {
            return None;
        }
        let (path, _) = self.vacuum_backup(now).ok()?;
        Some(path.file_name()?.to_string_lossy().into_owned())
    }

    /// `VACUUM INTO` at most once every 10 minutes. Returns the path when it took one.
    pub fn maybe_backup(&mut self, now: i64) -> Res<Option<PathBuf>> {
        // VACUUM INTO writes as much as the ledger, so it takes none without enough free space (also for writes without
        // space_guard)
        if space::check(&self.root).is_err() {
            return Ok(None);
        }
        let claimed = self.write_quiet(|tx| {
            let last = meta_get(tx, META_LAST_BACKUP_AT)?;
            let last: i64 = last.and_then(|v| v.parse().ok()).unwrap_or(0);
            if now - last < BACKUP_INTERVAL_MS {
                return Ok(false);
            }
            meta_put(tx, META_LAST_BACKUP_AT, &now.to_string())?;
            Ok(true)
        })?;
        if !claimed {
            return Ok(None);
        }
        let (path, wrote) = self.vacuum_backup(now)?;
        Ok(wrote.then_some(path))
    }

    /// Writes one backup in backup/ with `VACUUM INTO` and prunes old ones. When the same name (the same time) exists, it
    /// writes nothing and returns (that path, false).
    fn vacuum_backup(&mut self, now: i64) -> Res<(PathBuf, bool)> {
        let dir = self.root.join(names::BACKUP_DIR);
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!(
            "{}{}.db",
            names::BACKUP_PREFIX,
            timefmt::local_compact(now)
        ));
        if path.exists() {
            return Ok((path, false));
        }
        self.conn
            .execute("VACUUM INTO ?1", params![path.to_string_lossy()])?;
        // the ledger size is the larger of the main file and the copy just taken (what is still in the WAL is not in the main
        // file yet)
        let ledger_bytes = [Self::db_path(&self.root), path.clone()]
            .iter()
            .filter_map(|p| fs::metadata(p).ok())
            .map(|m| m.len())
            .max();
        let env = crate::env::Env::from_process();
        let set = crate::config::Config::load(&env).backup_max_mb(&env);
        // the backup before a migration is never removed (bnt-rollback offers it as a target)
        let protect = self.meta_get(META_PRE_MIGRATE_BACKUP).ok().flatten();
        prune_backups(
            &dir,
            backup_cap_bytes(set, ledger_bytes),
            protect.as_deref(),
        )?;
        Ok((path, true))
    }

    /// Folds the WAL into the main file (finish does it before it closes the terminal; a failure leaves the ledger correct).
    pub fn checkpoint(&mut self) -> Res<()> {
        self.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    pub fn meta_get(&self, key: &str) -> Res<Option<String>> {
        meta_get(&self.conn, key)
    }
}

// The meta rows (key, value). Take a `&Connection` so a caller inside a transaction (`&Transaction` derefs to it)
// reads and writes in the same transaction. These are the only reads and writes of meta by key outside the schema
// setup and migration.

/// The value of a meta key (None when there is no row)
pub fn meta_get(conn: &Connection, key: &str) -> Res<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM meta WHERE key=?1", params![key], |r| {
            r.get(0)
        })
        .optional()?)
}

/// The value of a meta key that must exist (the schema version). No row is the same error as a bare `query_row`
pub fn meta_require(conn: &Connection, key: &str) -> Res<String> {
    meta_get(conn, key)?.ok_or_else(|| rusqlite::Error::QueryReturnedNoRows.into())
}

/// The meta key of the ledger's schema version
pub const META_SCHEMA_VERSION: &str = "schema_version";
/// The meta key of the time of the last backup (epoch ms)
const META_LAST_BACKUP_AT: &str = "last_backup_at";

/// Whether a meta key has a row
pub fn meta_has(conn: &Connection, key: &str) -> Res<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM meta WHERE key=?1", params![key], |_| Ok(()))
        .optional()?
        .is_some())
}

/// Sets a meta key (insert, or replace the value)
pub fn meta_put(conn: &Connection, key: &str, value: &str) -> Res<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// Deletes a meta key (no row is fine). true when a row was deleted
pub fn meta_del(conn: &Connection, key: &str) -> Res<bool> {
    Ok(conn.execute("DELETE FROM meta WHERE key=?1", params![key])? > 0)
}

/// Deletes a meta key only while it still has `value` (compare and delete). true when a row was deleted
pub fn meta_del_if(conn: &Connection, key: &str, value: &str) -> Res<bool> {
    Ok(conn.execute(
        "DELETE FROM meta WHERE key=?1 AND value=?2",
        params![key, value],
    )? > 0)
}

/// What a short lock wait does at `now`: sleep this long and try again, or None (give up). The last sleep ends at
/// `deadline`, so a wake that comes late is not followed by more sleeps.
pub fn short_wait_sleep(now: Instant, deadline: Instant) -> Option<Duration> {
    let left = deadline
        .checked_duration_since(now)
        .filter(|d| !d.is_zero())?;
    Some(left.min(SHORT_WAIT_STEP))
}

/// The body of [`Ledger::try_write`]: None when the lock cannot be taken; when taken, restores busy_timeout and writes.
fn try_tx<T>(conn: &mut Connection, f: impl FnOnce(&Transaction) -> Res<T>) -> Res<Option<T>> {
    let tx = match conn.transaction_with_behavior(TransactionBehavior::Immediate) {
        Ok(tx) => tx,
        Err(e) if is_busy(&e) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    tx.busy_timeout(BUSY_TIMEOUT)?;
    let out = f(&tx)?;
    // withdraw the open asks whose ref message closed (the same as [`Ledger::write_quiet`])
    crate::ask::withdraw_closed_refs(&tx)?;
    tx.commit()?;
    Ok(Some(out))
}

fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _)
        if matches!(f.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked))
}

/// Checks the ledger version. Only the major counts (a ledger with a newer minor opens; unknown tables and columns are
/// just not read).
pub fn check_version(v: &str) -> Res<()> {
    match parse_version(v) {
        Some((major, _)) if major <= SCHEMA_MAJOR => Ok(()),
        Some(_) => Err(new_major_fail(v)),
        None => Err(Fail::context(
            format!("cannot read the ledger schema_version: {v}"),
            format!(
                "the ledger is broken. Check it with {} doctor and tell the banto",
                names::BIN
            ),
        )),
    }
}

/// The limit of the total size of backups in bytes: the config (MB) when set, else the smaller of the ledger size ×
/// [`crate::limits::BACKUP_MAX_LEDGER_FACTOR`] and [`crate::config::BACKUP_MAX_MB_DEFAULT`] (the latter when the ledger
/// size cannot be read).
pub fn backup_cap_bytes(set_mb: Option<u64>, ledger_bytes: Option<u64>) -> u64 {
    const MB: u64 = 1024 * 1024;
    let ceiling = crate::config::BACKUP_MAX_MB_DEFAULT.saturating_mul(MB);
    match (set_mb, ledger_bytes) {
        (Some(mb), _) => mb.saturating_mul(MB),
        (None, Some(b)) => b
            .saturating_mul(crate::limits::BACKUP_MAX_LEDGER_FACTOR)
            .min(ceiling),
        (None, None) => ceiling,
    }
}

/// Picks the backups to remove (names sort by date and time; pairs of name and size in bytes). It first keeps the latest
/// [`BACKUP_KEEP_RECENT`] and the newest of each of the last [`BACKUP_KEEP_DAYS`] days. When their total size is over
/// `cap`, it drops from the oldest the ones that are neither the newest of a day nor the newest of all; if still over,
/// the newest of a day from the oldest day. The newest one and `protect` (the backup before a migration, meta
/// [`META_PRE_MIGRATE_BACKUP`]) always stay (they count in the total).
pub fn backups_to_remove(
    mut items: Vec<(String, u64)>,
    cap: u64,
    protect: Option<&str>,
) -> Vec<String> {
    items.sort();
    let n = items.len();
    let mut keep = vec![false; n];
    for k in keep.iter_mut().skip(n.saturating_sub(BACKUP_KEEP_RECENT)) {
        *k = true;
    }
    let mut daily = vec![false; n];
    let mut days: Vec<String> = Vec::new();
    for (i, (name, _)) in items.iter().enumerate().rev() {
        let day = name
            .strip_prefix(names::BACKUP_PREFIX)
            .map(|s| s.chars().take(8).collect::<String>())
            .unwrap_or_default();
        if days.contains(&day) {
            continue;
        }
        if days.len() >= BACKUP_KEEP_DAYS {
            break;
        }
        days.push(day);
        keep[i] = true;
        daily[i] = true;
    }
    let mut total: u64 = items
        .iter()
        .zip(&keep)
        .filter(|(_, k)| **k)
        .map(|((_, b), _)| *b)
        .fold(0, u64::saturating_add);
    let newest = n.checked_sub(1);
    let kept_always = |i: usize| Some(i) == newest || protect == Some(items[i].0.as_str());
    for want_daily in [false, true] {
        for i in 0..n {
            if total <= cap {
                break;
            }
            if keep[i] && daily[i] == want_daily && !kept_always(i) {
                keep[i] = false;
                total = total.saturating_sub(items[i].1);
            }
        }
    }
    items
        .into_iter()
        .zip(keep)
        .filter(|((name, _), k)| !k && protect != Some(name.as_str()))
        .map(|((n, _), _)| n)
        .collect()
}

/// A backup whose size cannot be read is left out of the decision (kept). The `protect` file is never removed.
fn prune_backups(dir: &Path, cap: u64, protect: Option<&str>) -> Res<()> {
    let mut found = Vec::new();
    for e in fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(names::BACKUP_PREFIX)
            && name.ends_with(".db")
            && let Ok(m) = e.metadata()
        {
            found.push((name, m.len()));
        }
    }
    for name in backups_to_remove(found, cap, protect) {
        let _ = fs::remove_file(dir.join(name));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Code;

    fn name(day: u32, i: u32) -> String {
        format!("{}202611{day:02}-{i:06}.db", names::BACKUP_PREFIX)
    }

    #[test]
    fn keeps_recent_12_and_one_per_day_for_7_days() {
        // 10 days, 10 per day
        let mut all = Vec::new();
        for day in 1..=10 {
            for i in 0..10 {
                all.push((name(day, i), 1));
            }
        }
        let removed = backups_to_remove(all.clone(), u64::MAX, None);
        let kept: Vec<_> = all
            .iter()
            .map(|(n, _)| n)
            .filter(|n| !removed.contains(n))
            .collect();
        // the latest 12 (10 of day 10, 8 and 9 of day 9) plus the newest of days 8 to 4
        assert_eq!(kept.len(), 17, "{kept:?}");
        assert!(kept.contains(&&name(9, 8)));
        assert!(!kept.contains(&&name(9, 7)));
        assert!(kept.contains(&&name(4, 9)));
        assert!(!kept.contains(&&name(3, 9)));
    }

    #[test]
    fn size_cap_drops_oldest_non_daily_first_then_oldest_days_but_never_newest() {
        let all = vec![
            (name(1, 0), 10),
            (name(1, 1), 10), // the newest of day 1
            (name(2, 0), 10),
            (name(2, 1), 10), // the newest of day 2
            (name(3, 0), 10),
            (name(3, 1), 10),
            (name(3, 2), 10), // the newest of all
        ];
        // 70 > 45: drop 3 that are not the newest of a day, oldest first, to 40
        let mut removed = backups_to_remove(all.clone(), 45, None);
        removed.sort();
        assert_eq!(removed, vec![name(1, 0), name(2, 0), name(3, 0)]);
        // 70 > 25: drop the 4 that are not the newest of a day to 30; still over, so drop the newest of day 1 to 20
        let mut removed = backups_to_remove(all.clone(), 25, None);
        removed.sort();
        assert_eq!(
            removed,
            vec![name(1, 0), name(1, 1), name(2, 0), name(3, 0), name(3, 1)]
        );
        // even a limit of 0 keeps the newest one
        let removed = backups_to_remove(all.clone(), 0, None);
        assert_eq!(removed.len(), 6);
        assert!(!removed.contains(&name(3, 2)));
        // within the limit nothing is dropped
        assert!(backups_to_remove(all, 70, None).is_empty());
    }

    #[test]
    fn version_parse() {
        assert_eq!(parse_version("1.0"), Some((1, 0)));
        assert_eq!(parse_version("2.13"), Some((2, 13)));
        assert_eq!(parse_version("1"), None);
        assert!(check_version("1.9").is_ok());
        assert_eq!(check_version("2.0").unwrap_err().code, Code::Context);
    }
}
