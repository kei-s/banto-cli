//! The ledger: tables, WAL, the schema version, status.txt, backups, concurrent writes, the hc check and doctor.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use banto_cli::agent::claude;
use banto_cli::names;
use common::*;

#[test]
fn creates_tables_in_wal_with_schema_1_5() {
    let s = Sandbox::new();
    run(s.cmd().arg("status"), None).ok();
    let db = s.db();
    let mode: String = db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let v: String = db
        .query_row(
            "SELECT value FROM meta WHERE key='schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(v, "1.13");
    for t in banto_cli::ledger::TABLES {
        let n: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [t],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "no table {t}");
    }
    // the real state root is untouched (HOME is a throwaway too)
    assert!(!s.dir.join(names::STATE_ROOT_REL).exists());
}

#[test]
fn default_root_is_under_home() {
    let s = Sandbox::new();
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_bnt"));
    c.env_clear().env("HOME", &s.dir).arg("status");
    s.track_children(&mut c);
    run(&mut c, None).ok();
    assert!(
        s.dir
            .join(names::STATE_ROOT_REL)
            .join(names::DB_FILE)
            .exists()
    );
}

#[test]
fn a_development_build_refuses_the_production_root_before_it_writes() {
    let s = Sandbox::new();
    let prod = s.dir.join(names::STATE_ROOT_REL);
    for args in [&["status"][..], &["land", "--timeout", "1"]] {
        // the default root (under HOME) and the same root given as BANTO_ROOT
        for given in [false, true] {
            let mut c = s.dev();
            c.env(names::env_var(names::DEV_PROD_HOME), &s.dir);
            if given {
                c.env(names::env_var(names::ROOT), &prod);
            } else {
                c.env_remove(names::env_var(names::ROOT));
            }
            run(c.args(args), None).fails(3);
            assert!(!prod.exists(), "{args:?} (BANTO_ROOT given: {given})");
        }
    }
}

#[test]
fn the_production_home_door_is_shut_without_banto_dev() {
    let s = Sandbox::new();
    let mut c = s.cmd();
    c.env(names::env_var(names::DEV_PROD_HOME), &s.dir)
        .env_remove(names::env_var(names::ROOT));
    run(c.arg("status"), None).ok();
}

#[test]
fn relative_root_is_rejected() {
    let s = Sandbox::new();
    run(
        s.cmd()
            .env(names::env_var(names::ROOT), "rel/root")
            .arg("status"),
        None,
    )
    .fails(2);
}

#[test]
fn newer_major_is_refused_with_exit_3() {
    let s = Sandbox::seeded();
    s.db()
        .execute("UPDATE meta SET value='2.0' WHERE key='schema_version'", [])
        .unwrap();
    let o = run(s.cmd().arg("status"), None);
    o.fails(3);
    assert!(o.stderr.contains("2.0"), "{}", o.stderr);
    run(s.lead().args(["post", "info"]), Some("x")).fails(3);
}

#[test]
fn minor_difference_is_read_and_written() {
    let s = Sandbox::seeded();
    s.db()
        .execute(
            "UPDATE meta SET value='1.14' WHERE key='schema_version'",
            [],
        )
        .unwrap();
    run(s.cmd().arg("status"), None).ok();
    run(s.lead().args(["post", "info"]), Some("hello")).ok();
}

#[test]
fn status_txt_is_written_after_change() {
    let s = Sandbox::seeded();
    let path = s.root().join(names::STATUS_FILE);
    run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .ok();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains(JOB), "{text}");
    assert!(text.contains("unanswered: 1"), "{text}");
    // no tmp file is left
    let leftovers: Vec<_> = std::fs::read_dir(s.root())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
        .collect();
    assert!(leftovers.is_empty());
}

#[test]
fn backup_at_most_once_per_interval() {
    let s = Sandbox::seeded();
    run(s.lead().args(["post", "info"]), Some("1")).ok();
    run(s.lead().args(["post", "info"]), Some("2")).ok();
    let dir = s.root().join(names::BACKUP_DIR);
    let files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    assert!(files[0].starts_with(names::BACKUP_PREFIX) && files[0].ends_with(".db"));
    // the backup is a ledger that opens
    let b = rusqlite::Connection::open(dir.join(&files[0])).unwrap();
    let n: i64 = b
        .query_row("SELECT count(*) FROM jobs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn two_processes_posting_at_once_lose_nothing() {
    let s = Sandbox::seeded();
    const N: i64 = 25;
    std::thread::scope(|sc| {
        for p in 0..2 {
            let s = &s;
            sc.spawn(move || {
                for i in 0..N {
                    let body = format!("proc {p} msg {i}");
                    run(s.lead().args(["post", "info"]), Some(&body)).ok();
                }
            });
        }
    });
    let db = s.db();
    let n: i64 = db
        .query_row("SELECT count(*) FROM messages WHERE kind='info'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 2 * N);
    let distinct: i64 = db
        .query_row("SELECT count(DISTINCT body) FROM messages", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(distinct, 2 * N);
    let ic: String = db
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ic, "ok");
}

#[test]
fn status_json_and_brief() {
    let s = Sandbox::seeded();
    run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .ok();
    let o = run(s.cmd().args(["status", "--json"]), None);
    o.ok();
    let v: serde_json::Value = serde_json::from_str(o.stdout.trim()).unwrap();
    assert_eq!(v["schema"], "1.13");
    assert_eq!(v["banto"], BANTO_TERM);
    assert_eq!(v["jobs"][0]["name"], JOB);
    assert_eq!(v["jobs"][0]["state"], "active");
    assert_eq!(v["jobs"][0]["unanswered"], 1);
    assert_eq!(v["jobs"][0]["bound"], true);
    let o = run(s.cmd().args(["status", "--brief"]), None);
    o.ok();
    assert!(
        o.stdout
            .lines()
            .next()
            .unwrap()
            .starts_with(&format!("{JOB} active"))
    );
}

#[test]
fn status_reports_unregistered_banto_and_unbound_lead() {
    let s = Sandbox::new();
    s.seed_job(JOB, "active");
    s.bind(JOB, "lead", None, BIND, None);
    let o = run(s.cmd().arg("status"), None);
    o.ok();
    assert!(o.stdout.contains("no binding"), "{}", o.stdout);
    assert!(o.stdout.contains("Banto not registered"), "{}", o.stdout);
}

#[test]
fn hc_check_passes_and_is_remembered_in_meta() {
    let s = Sandbox::new();
    let hc = s.fake_hc("hc 0.1.21", &["events.subscribe", "terminal.send"]);
    let o = run(s.cmd().env(Tool::Hc.var(), &hc).arg("doctor"), None);
    o.ok();
    assert!(o.stdout.contains("hc: ok hc 0.1.21"), "{}", o.stdout);
    assert_eq!(s.fake_hc_calls(), 2, "--version and schema, once each");
    // the second process trusts the ledger's record (realpath and mtime) and does not call hc
    let o = run(s.cmd().env(Tool::Hc.var(), &hc).arg("doctor"), None);
    o.ok();
    assert!(o.stdout.contains("From the ledger record"), "{}", o.stdout);
    assert_eq!(s.fake_hc_calls(), 2);
}

#[test]
fn hc_check_rejects_wrong_binary_with_exit_3() {
    let s = Sandbox::new();
    let mut l = banto_cli::ledger::Ledger::open(&s.root()).unwrap();
    for (ver, methods, why) in [
        ("other 0.1.0", &["events.subscribe", "send"][..], "hc "),
        ("hc 0.1.21", &["send"][..], "events.subscribe"),
        ("hc 0.1.21", &["events.subscribe"][..], "send"),
    ] {
        let hc = s.fake_hc(ver, methods);
        // a new mtime makes the record stale
        std::thread::sleep(std::time::Duration::from_millis(20));
        let env = banto_cli::env::Env::from_pairs([
            ("HOME".to_string(), s.dir.to_string_lossy().into_owned()),
            (Tool::Hc.var(), hc.to_string_lossy().into_owned()),
        ]);
        let e = banto_cli::hc::check(&mut l, &env).unwrap_err();
        assert_eq!(e.code.exit(), 3, "{e:?}");
        assert!(e.msg.contains(why), "{e:?}");
        assert!(!e.fix.is_empty());
    }
}

/// A bnt hook left in settings.json makes doctor NG (it would run twice, with the bnt plugin).
#[test]
fn doctor_ng_when_banto_hooks_left_in_settings() {
    let s = Sandbox::new();
    s.hc();
    let home = s.dir.display().to_string();
    std::fs::create_dir_all(s.dir.join(".claude")).unwrap();
    let settings = format!(
        r#"{{"hooks": {{"PreToolUse": [{{"matcher": "Bash", "hooks": [{{"type": "command", "command": "{home}/.local/share/banto/bin/bnt hook pre-tool"}}]}}]}}}}"#
    );
    std::fs::write(s.dir.join(claude::SETTINGS_JSON_REL), settings).unwrap();
    let mut c = s.cmd();
    s.with_hc(&mut c);
    // the plugin is enabled (the Sandbox's default fake claude), so the only NG is the settings.json line
    let o = run(c.arg("doctor"), None);
    o.fails(5);
    let ng: Vec<&str> = o.stdout.lines().filter(|l| l.starts_with("NG: ")).collect();
    assert_eq!(ng.len(), 1, "{}", o.stdout);
    assert!(
        ng.iter().any(|l| l.contains(claude::SETTINGS_JSON_REL)
            && l.contains("hook pre-tool")
            && l.contains(&format!("{} install", names::BIN))),
        "{}",
        o.stdout
    );
}

#[test]
fn hc_missing_makes_doctor_ng() {
    let s = Sandbox::new();
    let o = run(s.cmd().arg("doctor"), None);
    o.fails(5);
    assert!(o.stdout.contains("NG: hc: no hc"), "{}", o.stdout);
    // with no HOME/.local/bin/hc and none on PATH (the test child has no PATH), the default path is shown
    assert!(o.stdout.contains(names::HC_BIN_REL), "{}", o.stdout);
}

#[test]
fn doctor_warns_when_path_banto_is_not_self() {
    let s = Sandbox::new();
    let hc = s.fake_hc("hc 0.1.21", &["events.subscribe", "send"]);
    let bin = s.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let other = bin.join(names::BIN);
    std::fs::write(&other, "#!/bin/sh\n").unwrap();
    make_executable(&other);
    let o = run(
        s.cmd()
            .env(Tool::Hc.var(), &hc)
            .env("PATH", &bin)
            .arg("doctor"),
        None,
    );
    o.ok();
    assert!(
        o.stdout
            .contains("Warning: cannot compare the version of the first"),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("Self: /"), "{}", o.stdout);
    assert!(
        o.stdout.contains(&format!("\"bin\":\"{}\"", names::BIN)),
        "{}",
        o.stdout
    );

    // no warning when the first one on PATH is itself
    let me = std::path::PathBuf::from(env!("CARGO_BIN_EXE_bnt"));
    let o = run(
        s.cmd()
            .env(Tool::Hc.var(), &hc)
            .env("PATH", me.parent().unwrap())
            .arg("doctor"),
        None,
    );
    o.ok();
    assert!(o.stdout.contains("(same file as"), "{}", o.stdout);
}

/// When the first bnt on PATH and the installed one (~/.local/share/banto/bin/bnt) differ in `version --json`, doctor
/// warns (same exit) and session-start adds a line to the context. The same version stays quiet, even on another path.
#[test]
fn path_banto_version_mismatch_is_warned() {
    let s = Sandbox::new();
    let hc = s.fake_hc("hc 0.1.21", &["events.subscribe", "send"]);
    let fake = |p: &std::path::Path, git: &str| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            p,
            format!(
                "#!/bin/sh\necho '{{\"name\":\"{}\",\"bin\":\"{}\",\"version\":\"9.9.9\",\"git\":\"{git}\",\"schema\":\"{}\"}}'\n",
                names::CRATE,
                names::BIN,
                banto_cli::ledger::schema_version()
            ),
        )
        .unwrap();
        make_executable(p);
    };
    let prod = s.dir.join(names::BIN_LINK_REL);
    let bin = s.dir.join("bin");
    let on_path = bin.join(names::BIN);
    fake(&prod, "aaaaaaa");
    let doctor = || {
        run(
            s.cmd()
                .env(Tool::Hc.var(), &hc)
                .env("PATH", &bin)
                .arg("doctor"),
            None,
        )
    };
    let session_start = || {
        run(
            s.cmd()
                .env(names::env_var("ROLE"), "lead")
                .env("PATH", &bin)
                .args(["hook", "session-start"]),
            Some("{}"),
        )
    };
    let warned = |o: &Out| {
        o.stdout
            .lines()
            .any(|l| l.contains("Warning:") && l.contains("bbbbbbb") && l.contains("aaaaaaa"))
    };

    fake(&on_path, "bbbbbbb");
    let o = doctor();
    o.ok();
    assert!(warned(&o), "{}", o.stdout);
    let o = session_start();
    o.ok();
    assert!(
        o.stdout.contains("bbbbbbb") && o.stdout.contains("aaaaaaa"),
        "{}",
        o.stdout
    );

    // the same version (on another path) is not warned about
    fake(&on_path, "aaaaaaa");
    let o = doctor();
    o.ok();
    assert!(
        !o.stdout.contains("Warning: the first bnt on PATH"),
        "{}",
        o.stdout
    );
    let o = session_start();
    o.ok();
    assert!(!o.stdout.contains(&*bin.to_string_lossy()), "{}", o.stdout);
}

/// A SCHEMA 1.0 ledger (no declares.exclusive, no pause table) opened by a new bnt runs every step from 1.1 on and
/// ends at the current version.
#[test]
fn schema_1_0_and_1_1_ledgers_are_migrated() {
    let s = Sandbox::seeded();
    {
        let db = s.db();
        db.execute_batch(
            "DROP TABLE pause;
             DROP TABLE declares;
             CREATE TABLE declares(job TEXT PRIMARY KEY, repo TEXT, paths TEXT NOT NULL, shared TEXT NOT NULL, base_branch TEXT);
             UPDATE meta SET value='1.0' WHERE key='schema_version';",
        )
        .unwrap();
        db.execute(
            "INSERT INTO declares(job, repo, paths, shared) VALUES (?1, '/r', '[\"src\"]', '[]')",
            [JOB],
        )
        .unwrap();
    }
    run(s.cmd().arg("status"), None).ok();
    let db = s.db();
    let v: String = db
        .query_row(
            "SELECT value FROM meta WHERE key='schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(v, "1.13");
    let (paths, ex): (String, i64) = db
        .query_row(
            "SELECT paths, exclusive FROM declares WHERE job=?1",
            [JOB],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((paths.as_str(), ex), (r#"["src"]"#, 0));
    assert!(has_table(&db, "pause"));
    let o = run(s.cmd().args(["version", "--json"]), None);
    o.ok();
    let j: serde_json::Value = serde_json::from_str(&o.stdout).unwrap();
    assert_eq!(j["schema"], "1.13");
    // a newer minor (1.13) ledger keeps its version
    db.execute(
        "UPDATE meta SET value='1.14' WHERE key='schema_version'",
        [],
    )
    .unwrap();
    run(s.cmd().arg("status"), None).ok();
    let v: String = db
        .query_row(
            "SELECT value FROM meta WHERE key='schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(v, "1.14");
    // A SCHEMA 1.1 ledger (declares.exclusive but no pause table) runs the steps from 1.2 and gets pause (the
    // migration up to 1.1 used to return early when the exclusive column was there).
    {
        let s = Sandbox::seeded();
        {
            let db = s.db();
            db.execute_batch(
                "DROP TABLE pause;
             UPDATE meta SET value='1.1' WHERE key='schema_version';",
            )
            .unwrap();
            assert!(!has_table(&db, "pause"));
        }
        run(s.cmd().arg("status"), None).ok();
        let db = s.db();
        assert_eq!(schema_of(&db), "1.13");
        assert!(has_table(&db, "pause"));
        // pause works on the upgraded ledger
        run(s.banto().args(["pause", "--reason", "after migrate"]), None).ok();
        let o = run(s.banto().args(["status", "--json", "--no-hc"]), None);
        o.ok();
        let v: serde_json::Value = serde_json::from_str(o.stdout.trim()).unwrap();
        assert_eq!(v["paused"]["reason"], "after migrate");
    }
}

/// A ledger of each older minor, made by dropping what a later step adds, runs the steps from there, gets back what
/// was dropped and ends at the current version. One row per step that adds a table or an index: (the version, the SQL
/// that takes the ledger back to it, the tables it must get, the indexes it must get with their columns).
#[test]
fn ledger_migrates_older_minors_to_the_current_version() {
    type Row = (
        &'static str,
        &'static str,
        &'static [&'static str],
        &'static [(&'static str, &'static str)],
    );
    let rows: &[Row] = &[
        ("1.2", "DROP TABLE IF EXISTS convs;", &["convs"], &[]),
        (
            "1.3",
            "DROP TABLE IF EXISTS steps; DROP TABLE IF EXISTS judges;",
            &["steps", "judges"],
            &[],
        ),
        ("1.4", "DROP TABLE IF EXISTS backlog;", &["backlog"], &[]),
        ("1.6", "DROP TABLE IF EXISTS asks;", &["asks"], &[]),
        (
            "1.7",
            "DROP INDEX IF EXISTS events_job_ev; DROP INDEX IF EXISTS messages_job_kind;",
            &[],
            &[
                ("events_job_ev", "job,ev"),
                ("messages_job_kind", "job,kind"),
            ],
        ),
        (
            "1.9",
            "DROP TABLE IF EXISTS term_sessions;",
            &["term_sessions"],
            &[],
        ),
        (
            "1.12",
            "DROP TABLE IF EXISTS perms;",
            &["perms"],
            &[("perms_unsettled", "id")],
        ),
    ];
    for (version, drop, tables, indexes) in rows {
        let s = Sandbox::seeded();
        s.db()
            .execute_batch(&format!(
                "{drop} UPDATE meta SET value='{version}' WHERE key='schema_version';"
            ))
            .unwrap();
        run(s.cmd().args(["status", "--no-hc"]), None).ok();
        let db = s.db();
        assert_eq!(schema_of(&db), "1.13", "from {version}");
        for t in *tables {
            assert!(has_table(&db, t), "from {version}: no table {t}");
        }
        for (ix, cols) in *indexes {
            let got: String = db
                .query_row(
                    "SELECT group_concat(name, ',') FROM (SELECT name FROM pragma_index_info(?1) ORDER BY seqno)",
                    [ix],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(&got, cols, "from {version}: {ix}");
        }
    }
}

/// A 1.11 ledger (asks without the column conv) runs the 1.12 step: its ask is kept and reads `"conv": null` in
/// `ask list --json`.
#[test]
fn ledger_migrates_1_11_asks_to_1_12_with_conv() {
    let s = Sandbox::seeded();
    s.db()
        .execute_batch(
            r#"ALTER TABLE asks DROP COLUMN conv;
               INSERT INTO asks(at, job, asker, questions, state) VALUES (1, NULL, 'banto',
                 '[{"question":"q1","header":"","options":[{"label":"A","description":""},{"label":"B","description":""}],"recommend_index":null,"multi_select":false}]',
                 'open');
               UPDATE meta SET value='1.11' WHERE key='schema_version';"#,
        )
        .unwrap();
    let o = run(s.banto().args(["ask", "list", "--json"]), None);
    o.ok();
    let v: serde_json::Value = serde_json::from_str(o.stdout.trim()).unwrap();
    assert_eq!(schema_of(&s.db()), "1.13");
    assert_eq!(v["asks"][0]["id"], 1, "{v}");
    assert!(v["asks"][0]["conv"].is_null(), "{v}");
    assert!(v["asks"][0].get("conv").is_some(), "{v}");
}

/// Asks 1, 2 and 3 answered at 1000, 3000 and 2000 ms, and ask 4 still open.
fn seed_answered_asks(s: &Sandbox) {
    let q = r#"[{"question":"q1","header":"","options":[{"label":"A","description":""}],"recommend_index":null,"multi_select":false}]"#;
    let db = s.db();
    for answered_at in [Some(1000), Some(3000), Some(2000), None] {
        let state = if answered_at.is_some() {
            "answered"
        } else {
            "open"
        };
        db.execute(
            "INSERT INTO asks(at, job, asker, questions, state, answered_at) VALUES (1, NULL, 'banto', ?1, ?2, ?3)",
            rusqlite::params![q, state, answered_at],
        )
        .unwrap();
    }
}

fn ask_ids(s: &Sandbox, args: &[&str]) -> Vec<i64> {
    let o = run(
        s.banto().args(["ask", "list"]).args(args).arg("--json"),
        None,
    );
    o.ok();
    let v: serde_json::Value = serde_json::from_str(o.stdout.trim()).unwrap();
    v["asks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_i64().unwrap())
        .collect()
}

/// `ask list --all --since` gives only the asks answered at or after the time, oldest first by id
#[test]
fn ask_list_since_gives_asks_answered_from_the_time() {
    let s = Sandbox::seeded();
    seed_answered_asks(&s);
    assert_eq!(ask_ids(&s, &["--all", "--since", "2000"]), vec![2, 3]);
}

/// `--limit 1` keeps the ask answered last; without `--since` it keeps the last ask by id
#[test]
fn ask_list_since_limit_keeps_the_newest_answer() {
    let s = Sandbox::seeded();
    seed_answered_asks(&s);
    assert_eq!(
        ask_ids(&s, &["--all", "--since", "0", "--limit", "1"]),
        vec![2]
    );
    assert_eq!(ask_ids(&s, &["--all", "--limit", "1"]), vec![4]);
}

/// `--since` without `--all` and values that are not numbers are usage errors
#[test]
fn ask_list_since_and_limit_need_all_and_numbers() {
    let s = Sandbox::seeded();
    for args in [
        &["--since", "0"][..],
        &["--limit", "1"],
        &["--all", "--since", "abc"],
        &["--all", "--limit", "0"],
    ] {
        let o = run(s.banto().args(["ask", "list"]).args(args), None);
        assert_eq!(o.code, 2, "{args:?}: {}", o.stderr);
    }
}

/// A 1.8 ledger (Japanese values in jobs.result) runs the 1.9 step and the values become English. Before the step it
/// takes one backup that the 10-minute thinning does not skip; that backup keeps the Japanese values (its file name
/// is meta pre_migrate_backup).
#[test]
fn ledger_migrates_1_8_to_1_9_result_words_with_backup() {
    let s = Sandbox::seeded();
    {
        let db = s.db();
        for (name, short, result) in [
            ("20261101-a", "a", "成功"),
            ("20261101-b", "b", "失敗"),
            ("20261101-c", "c", "中止"),
        ] {
            db.execute(
                "INSERT INTO jobs(name, short, theme, project, kind, model, state, created_at, closed_at, result)
                 VALUES (?1, ?2, 't', 'none', 'scratch', 'opus', 'done', 1, 2, ?3)",
                rusqlite::params![name, short, result],
            )
            .unwrap();
        }
        // a mark of a backup just taken (if thinning applied, the status below would take no backup)
        db.execute_batch(
            "INSERT INTO meta(key, value) VALUES ('last_backup_at', '9999999999999')
               ON CONFLICT(key) DO UPDATE SET value=excluded.value;
             UPDATE meta SET value='1.8' WHERE key='schema_version';",
        )
        .unwrap();
    }
    let dir = s.root().join(names::BACKUP_DIR);
    let _ = std::fs::remove_dir_all(&dir);
    run(s.cmd().args(["status", "--no-hc"]), None).ok();
    let db = s.db();
    assert_eq!(schema_of(&db), "1.13");
    let results = |c: &rusqlite::Connection| -> Vec<String> {
        let mut st = c
            .prepare("SELECT result FROM jobs WHERE name LIKE '20261101-%' ORDER BY name")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<String>>>()
            .unwrap()
    };
    assert_eq!(results(&db), ["success", "failure", "abort"]);
    let name: String = db
        .query_row(
            "SELECT value FROM meta WHERE key='pre_migrate_backup'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let b = rusqlite::Connection::open(dir.join(&name)).unwrap();
    assert_eq!(results(&b), ["成功", "失敗", "中止"]);
    assert_eq!(schema_of(&b), "1.8");
}

/// Thinning never removes the backup from before a migration (the file meta pre_migrate_backup names). Under the size
/// limit it removes other old backups instead.
#[test]
fn backup_prune_keeps_pre_migrate_backup() {
    let s = Sandbox::seeded();
    let dir = s.root().join(names::BACKUP_DIR);
    let pre = format!("{}20200101-000000.db", names::BACKUP_PREFIX);
    let other = format!("{}20200102-000000.db", names::BACKUP_PREFIX);
    for f in [&pre, &other] {
        std::fs::write(dir.join(f), vec![0u8; 700 * 1024]).unwrap();
    }
    s.db()
        .execute(
            "INSERT INTO meta(key, value) VALUES ('pre_migrate_backup', ?1)",
            [&pre],
        )
        .unwrap();
    // move the clock 30 days ahead, take a backup and thin to a 1 MB limit
    let far = banto_cli::timefmt::now_ms() + 30 * 24 * 3600 * 1000;
    run(
        s.lead()
            .env(names::env_var(names::DEV), "1")
            .env(names::env_var("DEV_BACKUP_NOW_MS"), far.to_string())
            .env(names::env_var(names::BACKUP_MAX_MB), "1")
            .args(["post", "info"]),
        Some("thin"),
    )
    .ok();
    assert!(
        dir.join(&pre).is_file(),
        "the backup before the migration was removed"
    );
    assert!(!dir.join(&other).exists(), "other old backups are removed");
}

fn has_table(db: &rusqlite::Connection, t: &str) -> bool {
    db.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [t],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        > 0
}

fn schema_of(db: &rusqlite::Connection) -> String {
    db.query_row(
        "SELECT value FROM meta WHERE key='schema_version'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

/// A ledger of a newer minor (a pause row, a table this version does not know) still opens and status works. The
/// version is kept and the unknown table untouched: an older bnt opening a 1.2 ledger looks only at the major.
#[test]
fn newer_minor_ledger_with_pause_row_is_read() {
    let s = Sandbox::seeded();
    run(s.banto().args(["pause", "--reason", "old version"]), None).ok();
    {
        let db = s.db();
        db.execute_batch(
            "CREATE TABLE future_x(id INTEGER PRIMARY KEY, v TEXT);
             INSERT INTO future_x(v) VALUES ('keep');
             UPDATE meta SET value='1.13' WHERE key='schema_version';",
        )
        .unwrap();
    }
    run(s.cmd().arg("status"), None).ok();
    let o = run(s.banto().args(["status", "--json", "--no-hc"]), None);
    o.ok();
    let v: serde_json::Value = serde_json::from_str(o.stdout.trim()).unwrap();
    assert_eq!(v["paused"]["reason"], "old version");
    run(s.lead().args(["post", "info"]), Some("hello")).ok();
    let db = s.db();
    assert_eq!(schema_of(&db), "1.13");
    let kept: String = db
        .query_row("SELECT v FROM future_x", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, "keep");
    // on a 1.2 ledger, the old way of reading without the pause table (the query of the 1.1 bnt) still reads status
    db.execute("UPDATE meta SET value='1.2' WHERE key='schema_version'", [])
        .unwrap();
    for t in banto_cli::ledger::TABLES.iter().filter(|t| **t != "pause") {
        let _: i64 = db
            .query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))
            .unwrap();
    }
    assert!(banto_cli::ledger::check_version("1.2").is_ok());
    assert!(banto_cli::ledger::check_version("1.99").is_ok());
    assert!(banto_cli::ledger::check_version("2.0").is_err());
}

/// A short lock wait reads the clock, not the sleeps it planned: its last sleep ends at the deadline, and after a wake
/// that came late past the deadline it gives up instead of sleeping again
#[test]
fn short_lock_wait_gives_up_by_the_clock_after_a_late_wake() {
    use banto_cli::ledger::short_wait_sleep;
    use std::time::{Duration, Instant};
    let ms = Duration::from_millis;
    let t = Instant::now();
    let deadline = t + ms(50);
    assert_eq!(short_wait_sleep(t + ms(48), deadline), Some(ms(2)));
    assert_eq!(short_wait_sleep(deadline, deadline), None);
    assert_eq!(short_wait_sleep(t + ms(120), deadline), None);
}
